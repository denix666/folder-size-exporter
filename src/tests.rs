use std::{
    fs, io,
    path::PathBuf,
    sync::{
        Arc, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use axum::{
    body::to_bytes,
    extract::State,
    http::{StatusCode, header},
    response::IntoResponse,
};

use crate::{
    config::Config,
    metrics::Metrics,
    scan::{ScanResult, Scanner},
};

static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    root: PathBuf,
    restricted: Vec<PathBuf>,
}

impl Fixture {
    fn new() -> Self {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "folder-size-exporter-test-{}-{timestamp}-{}",
            std::process::id(),
            NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&root).unwrap();
        Self {
            root,
            restricted: Vec::new(),
        }
    }

    fn file(&self, name: &str, size: usize) {
        let path = self.root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![0; size]).unwrap();
    }

    fn config(&self) -> Config {
        Config {
            folders: vec![self.root.to_str().unwrap().to_owned()],
            recursive: true,
            max_depth: 2,
            exclude_root: true,
            ..Config::default()
        }
    }

    #[cfg(unix)]
    fn restrict(&mut self, name: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = self.root.join(name);
        self.restricted.push(path.clone());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        #[cfg(unix)]
        for path in &self.restricted {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
        }
        fs::remove_dir_all(&self.root).expect("Remove this test's private fixture directory");
    }
}

#[test]
fn nested_sizes_are_aggregated_in_one_pass_beyond_metric_depth() {
    let fixture = Fixture::new();
    fixture.file("namespace/pvc/deep/data", 7);
    fixture.file("namespace/pvc/other", 5);
    fixture.file("namespace/direct", 3);
    let result = Scanner::new(&fixture.config()).unwrap().scan();

    assert_eq!(result.folders.len(), 2);
    assert_eq!(result.folders[&fixture.root.join("namespace")], Some(15));
    assert_eq!(
        result.folders[&fixture.root.join("namespace/pvc")],
        Some(12)
    );
    assert_eq!(
        result.entries, 6,
        "Three directories and three files, visited once"
    );
    assert_eq!(result.errors, 0);
}

#[test]
fn skip_prunes_metrics_and_parent_sizes_at_every_depth() {
    let fixture = Fixture::new();
    fixture.file("namespace/pvc/kept", 3);
    fixture.file("namespace/pvc/cache/deeper/ignored", 100);
    fixture.file("namespace/cache/ignored", 200);
    let mut config = fixture.config();
    config.skip = vec!["**/cache".into()];
    config.exclude_root = false;
    let result = Scanner::new(&config).unwrap().scan();

    assert_eq!(result.folders.len(), 3);
    assert!(result.folders.values().all(|size| *size == Some(3)));
    assert_eq!(
        result.entries, 5,
        "Excluded directories are seen but never entered"
    );
    assert_eq!(result.errors, 0);
}

#[test]
fn excluded_root_and_explicit_descendant_are_not_scanned() {
    let fixture = Fixture::new();
    fixture.file("cache/nested/data", 100);
    let mut config = fixture.config();
    config.folders = vec![
        fixture.root.join("cache").to_str().unwrap().into(),
        fixture.root.join("cache/nested").to_str().unwrap().into(),
    ];
    config.skip = vec!["**/cache".into()];
    config.exclude_root = false;
    let result = Scanner::new(&config).unwrap().scan();
    assert!(result.folders.is_empty());
    assert_eq!(result.entries, 0);
    assert_eq!(result.errors, 0);
}

#[test]
fn overlapping_roots_share_traversal_and_keep_their_metric_depths() {
    let fixture = Fixture::new();
    fixture.file("namespace/pvc/data", 7);
    let mut config = fixture.config();
    config.max_depth = 1;
    config.exclude_root = false;
    config
        .folders
        .push(fixture.root.join("namespace").to_str().unwrap().into());
    config.folders.push(fixture.root.to_str().unwrap().into());
    let result = Scanner::new(&config).unwrap().scan();

    assert_eq!(result.folders.len(), 3);
    assert!(result.folders.values().all(|size| *size == Some(7)));
    assert_eq!(result.entries, 3);

    config.exclude_root = true;
    let result = Scanner::new(&config).unwrap().scan();
    assert_eq!(result.folders.len(), 1);
    assert_eq!(result.folders[&fixture.root.join("namespace/pvc")], Some(7));
}

