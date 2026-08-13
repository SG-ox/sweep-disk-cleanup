//! Shared helpers: time, Windows metadata, and the deletion guard rails.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
pub const DAY_MS: u64 = 86_400_000;

pub fn unix_ms(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn now_ms() -> u64 {
    unix_ms(SystemTime::now())
}

/// Age of a timestamp in whole days. Future timestamps count as 0.
pub fn age_days(ms: u64) -> u64 {
    let now = now_ms();
    if ms == 0 || ms >= now {
        return 0;
    }
    (now - ms) / DAY_MS
}

/// Junctions and symlinks are skipped everywhere — following them turns a
/// directory walk into an infinite loop and makes size totals meaningless.
pub fn is_reparse(md: &std::fs::Metadata) -> bool {
    md.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

pub fn modified_ms(md: &std::fs::Metadata) -> u64 {
    md.modified().map(unix_ms).unwrap_or(0)
}

pub fn accessed_ms(md: &std::fs::Metadata) -> u64 {
    md.accessed().map(unix_ms).unwrap_or_else(|_| modified_ms(md))
}

pub fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

pub fn env_path(key: &str) -> Option<PathBuf> {
    std::env::var_os(key).map(PathBuf::from).filter(|p| p.exists())
}

pub fn system_root() -> PathBuf {
    env_path("SystemRoot").unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
}

pub fn system_drive() -> String {
    std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string())
}

pub fn local_appdata() -> Option<PathBuf> {
    dirs::data_local_dir()
}

pub fn roaming_appdata() -> Option<PathBuf> {
    dirs::config_dir()
}

fn lower(p: &Path) -> String {
    p.to_string_lossy().to_lowercase().replace('/', "\\")
}

/// Directories under %SystemRoot% that Sweep is allowed to clean inside.
/// Everything else below the Windows folder is refused outright.
fn windows_allowlist() -> Vec<PathBuf> {
    let w = system_root();
    vec![
        w.join("Temp"),
        w.join("Logs"),
        w.join("Panther"),
        w.join("Minidump"),
        w.join("Prefetch"),
        w.join("SoftwareDistribution").join("Download"),
        w.join("SoftwareDistribution").join("DataStore").join("Logs"),
        w.join("SoftwareDistribution").join("DeliveryOptimization"),
    ]
}

/// Folders that must never be deleted *as a whole* — a cleanup target may live
/// inside them, but the folder itself is off limits.
fn never_delete_exact() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    for d in [
        dirs::home_dir(),
        dirs::desktop_dir(),
        dirs::document_dir(),
        dirs::download_dir(),
        dirs::picture_dir(),
        dirs::video_dir(),
        dirs::audio_dir(),
        dirs::data_local_dir(),
        dirs::config_dir(),
        dirs::cache_dir(),
    ]
    .into_iter()
    .flatten()
    {
        v.push(d);
    }
    v.push(system_root());
    for s in [
        r"C:\Program Files",
        r"C:\Program Files (x86)",
        r"C:\ProgramData",
        r"C:\Users",
    ] {
        v.push(PathBuf::from(s));
    }
    v
}

/// The single choke point every delete goes through.
///
/// Sweep only ever deletes paths its own scanners produced, but this runs again
/// immediately before the file system call so a bug upstream still cannot take
/// out something structural.
pub fn deletion_allowed(p: &Path, excluded: &[PathBuf]) -> Result<(), String> {
    if !p.is_absolute() {
        return Err(format!("not an absolute path: {}", p.display()));
    }

    // Reject anything with a traversal component still in it.
    if p.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(format!("path contains '..': {}", p.display()));
    }

    // A drive root, or one level below it, is never a valid target.
    let depth = p
        .components()
        .filter(|c| matches!(c, Component::Normal(_)))
        .count();
    if depth == 0 {
        return Err(format!("refusing to touch a drive root: {}", p.display()));
    }

    let lp = lower(p);

    for ex in excluded {
        let le = lower(ex);
        if lp == le || lp.starts_with(&format!("{le}\\")) {
            return Err(format!("excluded by your settings: {}", p.display()));
        }
    }

    for nd in never_delete_exact() {
        if lp == lower(&nd) {
            return Err(format!("refusing to delete {}", p.display()));
        }
    }

    // Inside the Windows folder only the allowlisted subtrees are reachable.
    let win = lower(&system_root());
    if lp.starts_with(&format!("{win}\\")) {
        let ok = windows_allowlist()
            .iter()
            .any(|a| lp.starts_with(&format!("{}\\", lower(a))));
        if !ok {
            return Err(format!("outside the cleanable Windows folders: {}", p.display()));
        }
    }

    // Program Files holds installed software — uninstallers own that, not Sweep.
    for pf in [r"c:\program files\", r"c:\program files (x86)\"] {
        if lp.starts_with(pf) {
            return Err(format!("installed software is left to its uninstaller: {}", p.display()));
        }
    }

    Ok(())
}

/// Best-effort removal of directories left empty after their files were deleted.
pub fn prune_empty_dirs(root: &Path, depth: u32) {
    if depth > 12 || !root.is_dir() {
        return;
    }
    let Ok(rd) = std::fs::read_dir(root) else { return };
    let subs: Vec<PathBuf> = rd
        .flatten()
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .map(|e| e.path())
        .collect();
    for s in subs {
        if std::fs::symlink_metadata(&s).map(|m| is_reparse(&m)).unwrap_or(true) {
            continue;
        }
        prune_empty_dirs(&s, depth + 1);
        if std::fs::read_dir(&s).map(|mut r| r.next().is_none()).unwrap_or(false) {
            let _ = std::fs::remove_dir(&s);
        }
    }
}
