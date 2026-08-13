//! User preferences, persisted as JSON under %APPDATA%\Sweep.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Settings {
    /// Drive letters ("C:") included in scans.
    pub drives: Vec<String>,
    /// "never" | "weekly" | "daily" | "login"
    pub schedule: String,
    pub confirm_before_delete: bool,
    /// Send cache deletions to the Recycle Bin too, rather than removing them.
    pub use_recycle_bin: bool,
    /// Folders Sweep must never touch.
    pub excluded: Vec<String>,
    /// "instant" | "batched" | "manual"
    pub activity_mode: String,
    /// Warn once a drive passes this percentage full.
    pub warn_pct: u32,
    pub watch_enabled: bool,
}

impl Default for Settings {
    fn default() -> Self {
        let sys = crate::util::system_drive();
        Settings {
            drives: vec![sys],
            schedule: "weekly".into(),
            confirm_before_delete: true,
            use_recycle_bin: true,
            excluded: Vec::new(),
            activity_mode: "batched".into(),
            warn_pct: 85,
            watch_enabled: true,
        }
    }
}

fn dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Sweep")
}

fn file() -> PathBuf {
    dir().join("settings.json")
}

pub fn load() -> Settings {
    match std::fs::read_to_string(file()) {
        Ok(s) => serde_json::from_str(&s).unwrap_or_default(),
        Err(_) => Settings::default(),
    }
}

pub fn save(s: &Settings) -> Result<(), String> {
    std::fs::create_dir_all(dir()).map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(s).map_err(|e| e.to_string())?;
    std::fs::write(file(), json).map_err(|e| e.to_string())
}

impl Settings {
    pub fn excluded_paths(&self) -> Vec<PathBuf> {
        self.excluded.iter().map(PathBuf::from).collect()
    }
}
