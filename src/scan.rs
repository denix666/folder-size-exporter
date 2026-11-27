use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, ReadDir},
    io,
    path::{Component, Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use glob::Pattern;

use crate::config::Config;

const MAX_ERROR_SAMPLES: usize = 10;

#[derive(Default, Debug)]
pub struct ScanResult {
    // None means that this directory, or one of its descendants, could not be read.
    pub folders: BTreeMap<PathBuf, Option<u64>>,
    pub entries: u64,
    pub errors: u64,
    pub disappeared_entries: u64,
    pub error_samples: Vec<String>,
}

impl ScanResult {
    fn record_error(&mut self, path: &Path, error: io::Error) {
        self.errors += 1;
        if self.error_samples.len() < MAX_ERROR_SAMPLES {
            self.error_samples
                .push(format!("{}: {error}", path.display()));
        }
    }

    fn entry_error(&mut self, path: &Path, error: io::Error) -> bool {
        if error.kind() == io::ErrorKind::NotFound {
            self.disappeared_entries += 1;
            return false;
        }
        self.record_error(path, error);
        true
    }
}

struct Directory {
    path: PathBuf,
    entries: ReadDir,
    size: u64,
    complete: bool,
}

impl Directory {
    fn open(path: &Path) -> io::Result<Self> {
        Ok(Self {
            path: path.to_owned(),
            entries: fs::read_dir(path)?,
            size: 0,
            complete: true,
        })
    }
}

struct RateLimiter {
    rate: u64,
    batch_size: u64,
    entries: u64,
    started: Instant,
}

impl RateLimiter {
    fn new(rate: u64) -> Self {
        Self {
            rate,
            batch_size: (rate / 10).clamp(1, 100),
            entries: 0,
            started: Instant::now(),
        }
    }

    fn acquire(&mut self) {
        if self.rate == 0 {
            return;
        }
        self.entries += 1;
        if self.entries < self.batch_size {
            return;
        }
        let budget = Duration::from_secs_f64(self.entries as f64 / self.rate as f64);
        if let Some(delay) = budget.checked_sub(self.started.elapsed()) {
            thread::sleep(delay);
        }
        // Do not accumulate credits while the filesystem itself is slow.
        self.started = Instant::now();
        self.entries = 0;
    }
}

pub struct Scanner {
    roots: BTreeSet<PathBuf>,
    skip: Vec<Pattern>,
    recursive: bool,
    max_depth: usize,
    exclude_root: bool,
    max_entries_per_second: u64,
}

impl Scanner {
    pub fn new(config: &Config) -> io::Result<Self> {
        config.validate()?;
        let mut roots = BTreeSet::new();
        for folder in &config.folders {
            if Path::new(folder)
                .components()
                .any(|component| component == Component::ParentDir)
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("Folder paths must not contain .. components: {folder}"),
                ));
            }
            roots.insert(std::path::absolute(folder)?);
        }
        let skip = config
            .skip
            .iter()
            .map(|pattern| {
                Pattern::new(pattern).map_err(|error| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("Invalid skip pattern {pattern:?}: {error}"),
                    )
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        Ok(Self {
            roots,
            skip,
            recursive: config.recursive,
            max_depth: config.max_depth,
            exclude_root: config.exclude_root,
            max_entries_per_second: config.max_entries_per_second,
        })
    }

    fn is_skipped(&self, path: &Path) -> bool {
        self.skip.iter().any(|pattern| pattern.matches_path(path))
    }

    fn is_metric(&self, path: &Path) -> bool {
        if self.exclude_root && self.roots.contains(path) {
            return false;
        }
        self.roots.iter().any(|root| {
            let Ok(relative) = path.strip_prefix(root) else {
                return false;
            };
            let depth = relative.components().count();
            (depth == 0 && !self.exclude_root)
                || (self.recursive && depth > 0 && depth <= self.max_depth)
        })
    }

    fn store_size(&self, result: &mut ScanResult, path: &Path, size: Option<u64>) {
        if self.is_metric(path) {
            result.folders.insert(path.to_owned(), size);
        }
    }

    pub fn scan(&self) -> ScanResult {
        let mut result = ScanResult::default();
        let mut limiter = RateLimiter::new(self.max_entries_per_second);
        let mut walk_roots: Vec<&Path> = Vec::new();
        for root in &self.roots {
            if root.ancestors().any(|ancestor| self.is_skipped(ancestor)) {
                continue;
            }
            // Validate even overlapping roots: missing configured paths must not disappear silently.
            let validation = fs::symlink_metadata(root).and_then(|metadata| {
                if metadata.is_dir() {
                    Ok(())
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Configured root is not a directory (symbolic links are not followed)",
                    ))
                }
            });
            if let Err(error) = validation {
                result.record_error(root, error);
                self.store_size(&mut result, root, None);
                continue;
            }
            // Parents sort before their descendants. Overlapping roots share one traversal.
            if !walk_roots.iter().any(|parent| root.starts_with(parent)) {
                walk_roots.push(root);
            }
        }
        for root in walk_roots {
            self.scan_root(root, &mut result, &mut limiter);
        }
        result
    }

    fn scan_root(&self, root: &Path, result: &mut ScanResult, limiter: &mut RateLimiter) {
        let directory = match Directory::open(root) {
            Ok(directory) => directory,
            Err(error) => {
                result.record_error(root, error);
                self.store_size(result, root, None);
                return;
            }
        };
        // Each frame holds one open directory and a subtotal, not its full file list.
        let mut stack = vec![directory];
        while let Some(current) = stack.last_mut() {
            let Some(entry) = current.entries.next() else {
                let finished = stack.pop().expect("Directory stack is non-empty");
                self.store_size(
                    result,
                    &finished.path,
                    finished.complete.then_some(finished.size),
                );
                if let Some(parent) = stack.last_mut() {
                    parent.size += finished.size;
                    parent.complete &= finished.complete;
                }
                continue;
            };
            limiter.acquire();
            result.entries += 1;
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    current.complete &= !result.entry_error(&current.path, error);
                    continue;
                }
            };
            let path = entry.path();
            // Prune before opening or stat-ing the entry, including below max_depth.
            if self.is_skipped(&path) {
                continue;
            }
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(error) => {
                    current.complete &= !result.entry_error(&path, error);
                    continue;
                }
            };
            if file_type.is_dir() {
                match Directory::open(&path) {
                    Ok(directory) => stack.push(directory),
                    Err(error) => {
                        if result.entry_error(&path, error) {
                            current.complete = false;
                            self.store_size(result, &path, None);
                        }
                    }
                }
                continue;
            }
            match entry.metadata() {
                Ok(metadata) => current.size += metadata.len(),
                Err(error) => current.complete &= !result.entry_error(&path, error),
            }
        }
    }
}