#[test]
fn legacy_config_without_scan_flags_keeps_root_metrics_and_full_sizes() {
    let fixture = Fixture::new();
    let folders = [
        "cameras",
        "loki",
        "prometheus",
        "scm",
        "den-backup",
        "jenkins",
        "mariadb",
        "music",
        "http",
        "photos",
    ];
    for (index, folder) in folders.iter().enumerate() {
        fixture.file(&format!("{folder}/nested/deep/data"), index + 1);
        fixture.file(&format!("{folder}/direct"), 2);
    }
    let config: Config = serde_json::from_value(serde_json::json!({
        "bind": "0.0.0.0",
        "port": 9978,
        "metrics_path": "/metrics",
        "folders": folders.iter().map(|folder| fixture.root.join(folder)).collect::<Vec<_>>()
    }))
    .unwrap();
    let result = Scanner::new(&config).unwrap().scan();
    assert_eq!(result.errors, 0);
    assert_eq!(result.folders.len(), folders.len());
    for (index, folder) in folders.iter().enumerate() {
        assert_eq!(
            result.folders[&fixture.root.join(folder)],
            Some(index as u64 + 3)
        );
    }
}

#[test]
fn missing_overlapping_root_is_reported_without_rescanning_its_parent() {
    let fixture = Fixture::new();
    fixture.file("data", 3);
    let missing = fixture.root.join("missing");
    let mut config = fixture.config();
    config.exclude_root = false;
    config.folders.push(missing.to_str().unwrap().into());
    let result = Scanner::new(&config).unwrap().scan();
    assert_eq!(result.errors, 1);
    assert_eq!(result.folders[&missing], None);
    assert_eq!(result.folders[&fixture.root], Some(3));
    assert_eq!(result.entries, 1);
}

#[test]
fn empty_directory_is_zero_but_missing_root_is_an_error() {
    let fixture = Fixture::new();
    let mut config = fixture.config();
    config.exclude_root = false;
    let missing = fixture.root.join("missing");
    // A separate root avoids treating the missing path as an undiscovered child.
    config.folders = vec![missing.to_str().unwrap().into()];
    let missing_result = Scanner::new(&config).unwrap().scan();
    assert_eq!(missing_result.folders[&missing], None);
    assert_eq!(missing_result.errors, 1);
    assert_eq!(missing_result.disappeared_entries, 0);

    config.folders = vec![fixture.root.to_str().unwrap().into()];
    let empty_result = Scanner::new(&config).unwrap().scan();
    assert_eq!(empty_result.folders[&fixture.root], Some(0));
    assert_eq!(empty_result.errors, 0);
}

#[cfg(unix)]
#[test]
fn unreadable_subtree_invalidates_ancestors_but_skip_avoids_the_error() {
    let mut fixture = Fixture::new();
    fixture.file("namespace/blocked/data", 100);
    fixture.file("namespace/healthy/data", 3);
    let blocked = fixture.restrict("namespace/blocked");
    // Root and CAP_DAC_OVERRIDE can bypass these permissions.
    if fs::read_dir(&blocked).is_ok() {
        eprintln!("Permission test skipped: this user can bypass directory permissions");
        return;
    }
    let mut config = fixture.config();
    config.exclude_root = false;
    let result = Scanner::new(&config).unwrap().scan();
    assert_eq!(result.errors, 1);
    assert_eq!(result.folders[&fixture.root], None);
    assert_eq!(result.folders[&fixture.root.join("namespace")], None);
    assert_eq!(result.folders[&blocked], None);
    assert_eq!(
        result.folders[&fixture.root.join("namespace/healthy")],
        Some(3)
    );

    config.skip = vec!["**/blocked".into()];
    let result = Scanner::new(&config).unwrap().scan();
    assert_eq!(result.errors, 0);
    assert_eq!(result.folders[&fixture.root], Some(3));
    assert!(!result.folders.contains_key(&blocked));
}

#[cfg(unix)]
#[test]
fn directory_symlinks_are_not_followed_or_published() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new();
    fixture.file("namespace/data", 4);
    let link = fixture.root.join("namespace/back");
    symlink("..", &link).unwrap();
    let result = Scanner::new(&fixture.config()).unwrap().scan();
    assert_eq!(result.folders.len(), 1);
    assert_eq!(result.folders[&fixture.root.join("namespace")], Some(6));
    assert_eq!(result.entries, 3);

    let mut config = fixture.config();
    config.folders = vec![link.to_str().unwrap().into()];
    config.exclude_root = false;
    let result = Scanner::new(&config).unwrap().scan();
    assert_eq!(result.errors, 1);
    assert_eq!(result.folders[&link], None);
}

