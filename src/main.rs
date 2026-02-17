use std::{fs::File, net::{Ipv4Addr, SocketAddr}};
use axum::{Router, routing::get};
use serde::{Serialize, Deserialize};
use std::io::Write;
use gethostname::gethostname;
use std::path::{Path, PathBuf};
use glob::Pattern;

const METRICS_FILE: &str = "/tmp/folder-size-exporter.tmp";

/// Metrics structure
#[derive(Debug, Serialize)]
struct Metrics {
    body: String,
}

#[derive(Serialize, Deserialize, Clone)]
struct ConfigValues {
    #[serde(default = "default_bind")]
    bind: Ipv4Addr,
    #[serde(default = "default_port")]
    port: u16,
    #[serde(default = "default_loop_interval")]
    loop_interval: u64,
    #[serde(default = "default_metrics_path")]
    metrics_path: String,
    #[serde(default)]
    folders: Vec<String>,
    #[serde(default)]
    skip: Vec<String>,
    #[serde(default)]
    recursive: bool,
    #[serde(default)]
    debug: bool,
    #[serde(default = "default_depth")]
    max_depth: u32,
    #[serde(default)]
    exclude_root: bool,
}

impl Default for ConfigValues {
    fn default() -> Self {
        Self {
            bind: default_bind(),
            port: default_port(),
            loop_interval: default_loop_interval(),
            metrics_path: default_metrics_path(),
            folders: Vec::new(),
            skip: Vec::new(),
            recursive: true,
            max_depth: default_depth(),
            exclude_root: true,
            debug: false,
        }
    }
}

fn default_depth() -> u32 { 1 }
fn default_bind() -> Ipv4Addr {  Ipv4Addr::new(127, 0, 0, 1) }
fn default_port() -> u16 { 9978 }
fn default_metrics_path() -> String { String::from("/metrics") }
fn default_loop_interval() -> u64 { 60 }

/// Get provided dir size
fn get_dir_size<P: AsRef<Path>>(path: P) -> u64 {
    let mut total_size = 0;
    let mut stack = vec![PathBuf::from(path.as_ref())];

    while let Some(current_path) = stack.pop() {
        if let Ok(entries) = std::fs::read_dir(current_path) {
            for entry in entries.flatten() {
                if let Ok(metadata) = entry.metadata() {
                    if metadata.is_dir() {
                        stack.push(entry.path());
                    } else {
                        total_size += metadata.len();
                    }
                }
            }
        }
    }
    total_size
}

/// Get system hostname
fn get_hostname() -> String {
    gethostname().into_string().unwrap_or_else(|_| "noname".to_string())
}

/// Calculate folders sizes and generate metrics
fn calculate_folders_size_and_create_metrics(config: ConfigValues, instanse_name: String) {
    let skip_patterns: Vec<Pattern> = config.skip
        .iter()
        .filter_map(|s| {
            match Pattern::new(s) {
                Ok(p) => Some(p),
                Err(e) => {
                    println!("Error parsing glob pattern '{}': {}", s, e);
                    None
                }
            }
        })
        .collect();

    let should_skip = |path_str: &str| -> bool {
        skip_patterns.iter().any(|p| p.matches(path_str))
    };

    let root_folders_set: std::collections::HashSet<String> = config.folders.iter().cloned().collect();

    loop {
        let start_time = std::time::Instant::now();
        let mut collected_metrics: Vec<Metrics> = vec![];
        let mut folders_to_scan: Vec<String> = vec![];

        for root_folder_str in &config.folders {
            let root_path = std::path::PathBuf::from(root_folder_str);
            if !root_path.exists() { continue; }

            // Check root
            if !config.exclude_root && !should_skip(root_folder_str) {
                folders_to_scan.push(root_folder_str.clone());
            }

            if config.recursive && config.max_depth > 0 {
                let mut stack = vec![(root_path.clone(), 0)];

                while let Some((current_path, current_depth)) = stack.pop() {
                    if current_depth < config.max_depth {
                        if let Ok(entries) = std::fs::read_dir(&current_path) {
                            for entry in entries.flatten() {
                                let path = entry.path();
                                if path.is_dir() {
                                    let path_str = path.to_string_lossy().to_string();

                                    // Cehck mask
                                    if should_skip(&path_str) {
                                        continue;
                                    }

                                    folders_to_scan.push(path_str);

                                    if current_depth + 1 < config.max_depth {
                                        stack.push((path, current_depth + 1));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        folders_to_scan.sort();
        folders_to_scan.dedup();

        if config.exclude_root {
            folders_to_scan.retain(|f| !root_folders_set.contains(f));
        }

        for folder in folders_to_scan {
            if config.debug {
               eprintln!("Getting size of {}", &folder);
            };
            let size = get_dir_size(&folder);
            let metric = format!("folder_size{{host=\"{}\", folder=\"{}\"}} {}", instanse_name, folder, size);
            collected_metrics.push(Metrics { body: metric });
        }

        let temp_file = format!("{}.tmp", METRICS_FILE);
        {
            let mut file = File::create(&temp_file).unwrap();
            for m in &collected_metrics {
                writeln!(file, "{}", m.body).unwrap();
            }
        }
        std::fs::rename(temp_file, METRICS_FILE).unwrap();

        if config.debug {
            eprintln!("Cycle finished in {:?}.", start_time.elapsed());
        }
        std::thread::sleep(std::time::Duration::from_secs(config.loop_interval));
    }
}

/// Read the temporary file with list of all metrics and render the ouput
async fn render_metrics() -> String {
    std::fs::read_to_string(METRICS_FILE).unwrap_or_else(|_| "# Metrics not yet collected".to_string())
}

/// Main function.
#[tokio::main]
async fn main() {
    let config_values: ConfigValues = std::fs::read_to_string("/etc/folder-size-exporter/config.json")
        .ok()
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default();

    // get hostname and set as instanse label
    let instanse_name = get_hostname();

    // Start main threat to collect metrics
    let config_for_worker = config_values.clone();
    tokio::task::spawn_blocking(move || calculate_folders_size_and_create_metrics(
        config_for_worker,
        instanse_name
    ));

    // Print out how the server is startiing and the version
    eprintln!("Starting version: {}", env!("CARGO_PKG_VERSION"));
    eprintln!("Starting server at: http://{}:{}{}", config_values.bind, config_values.port, config_values.metrics_path);

    // Expose metrics
    let addr = SocketAddr::from((config_values.bind, config_values.port));
    let router = Router::new().route(config_values.metrics_path.as_str(), get(render_metrics));
    axum_server::Server::bind(addr)
        .serve(router.into_make_service())
        .await
        .unwrap();
}
