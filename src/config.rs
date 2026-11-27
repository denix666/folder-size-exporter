use std::{fs, io, net::Ipv4Addr, path::Path};

use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub bind: Ipv4Addr,
    pub port: u16,
    pub metrics_path: String,
    pub loop_interval: u64,
    pub folders: Vec<String>,
    pub skip: Vec<String>,
    pub recursive: bool,
    pub max_depth: usize,
    pub exclude_root: bool,
    pub debug: bool,
    pub max_entries_per_second: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bind: Ipv4Addr::LOCALHOST,
            port: 9978,
            metrics_path: "/metrics".into(),
            loop_interval: 60,
            folders: Vec::new(),
            skip: Vec::new(),
            recursive: false,
            max_depth: 1,
            exclude_root: false,
            debug: false,
            max_entries_per_second: 0,
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> io::Result<Self> {
        let contents = fs::read_to_string(path).map_err(|error| {
            io::Error::new(error.kind(), format!("Read {}: {error}", path.display()))
        })?;
        let config: Self = serde_json::from_str(&contents).map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Parse {}: {error}", path.display()),
            )
        })?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> io::Result<()> {
        let invalid = |message| io::Error::new(io::ErrorKind::InvalidInput, message);
        if self.folders.is_empty() || self.folders.iter().any(|folder| folder.is_empty()) {
            return Err(invalid("folders must contain non-empty directory paths"));
        }
        if self.loop_interval == 0 {
            return Err(invalid("loop_interval must be greater than zero"));
        }
        if self.exclude_root && (!self.recursive || self.max_depth == 0) {
            return Err(invalid(
                "No metrics selected: enable recursive with max_depth > 0, or disable exclude_root",
            ));
        }
        if !self.metrics_path.starts_with('/')
            || self.metrics_path.contains(['{', '}', '*', ':', '?', '#'])
        {
            return Err(invalid(
                "metrics_path must be a static HTTP path starting with /",
            ));
        }
        Ok(())
    }
}