#[test]
fn rate_limit_paces_a_scan() {
    let fixture = Fixture::new();
    fixture.file("one", 1);
    fixture.file("two", 1);
    let mut config = fixture.config();
    config.exclude_root = false;
    config.max_entries_per_second = 10;
    let scanner = Scanner::new(&config).unwrap();
    let started = Instant::now();
    let result = scanner.scan();
    assert!(started.elapsed() >= Duration::from_millis(190));
    assert_eq!(result.entries, 2);
    assert_eq!(result.folders[&fixture.root], Some(2));
}

#[test]
fn configuration_errors_are_not_replaced_with_defaults() {
    let fixture = Fixture::new();
    let path = fixture.root.join("config.json");
    assert_eq!(
        Config::load(&path).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    fs::write(&path, "{invalid json").unwrap();
    assert_eq!(
        Config::load(&path).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    fs::write(&path, r#"{"folders":["/example"],"recusrive":true}"#).unwrap();
    assert_eq!(
        Config::load(&path).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );

    let config: Config = serde_json::from_str(r#"{"folders":["/example"]}"#).unwrap();
    assert!(!config.recursive);
    assert!(!config.exclude_root);
    assert_eq!(config.max_entries_per_second, 0);
    config.validate().unwrap();
}

#[test]
fn invalid_patterns_and_ineffective_configuration_are_rejected() {
    let fixture = Fixture::new();
    let mut config = fixture.config();
    config.skip = vec!["[".into()];
    assert!(Scanner::new(&config).is_err());
    config.skip.clear();
    config.loop_interval = 0;
    assert!(Scanner::new(&config).is_err());
    config.loop_interval = 60;
    config.recursive = false;
    assert!(Scanner::new(&config).is_err());
    config.exclude_root = false;
    config.metrics_path = "/{capture}".into();
    assert!(Scanner::new(&config).is_err());
    config.metrics_path = "/metrics".into();
    config.folders = vec!["/example/../other".into()];
    assert!(Scanner::new(&config).is_err());
}

#[tokio::test]
async fn metrics_escape_labels_and_expose_failed_scans_without_stale_sizes() {
    let path = PathBuf::from("/root/a\"b\\c\nd");
    let mut metrics = Metrics::new("test-host");
    assert!(
        metrics
            .render()
            .contains("folder_scan_last_success_timestamp_seconds{host=\"test-host\"} 0\n")
    );
    metrics.start_scan();
    assert!(
        metrics
            .render()
            .contains("folder_scan_in_progress{host=\"test-host\"} 1\n")
    );
    let mut result = ScanResult::default();
    result.folders.insert(path.clone(), Some(7));
    result.entries = 2;
    metrics.finish_scan(&result, Duration::from_secs(2), 1234.0);

    let shared = Arc::new(RwLock::new(metrics));
    let response = crate::render_metrics(State(Arc::clone(&shared)))
        .await
        .unwrap()
        .into_response();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/plain; version=0.0.4; charset=utf-8"
    );
    let bytes = to_bytes(response.into_body(), 65536).await.unwrap();
    let body = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(body.contains("folder_size{host=\"test-host\", folder=\"/root/a\\\"b\\\\c\\nd\"} 7\n"));
    assert!(body.contains("folder_scan_last_success_timestamp_seconds{host=\"test-host\"} 1234\n"));

    result.folders.insert(path, None);
    result.errors = 1;
    let mut metrics = shared.write().unwrap();
    metrics.finish_scan(&result, Duration::from_secs(3), 1235.0);
    let body = metrics.render();
    assert!(!body.lines().any(|line| line.starts_with("folder_size{")));
    assert!(
        body.lines()
            .any(|line| line.starts_with("folder_scan_success{") && line.ends_with(" 0"))
    );
    assert!(body.contains("folder_scan_errors_total{host=\"test-host\"} 1\n"));
    assert!(body.contains("folder_scan_entries_total{host=\"test-host\"} 4\n"));
    assert!(body.contains("folder_scan_last_success_timestamp_seconds{host=\"test-host\"} 1234\n"));
    assert!(body.contains("folder_scan_in_progress{host=\"test-host\"} 0\n"));
}
