use std::{fmt::Write, time::Duration};

use crate::scan::ScanResult;

pub struct Metrics {
    host: String,
    sizes: String,
    successes: String,
    in_progress: bool,
    duration: f64,
    last_success: f64,
    errors_total: u64,
    entries_total: u64,
    disappeared_entries_total: u64,
}

pub fn escape_label(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('"', "\\\"")
}

impl Metrics {
    pub fn new(host: &str) -> Self {
        Self {
            host: escape_label(host),
            sizes: String::new(),
            successes: String::new(),
            in_progress: false,
            duration: 0.0,
            last_success: 0.0,
            errors_total: 0,
            entries_total: 0,
            disappeared_entries_total: 0,
        }
    }

    pub fn start_scan(&mut self) {
        self.in_progress = true;
    }

    pub fn finish_scan(&mut self, result: &ScanResult, duration: Duration, timestamp: f64) {
        let mut sizes = String::new();
        let mut successes = String::new();
        for (folder, size) in &result.folders {
            let labels = format!(
                "host=\"{}\", folder=\"{}\"",
                self.host,
                escape_label(&folder.to_string_lossy())
            );
            if let Some(size) = size {
                writeln!(sizes, "folder_size{{{labels}}} {size}")
                    .expect("Writing to a String cannot fail");
            }
            writeln!(
                successes,
                "folder_scan_success{{{labels}}} {}",
                u8::from(size.is_some())
            )
            .expect("Writing to a String cannot fail");
        }
        self.sizes = sizes;
        self.successes = successes;
        self.duration = duration.as_secs_f64();
        self.errors_total += result.errors;
        self.entries_total += result.entries;
        self.disappeared_entries_total += result.disappeared_entries;
        if result.errors == 0 {
            self.last_success = timestamp;
        }
        self.in_progress = false;
    }

    pub fn render(&self) -> String {
        let mut body = String::from(
            "# HELP folder_size Logical size of non-excluded non-directory entries in bytes.\n\
             # TYPE folder_size gauge\n",
        );
        body.push_str(&self.sizes);
        body.push_str(
            "# HELP folder_scan_success Whether the directory and its descendants were scanned successfully.\n\
             # TYPE folder_scan_success gauge\n",
        );
        body.push_str(&self.successes);
        for (name, kind, help, value) in [
            (
                "folder_scan_in_progress",
                "gauge",
                "Whether a scan is currently running.",
                f64::from(u8::from(self.in_progress)),
            ),
            (
                "folder_scan_duration_seconds",
                "gauge",
                "Duration of the last completed scan, including throttling.",
                self.duration,
            ),
            (
                "folder_scan_last_success_timestamp_seconds",
                "gauge",
                "Unix timestamp of the last scan without I/O errors, or zero before success.",
                self.last_success,
            ),
            (
                "folder_scan_errors_total",
                "counter",
                "Filesystem errors, excluding entries removed during traversal.",
                self.errors_total as f64,
            ),
            (
                "folder_scan_entries_total",
                "counter",
                "Directory entries visited, including skipped entries. Updated after each scan.",
                self.entries_total as f64,
            ),
            (
                "folder_scan_disappeared_entries_total",
                "counter",
                "Entries that disappeared during traversal.",
                self.disappeared_entries_total as f64,
            ),
        ] {
            writeln!(
                body,
                "# HELP {name} {help}\n# TYPE {name} {kind}\n{name}{{host=\"{}\"}} {value}",
                self.host
            )
            .expect("Writing to a String cannot fail");
        }
        body
    }
}
