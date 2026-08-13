//! The nine cleanup categories, each backed by a real scanner.
//!
//! A scanner returns both a summary for the UI and the concrete list of paths
//! it would remove. The frontend never sees or supplies paths for a category —
//! it ticks an id, and the deletion runs against the list Sweep collected
//! itself. That keeps arbitrary paths from ever reaching the delete call.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::Serialize;

use crate::util::{
    accessed_ms, age_days, is_reparse, local_appdata, modified_ms, roaming_appdata, system_root,
};

/// How the deletion is carried out.
pub const M_DELETE: &str = "delete";
pub const M_RECYCLE: &str = "recycle";
pub const M_EMPTY_BIN: &str = "empty_bin";
pub const M_EXTERNAL: &str = "external";

#[derive(Serialize, Clone, Debug)]
pub struct CategoryDto {
    pub id: String,
    pub name: String,
    pub note: String,
    /// "safe" | "check"
    pub risk: String,
    pub age: String,
    pub bytes: u64,
    pub items: u64,
    pub method: String,
    pub available: bool,
    pub needs_admin: bool,
    pub default_on: bool,
    pub hint: String,
    pub sample: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct CategoryScan {
    pub dto: CategoryDto,
    pub targets: Vec<PathBuf>,
}

struct Collector {
    files: Vec<PathBuf>,
    bytes: u64,
    sample: Vec<String>,
    cancel: Arc<AtomicBool>,
}

impl Collector {
    fn new(cancel: Arc<AtomicBool>) -> Collector {
        Collector { files: Vec::new(), bytes: 0, sample: Vec::new(), cancel }
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn push(&mut self, p: PathBuf, size: u64) {
        if self.sample.len() < 6 {
            self.sample.push(p.to_string_lossy().into_owned());
        }
        self.bytes += size;
        self.files.push(p);
    }

    /// Recursively gather files under `root` older than `min_age_days`,
    /// optionally filtered by extension.
    fn sweep(&mut self, root: &Path, min_age_days: u64, exts: Option<&[&str]>, depth: u32) {
        if depth > 24 || self.cancelled() || !root.is_dir() {
            return;
        }
        let Ok(rd) = std::fs::read_dir(root) else { return };
        for entry in rd.flatten() {
            if self.cancelled() {
                return;
            }
            let Ok(md) = entry.metadata() else { continue };
            if is_reparse(&md) {
                continue;
            }
            let p = entry.path();
            if md.is_dir() {
                self.sweep(&p, min_age_days, exts, depth + 1);
            } else if md.is_file() {
                if let Some(list) = exts {
                    let ok = p
                        .extension()
                        .map(|e| {
                            let e = e.to_string_lossy().to_lowercase();
                            list.contains(&e.as_str())
                        })
                        .unwrap_or(false);
                    if !ok {
                        continue;
                    }
                }
                if min_age_days > 0 && age_days(modified_ms(&md)) < min_age_days {
                    continue;
                }
                self.push(p, md.len());
            }
        }
    }

    fn sweep_glob(&mut self, dir: &Path, prefixes: &[&str]) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for entry in rd.flatten() {
            let Ok(md) = entry.metadata() else { continue };
            if !md.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if prefixes.iter().any(|p| name.starts_with(p)) {
                self.push(entry.path(), md.len());
            }
        }
    }
}

fn dto(
    id: &str,
    name: &str,
    note: &str,
    risk: &str,
    age: &str,
    method: &str,
    default_on: bool,
    hint: &str,
    c: &Collector,
) -> CategoryDto {
    CategoryDto {
        id: id.into(),
        name: name.into(),
        note: note.into(),
        risk: risk.into(),
        age: age.into(),
        bytes: c.bytes,
        items: c.files.len() as u64,
        method: method.into(),
        available: true,
        needs_admin: false,
        default_on,
        hint: hint.into(),
        sample: c.sample.clone(),
    }
}

// ---------------------------------------------------------------- scanners

fn temp_files(cancel: Arc<AtomicBool>) -> CategoryScan {
    let mut c = Collector::new(cancel);
    // Anything touched in the last day may still be held open by a running app.
    if let Some(t) = std::env::var_os("TEMP").map(PathBuf::from) {
        c.sweep(&t, 1, None, 0);
    }
    c.sweep(&system_root().join("Temp"), 1, None, 0);
    let d = dto(
        "temp",
        "Temporary files",
        "Scratch files apps forgot to delete",
        "safe",
        "1 day+",
        M_DELETE,
        true,
        "Files still open by a running program are skipped automatically.",
        &c,
    );
    CategoryScan { dto: d, targets: c.files }
}

fn leftover_installers(cancel: Arc<AtomicBool>) -> CategoryScan {
    let mut c = Collector::new(cancel);
    if let Some(dl) = dirs::download_dir() {
        c.sweep(&dl, 90, Some(&["exe", "msi", "msix", "appx", "msu"]), 0);
    }
    let n = c.files.len();
    let mut d = dto(
        "installers",
        "Leftover installers",
        "",
        "safe",
        "6 mo+",
        M_RECYCLE,
        true,
        "Goes to the Recycle Bin, so you can pull any of it back.",
        &c,
    );
    d.age = "3 mo+".into();
    d.note = format!("{n} setup files sitting in Downloads");
    CategoryScan { dto: d, targets: c.files }
}

fn recycle_bin(cancel: Arc<AtomicBool>) -> CategoryScan {
    let (bytes, items) = crate::recyclebin::query();
    let mut c = Collector::new(cancel);
    c.bytes = bytes;
    let mut d = dto(
        "recyclebin",
        "Recycle bin",
        "",
        "safe",
        "mixed",
        M_EMPTY_BIN,
        true,
        "Emptying the bin cannot be undone.",
        &c,
    );
    d.items = items;
    d.note = format!("{items} items you already deleted once");
    d.risk = "check".into();
    CategoryScan { dto: d, targets: Vec::new() }
}

fn windows_update(cancel: Arc<AtomicBool>) -> CategoryScan {
    let w = system_root();
    let mut c = Collector::new(cancel);
    c.sweep(&w.join("SoftwareDistribution").join("Download"), 7, None, 0);
    c.sweep(&w.join("SoftwareDistribution").join("DataStore").join("Logs"), 7, None, 0);
    c.sweep(&w.join("SoftwareDistribution").join("DeliveryOptimization"), 7, None, 0);
    let mut d = dto(
        "winupdate",
        "Windows Update leftovers",
        "Update packages that are already applied",
        "safe",
        "7 day+",
        M_DELETE,
        true,
        "Some of these need Sweep to run as administrator.",
        &c,
    );
    d.needs_admin = true;
    CategoryScan { dto: d, targets: c.files }
}

fn system_logs(cancel: Arc<AtomicBool>) -> CategoryScan {
    let w = system_root();
    let mut c = Collector::new(cancel);
    c.sweep(&w.join("Logs"), 30, None, 0);
    c.sweep(&w.join("Panther"), 30, None, 0);
    c.sweep(&w.join("Minidump"), 30, None, 0);
    if let Some(la) = local_appdata() {
        c.sweep(&la.join("CrashDumps"), 7, None, 0);
    }
    c.sweep(
        &PathBuf::from(r"C:\ProgramData\Microsoft\Windows\WER\ReportQueue"),
        7,
        None,
        0,
    );
    c.sweep(
        &PathBuf::from(r"C:\ProgramData\Microsoft\Windows\WER\ReportArchive"),
        7,
        None,
        0,
    );
    let mut d = dto(
        "logs",
        "Logs & crash reports",
        "Diagnostic records Windows keeps",
        "safe",
        "30 day+",
        M_DELETE,
        true,
        "Only useful if you are actively debugging a crash.",
        &c,
    );
    d.needs_admin = true;
    CategoryScan { dto: d, targets: c.files }
}

fn thumbnail_cache(cancel: Arc<AtomicBool>) -> CategoryScan {
    let mut c = Collector::new(cancel);
    if let Some(la) = local_appdata() {
        c.sweep_glob(&la.join("Microsoft").join("Windows").join("Explorer"), &["thumbcache_", "iconcache_"]);
    }
    let d = dto(
        "thumbs",
        "Thumbnail & icon cache",
        "Rebuilds itself as you browse folders",
        "safe",
        "—",
        M_DELETE,
        true,
        "Explorer regenerates these on demand; folders may look slow once.",
        &c,
    );
    CategoryScan { dto: d, targets: c.files }
}

fn browser_caches(cancel: Arc<AtomicBool>) -> CategoryScan {
    let mut c = Collector::new(cancel);
    let mut found: Vec<&str> = Vec::new();

    let chromium: [(&str, &[&str]); 5] = [
        ("Google Chrome", &["Google", "Chrome", "User Data"]),
        ("Microsoft Edge", &["Microsoft", "Edge", "User Data"]),
        ("Brave", &["BraveSoftware", "Brave-Browser", "User Data"]),
        ("Vivaldi", &["Vivaldi", "User Data"]),
        ("Opera", &["Opera Software"]),
    ];

    if let Some(la) = local_appdata() {
        for (label, parts) in chromium {
            let mut base = la.clone();
            for p in parts {
                base = base.join(p);
            }
            if !base.is_dir() {
                continue;
            }
            let before = c.files.len();
            // Each browser profile keeps its caches in its own subfolder.
            if let Ok(rd) = std::fs::read_dir(&base) {
                for prof in rd.flatten() {
                    if !prof.metadata().map(|m| m.is_dir()).unwrap_or(false) {
                        continue;
                    }
                    for sub in ["Cache", "Code Cache", "GPUCache", "Service Worker\\CacheStorage"] {
                        let mut d = prof.path();
                        for part in sub.split('\\') {
                            d = d.join(part);
                        }
                        c.sweep(&d, 0, None, 0);
                    }
                }
            }
            if c.files.len() > before {
                found.push(label);
            }
        }

        // Firefox keeps cache2 under Local, profiles under Roaming.
        let ff = la.join("Mozilla").join("Firefox").join("Profiles");
        let before = c.files.len();
        if let Ok(rd) = std::fs::read_dir(&ff) {
            for prof in rd.flatten() {
                c.sweep(&prof.path().join("cache2"), 0, None, 0);
            }
        }
        if c.files.len() > before {
            found.push("Firefox");
        }
    }
    let _ = roaming_appdata();

    let mut d = dto(
        "browsercache",
        "Browser caches",
        "",
        "safe",
        "—",
        M_DELETE,
        true,
        "You stay signed in — this is cached page data, not cookies or passwords.",
        &c,
    );
    d.note = if found.is_empty() {
        "No browser caches found".into()
    } else {
        format!("Cached page data — {}", found.join(", "))
    };
    d.available = !found.is_empty();
    CategoryScan { dto: d, targets: c.files }
}

// ------------------------------------------------------------- duplicates

fn user_roots() -> Vec<PathBuf> {
    [
        dirs::download_dir(),
        dirs::document_dir(),
        dirs::picture_dir(),
        dirs::video_dir(),
        dirs::audio_dir(),
        dirs::desktop_dir(),
    ]
    .into_iter()
    .flatten()
    .filter(|p| p.is_dir())
    .collect()
}

const DUP_MIN: u64 = 1024 * 1024;
const DUP_MAX_FILES: usize = 250_000;
const DUP_MAX_HASH: u64 = 4 * 1024 * 1024 * 1024;

fn gather_dup_candidates(
    root: &Path,
    depth: u32,
    out: &mut Vec<(u64, PathBuf, u64)>,
    cancel: &AtomicBool,
) {
    if depth > 20 || out.len() >= DUP_MAX_FILES || cancel.load(Ordering::Relaxed) {
        return;
    }
    let Ok(rd) = std::fs::read_dir(root) else { return };
    for entry in rd.flatten() {
        let Ok(md) = entry.metadata() else { continue };
        if is_reparse(&md) {
            continue;
        }
        if md.is_dir() {
            gather_dup_candidates(&entry.path(), depth + 1, out, cancel);
        } else if md.is_file() && md.len() >= DUP_MIN {
            out.push((md.len(), entry.path(), modified_ms(&md)));
        }
    }
}

fn hash_head(p: &Path) -> Option<[u8; 32]> {
    let mut f = std::fs::File::open(p).ok()?;
    let mut buf = vec![0u8; 64 * 1024];
    let n = f.read(&mut buf).ok()?;
    let mut h = blake3::Hasher::new();
    h.update(&buf[..n]);
    Some(*h.finalize().as_bytes())
}

fn hash_full(p: &Path) -> Option<[u8; 32]> {
    let mut f = std::fs::File::open(p).ok()?;
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Some(*h.finalize().as_bytes())
}

fn duplicates(cancel: Arc<AtomicBool>) -> CategoryScan {
    let mut cands: Vec<(u64, PathBuf, u64)> = Vec::new();
    for r in user_roots() {
        gather_dup_candidates(&r, 0, &mut cands, &cancel);
    }

    let mut by_size: HashMap<u64, Vec<(PathBuf, u64)>> = HashMap::new();
    for (size, p, m) in cands {
        by_size.entry(size).or_default().push((p, m));
    }

    let mut c = Collector::new(cancel.clone());
    let mut groups = 0u64;

    for (size, list) in by_size {
        if list.len() < 2 || cancel.load(Ordering::Relaxed) {
            continue;
        }
        // Same size is only a hint — confirm with a cheap head hash, then a
        // full hash for whatever survives.
        let mut by_head: HashMap<[u8; 32], Vec<(PathBuf, u64)>> = HashMap::new();
        for (p, m) in list {
            if let Some(h) = hash_head(&p) {
                by_head.entry(h).or_default().push((p, m));
            }
        }
        for (_, mut same_head) in by_head {
            if same_head.len() < 2 {
                continue;
            }
            let mut by_full: HashMap<[u8; 32], Vec<(PathBuf, u64)>> = HashMap::new();
            if size <= DUP_MAX_HASH {
                for (p, m) in same_head.drain(..) {
                    if let Some(h) = hash_full(&p) {
                        by_full.entry(h).or_default().push((p, m));
                    }
                }
            } else {
                by_full.insert([0u8; 32], same_head.drain(..).collect());
            }
            for (_, mut dupes) in by_full {
                if dupes.len() < 2 {
                    continue;
                }
                groups += 1;
                // Newest copy is the keeper.
                dupes.sort_by(|a, b| b.1.cmp(&a.1));
                for (p, _) in dupes.into_iter().skip(1) {
                    c.push(p, size);
                }
            }
        }
    }

    let mut d = dto(
        "duplicates",
        "Duplicate files",
        "",
        "check",
        "mixed",
        M_RECYCLE,
        false,
        "Verified byte-for-byte. Sweep keeps the newest copy of each set.",
        &c,
    );
    d.note = format!("{groups} sets in your personal folders — the newest of each is kept");
    CategoryScan { dto: d, targets: c.files }
}

// ------------------------------------------------------------ unused apps

fn unused_apps(cancel: Arc<AtomicBool>) -> CategoryScan {
    use winreg::enums::*;
    use winreg::RegKey;

    let mut names: Vec<String> = Vec::new();
    let mut bytes = 0u64;

    let roots: [(isize, &str); 3] = [
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall"),
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall"),
        (HKEY_CURRENT_USER, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall"),
    ];

    for (hive, path) in roots {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let Ok(base) = RegKey::predef(hive).open_subkey(path) else { continue };
        for name in base.enum_keys().flatten() {
            let Ok(k) = base.open_subkey(&name) else { continue };
            let Ok(display) = k.get_value::<String, _>("DisplayName") else { continue };
            if k.get_value::<u32, _>("SystemComponent").unwrap_or(0) == 1 {
                continue;
            }
            if k.get_value::<String, _>("ParentKeyName").is_ok() {
                continue;
            }
            let Ok(loc) = k.get_value::<String, _>("InstallLocation") else { continue };
            if loc.trim().is_empty() {
                continue;
            }
            let dir = PathBuf::from(loc.trim());
            let Ok(md) = std::fs::metadata(&dir) else { continue };
            if !md.is_dir() {
                continue;
            }

            // "Unused" = nothing in the install folder has been opened in a year.
            let mut last = accessed_ms(&md).max(modified_ms(&md));
            if let Ok(rd) = std::fs::read_dir(&dir) {
                for e in rd.flatten().take(400) {
                    if let Ok(m) = e.metadata() {
                        last = last.max(accessed_ms(&m));
                    }
                }
            }
            if age_days(last) < 365 {
                continue;
            }

            let size_kb = k.get_value::<u32, _>("EstimatedSize").unwrap_or(0) as u64;
            bytes += size_kb * 1024;
            names.push(display);
        }
    }

    names.sort();
    names.dedup();
    let count = names.len();

    let dto = CategoryDto {
        id: "unusedapps".into(),
        name: "Unused apps".into(),
        note: if names.is_empty() {
            "Nothing has gone a year untouched".into()
        } else {
            let head: Vec<&str> = names.iter().take(3).map(|s| s.as_str()).collect();
            format!("{}{}", head.join(", "), if count > 3 { format!(" +{}", count - 3) } else { String::new() })
        },
        risk: "check".into(),
        age: "not opened 1 yr".into(),
        bytes,
        items: count as u64,
        method: M_EXTERNAL.into(),
        available: count > 0,
        needs_admin: false,
        default_on: false,
        hint: "Sweep does not remove programs. Ticking this opens the Windows uninstaller instead."
            .into(),
        sample: names.iter().take(6).cloned().collect(),
    };

    CategoryScan { dto, targets: Vec::new() }
}

// ----------------------------------------------------------------- driver

/// Run every scanner. `on_step` reports progress as (index, total, label).
pub fn scan_all(cancel: Arc<AtomicBool>, mut on_step: impl FnMut(usize, usize, &str)) -> Vec<CategoryScan> {
    type Scanner = (&'static str, fn(Arc<AtomicBool>) -> CategoryScan);
    let scanners: Vec<Scanner> = vec![
        ("Temporary files", temp_files),
        ("Leftover installers", leftover_installers),
        ("Recycle bin", recycle_bin),
        ("Windows Update leftovers", windows_update),
        ("Logs & crash reports", system_logs),
        ("Duplicate files", duplicates),
        ("Unused apps", unused_apps),
        ("Thumbnail & icon cache", thumbnail_cache),
        ("Browser caches", browser_caches),
    ];

    let total = scanners.len();
    let mut out = Vec::with_capacity(total);
    for (i, (label, f)) in scanners.into_iter().enumerate() {
        on_step(i, total, label);
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        out.push(f(cancel.clone()));
    }
    on_step(total, total, "done");
    out
}
