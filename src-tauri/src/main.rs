#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! Sweep — a disk cleanup tool for Windows.
//!
//! The frontend is a static page; everything it shows comes from these
//! commands. Deletion is deliberately narrow: the UI can select a category id
//! or a path that appeared in a scan index, and nothing else.

mod activity;
mod categories;
mod clean;
mod drives;
mod recyclebin;
mod scan;
mod settings;
mod treemap;
mod util;

use std::collections::HashMap;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use activity::{ActivityEvent, Buffer, Session};
use categories::{CategoryDto, CategoryScan, M_EXTERNAL};
use clean::{CleanProgress, CleanReport};
use drives::DriveInfo;
use scan::{DriveScan, Node, Progress};
use settings::Settings;

// ------------------------------------------------------------------- state

#[derive(Default)]
struct Shared {
    phase: String,
    label: String,
    drive: String,
    drive_index: usize,
    drive_count: usize,
    total_bytes: u64,
    started: u64,
    cat_step: usize,
    cat_total: usize,
}

struct AppState {
    scans: RwLock<HashMap<String, DriveScan>>,
    cats: RwLock<Vec<CategoryScan>>,
    progress: RwLock<Progress>,
    shared: Arc<Mutex<Shared>>,
    cancel: Mutex<Arc<AtomicBool>>,
    busy: AtomicBool,
    settings: RwLock<Settings>,
    activity: Buffer,
    watch: Mutex<Option<Session>>,
}

impl AppState {
    fn new() -> AppState {
        AppState {
            scans: RwLock::new(HashMap::new()),
            cats: RwLock::new(Vec::new()),
            progress: RwLock::new(Progress::default()),
            shared: Arc::new(Mutex::new(Shared::default())),
            cancel: Mutex::new(Arc::new(AtomicBool::new(false))),
            busy: AtomicBool::new(false),
            settings: RwLock::new(settings::load()),
            activity: activity::new_buffer(),
            watch: Mutex::new(None),
        }
    }
}

// -------------------------------------------------------------------- dtos

#[derive(Serialize, Clone)]
struct SysInfo {
    computer: String,
    user: String,
    elevated: bool,
}

#[derive(Serialize, Clone)]
struct Crumb {
    name: String,
    path: String,
}

#[derive(Serialize, Clone)]
struct MapView {
    path: String,
    name: String,
    size: u64,
    own: u64,
    files: u64,
    dirs: u64,
    modified: u64,
    breadcrumb: Vec<Crumb>,
    cells: Vec<treemap::Cell>,
    scanned: bool,
    /// Bytes and folder count left off the map for being too small to draw.
    omitted: u64,
    omitted_n: usize,
}

#[derive(Serialize, Clone)]
struct DriveScanSummary {
    letter: String,
    size: u64,
    files: u64,
    dirs: u64,
    scanned_at: u64,
    duration_ms: u64,
    complete: bool,
}

#[derive(Serialize, Clone)]
struct Overview {
    progress: Progress,
    scanned: Vec<DriveScanSummary>,
    categories: Vec<CategoryDto>,
    reclaimable: u64,
    category_count: usize,
    last_scan: u64,
}

#[derive(Serialize, Clone)]
struct FileDto {
    path: String,
    name: String,
    dir: String,
    size: u64,
    modified: u64,
    accessed: u64,
    kind: String,
}

fn kind_for(name: &str) -> &'static str {
    let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
    match ext.as_str() {
        "exe" | "msi" | "msix" | "appx" | "msu" => "Installer",
        "zip" | "7z" | "rar" | "tar" | "gz" | "iso" => "Archive",
        "mp4" | "mkv" | "mov" | "avi" | "wmv" | "webm" => "Video",
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "tif" | "tiff" | "raw" | "cr2" | "nef" => "Image",
        "mp3" | "wav" | "flac" | "aac" | "m4a" | "ogg" => "Audio",
        "vhd" | "vhdx" | "vmdk" | "img" | "bak" => "Disk image",
        "pdf" | "docx" | "doc" | "xlsx" | "pptx" | "txt" => "Document",
        "sys" | "dll" | "dmp" | "pdb" => "System",
        "log" => "Log",
        "db" | "sqlite" | "dat" | "cache" => "Cache",
        _ => "File",
    }
}

// ---------------------------------------------------------------- commands

#[tauri::command]
fn sys_info() -> SysInfo {
    SysInfo {
        computer: std::env::var("COMPUTERNAME").unwrap_or_else(|_| "THIS PC".into()),
        user: std::env::var("USERNAME").unwrap_or_default(),
        // Only administrators can enumerate the registry hive folder.
        elevated: std::fs::read_dir(r"C:\Windows\System32\config").is_ok(),
    }
}

#[tauri::command]
fn list_drives() -> Vec<DriveInfo> {
    drives::list()
}

#[tauri::command]
fn get_settings(state: State<AppState>) -> Settings {
    state.settings.read().unwrap().clone()
}

#[tauri::command]
fn save_settings(app: AppHandle, state: State<AppState>, next: Settings) -> Result<Settings, String> {
    settings::save(&next)?;
    *state.settings.write().unwrap() = next.clone();
    sync_watcher(&app, &state);
    Ok(next)
}

#[tauri::command]
fn overview(state: State<AppState>) -> Overview {
    let scans = state.scans.read().unwrap();
    let cats = state.cats.read().unwrap();
    let dtos: Vec<CategoryDto> = cats.iter().map(|c| c.dto.clone()).collect();
    let reclaimable = dtos
        .iter()
        .filter(|d| d.available && d.method != M_EXTERNAL)
        .map(|d| d.bytes)
        .sum();

    let mut scanned: Vec<DriveScanSummary> = scans
        .values()
        .map(|s| DriveScanSummary {
            letter: s.letter.clone(),
            size: s.root.size,
            files: s.root.files,
            dirs: s.root.dirs,
            scanned_at: s.scanned_at,
            duration_ms: s.duration_ms,
            complete: s.complete,
        })
        .collect();
    scanned.sort_by(|a, b| a.letter.cmp(&b.letter));

    Overview {
        progress: state.progress.read().unwrap().clone(),
        last_scan: scanned.iter().map(|s| s.scanned_at).max().unwrap_or(0),
        category_count: dtos.len(),
        categories: dtos,
        reclaimable,
        scanned,
    }
}

#[tauri::command]
fn categories(state: State<AppState>) -> Vec<CategoryDto> {
    state.cats.read().unwrap().iter().map(|c| c.dto.clone()).collect()
}

#[tauri::command]
fn cancel_scan(state: State<AppState>) {
    state.cancel.lock().unwrap().store(true, Ordering::Relaxed);
}

#[tauri::command]
fn start_scan(app: AppHandle, state: State<AppState>, drives: Vec<String>) -> Result<(), String> {
    if state.busy.swap(true, Ordering::SeqCst) {
        return Err("a scan is already running".into());
    }

    let cancel = Arc::new(AtomicBool::new(false));
    *state.cancel.lock().unwrap() = cancel.clone();

    let all = drives::list();
    let picked: Vec<DriveInfo> = all
        .into_iter()
        .filter(|d| d.scannable && drives.iter().any(|x| x.trim_end_matches('\\').eq_ignore_ascii_case(&d.letter)))
        .collect();

    if picked.is_empty() {
        state.busy.store(false, Ordering::SeqCst);
        return Err("no scannable drives selected".into());
    }

    let ctx = Arc::new(scan::Ctx::new(cancel.clone()));
    let shared = state.shared.clone();
    {
        let mut s = shared.lock().unwrap();
        *s = Shared {
            phase: "drives".into(),
            label: "Reading folders".into(),
            drive: picked[0].letter.clone(),
            drive_index: 0,
            drive_count: picked.len(),
            total_bytes: picked.iter().map(|d| d.used).sum::<u64>().max(1),
            started: util::now_ms(),
            cat_step: 0,
            cat_total: 9,
        };
    }

    // Progress pump: reads the walker's atomics and pushes an event to the UI.
    {
        let app = app.clone();
        let ctx = ctx.clone();
        let shared = shared.clone();
        let cancel = cancel.clone();
        std::thread::spawn(move || loop {
            let st = app.state::<AppState>();
            let p = build_progress(&ctx, &shared, true, false, cancel.load(Ordering::Relaxed));
            let finished = !st.busy.load(Ordering::SeqCst);
            if finished {
                break;
            }
            *st.progress.write().unwrap() = p.clone();
            let _ = app.emit("sweep:progress", p);
            std::thread::sleep(Duration::from_millis(130));
        });
    }

    // Worker.
    {
        let app = app.clone();
        std::thread::spawn(move || {
            let handle = app.clone();
            for (i, d) in picked.iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                {
                    let mut s = shared.lock().unwrap();
                    s.drive = d.letter.clone();
                    s.drive_index = i;
                }
                let result = scan::scan_drive(&d.letter, &ctx);
                let st = handle.state::<AppState>();
                st.scans.write().unwrap().insert(d.letter.clone(), result);
                let _ = handle.emit("sweep:drive-done", d.letter.clone());
            }

            if !cancel.load(Ordering::Relaxed) {
                {
                    let mut s = shared.lock().unwrap();
                    s.phase = "categories".into();
                    s.label = "Checking what is safe to clear".into();
                }
                let sh = shared.clone();
                let found = categories::scan_all(cancel.clone(), move |i, total, label| {
                    let mut s = sh.lock().unwrap();
                    s.cat_step = i;
                    s.cat_total = total;
                    s.label = format!("Checking {label}");
                });
                let st = handle.state::<AppState>();
                *st.cats.write().unwrap() = found;
            }

            let st = handle.state::<AppState>();
            let final_progress = build_progress(&ctx, &shared, false, true, cancel.load(Ordering::Relaxed));
            *st.progress.write().unwrap() = final_progress.clone();
            st.busy.store(false, Ordering::SeqCst);
            let _ = handle.emit("sweep:progress", final_progress);
            let _ = handle.emit("sweep:scan-done", cancel.load(Ordering::Relaxed));
        });
    }

    Ok(())
}

fn build_progress(
    ctx: &scan::Ctx,
    shared: &Arc<Mutex<Shared>>,
    running: bool,
    done: bool,
    cancelled: bool,
) -> Progress {
    let s = shared.lock().unwrap();
    let bytes = ctx.bytes.load(Ordering::Relaxed);
    let files = ctx.files.load(Ordering::Relaxed);
    let elapsed = util::now_ms().saturating_sub(s.started);

    // The walk owns the first 88% of the bar, the category scanners the rest.
    let pct = if done {
        100.0
    } else if s.phase == "categories" {
        88.0 + (s.cat_step as f64 / s.cat_total.max(1) as f64) * 12.0
    } else {
        (bytes as f64 / s.total_bytes as f64 * 88.0).clamp(0.0, 87.9)
    };

    let eta_secs = if pct > 3.0 && pct < 100.0 {
        ((elapsed as f64 / pct) * (100.0 - pct) / 1000.0) as u64
    } else {
        0
    };

    Progress {
        running,
        done,
        cancelled,
        pct,
        files,
        bytes,
        current: ctx.current.lock().map(|c| c.clone()).unwrap_or_default(),
        drive: s.drive.clone(),
        drive_index: s.drive_index,
        drive_count: s.drive_count,
        eta_secs,
        elapsed_ms: elapsed,
    }
}

/// Most cells one view will ever show. Past this, tiles stop being labelable.
const MAP_MAX_CELLS: usize = 14;
/// A folder smaller than this share of its parent is rolled into the bucket
/// rather than drawn as an unreadable sliver.
const MAP_MIN_SHARE: f64 = 0.014;

#[tauri::command]
fn drive_map(state: State<AppState>, path: String, rest: Option<bool>) -> Result<MapView, String> {
    let show_rest = rest.unwrap_or(false);
    let letter = path.chars().take(2).collect::<String>().to_uppercase();
    let scans = state.scans.read().unwrap();
    let Some(ds) = scans.get(&letter) else {
        return Ok(MapView {
            path,
            name: letter,
            size: 0,
            own: 0,
            files: 0,
            dirs: 0,
            modified: 0,
            breadcrumb: Vec::new(),
            cells: Vec::new(),
            scanned: false,
            omitted: 0,
            omitted_n: 0,
        });
    };

    let node: &Node = ds.root.find(&path).ok_or_else(|| format!("{path} is not in the scan"))?;

    let child_sum: u64 = node.children.iter().map(|c| c.size).sum();
    // Whatever the walker aggregated but did not keep as navigable nodes.
    let untracked = node.size.saturating_sub(child_sum + node.own);

    let to_item = |c: &Node| treemap::Item {
        name: c.name.clone(),
        path: c.path.clone(),
        size: c.size,
        items: c.files,
        is_dir: true,
        drillable: !c.children.is_empty(),
        bucket: false,
    };

    // Split the children into the ones worth drawing and the long tail. The
    // split is the same either way — the main view draws the head, the roll-up
    // view draws the tail.
    let mut head: Vec<&Node> = Vec::new();
    let mut tail: Vec<&Node> = Vec::new();
    let floor = node.size as f64 * MAP_MIN_SHARE;
    for c in node.children.iter().filter(|c| c.size > 0) {
        if head.len() < MAP_MAX_CELLS && (c.size as f64) >= floor {
            head.push(c);
        } else {
            tail.push(c);
        }
    }

    let mut items: Vec<treemap::Item> = Vec::new();
    // Anything too small to draw at a readable size is reported as a footnote
    // instead of being rendered as a hairline nobody can click.
    let mut omitted: u64 = 0;
    let mut omitted_n: usize = 0;

    if show_rest {
        // Second level: the tail gets the same treatment against its own total,
        // so the small folders become readable in their own right.
        let tail_total: u64 = tail.iter().map(|c| c.size).sum::<u64>() + untracked;
        let floor2 = tail_total as f64 * MAP_MIN_SHARE;
        let mut spill: u64 = untracked;
        let mut spill_n = 0usize;
        for (i, c) in tail.iter().enumerate() {
            if i < MAP_MAX_CELLS + 8 && (c.size as f64) >= floor2 {
                items.push(to_item(c));
            } else {
                spill += c.size;
                spill_n += 1;
            }
        }
        if spill > 0 {
            if spill as f64 >= floor2 {
                items.push(treemap::Item {
                    name: match spill_n {
                        0 => "Everything else".into(),
                        1 => "1 tiny folder".into(),
                        n => format!("{n} tiny folders"),
                    },
                    path: node.path.clone(),
                    size: spill,
                    items: 0,
                    is_dir: true,
                    drillable: false,
                    bucket: false,
                });
            } else {
                omitted += spill;
                omitted_n += spill_n;
            }
        }
    } else {
        items.extend(head.iter().map(|c| to_item(c)));

        let n = tail.len();
        let mut spill: u64 = tail.iter().map(|c| c.size).sum::<u64>() + untracked;

        // Loose files only earn their own tile if they are big enough to read;
        // otherwise they join the roll-up rather than becoming a hairline.
        if node.own > 0 {
            if (node.own as f64) >= floor {
                items.push(treemap::Item {
                    name: "Files here".into(),
                    path: node.path.clone(),
                    size: node.own,
                    items: 0,
                    is_dir: false,
                    drillable: false,
                    bucket: false,
                });
            } else {
                spill += node.own;
            }
        }

        if spill > 0 {
            if spill as f64 >= floor {
                items.push(treemap::Item {
                    name: match n {
                        0 => "Other files here".into(),
                        1 => "1 smaller folder".into(),
                        _ => format!("{n} smaller folders"),
                    },
                    path: node.path.clone(),
                    size: spill,
                    items: 0,
                    is_dir: true,
                    drillable: n > 0,
                    bucket: n > 0,
                });
            } else {
                omitted += spill;
                omitted_n += n;
            }
        }
    }
    items.sort_by(|a, b| b.size.cmp(&a.size));

    // Breadcrumb from the drive root down to this folder.
    let mut breadcrumb = Vec::new();
    let mut acc = String::new();
    for (i, part) in path.trim_end_matches('\\').split('\\').enumerate() {
        if i == 0 {
            acc = format!("{part}\\");
            breadcrumb.push(Crumb { name: format!("{part}\\"), path: acc.clone() });
        } else if !part.is_empty() {
            acc = format!("{}\\{}", acc.trim_end_matches('\\'), part);
            breadcrumb.push(Crumb { name: part.to_string(), path: acc.clone() });
        }
    }

    Ok(MapView {
        path: node.path.clone(),
        name: node.name.clone(),
        size: node.size,
        own: node.own,
        files: node.files,
        dirs: node.dirs,
        modified: node.modified,
        breadcrumb,
        cells: treemap::layout(&items, 100.0, 100.0),
        scanned: true,
        omitted,
        omitted_n,
    })
}

#[tauri::command]
fn large_files(state: State<AppState>, min_bytes: u64, older_days: u64) -> Vec<FileDto> {
    let scans = state.scans.read().unwrap();
    let mut out: Vec<FileDto> = scans
        .values()
        .flat_map(|s| s.large.iter())
        .filter(|f| f.size >= min_bytes)
        .filter(|f| older_days == 0 || util::age_days(f.accessed.max(f.modified)) >= older_days)
        .map(|f| FileDto {
            kind: kind_for(&f.name).into(),
            dir: PathBuf::from(&f.path)
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
            path: f.path.clone(),
            name: f.name.clone(),
            size: f.size,
            modified: f.modified,
            accessed: f.accessed,
        })
        .collect();
    out.sort_by(|a, b| b.size.cmp(&a.size));
    out.truncate(300);
    out
}

/// Starts the cleanup on a worker thread. Progress arrives as
/// `sweep:clean-progress`, the result as `sweep:clean-done`.
#[tauri::command]
fn clean(app: AppHandle, state: State<AppState>, ids: Vec<String>) -> Result<(), String> {
    if state.busy.swap(true, Ordering::SeqCst) {
        return Err("a scan or cleanup is already running".into());
    }
    let cancel = Arc::new(AtomicBool::new(false));
    *state.cancel.lock().unwrap() = cancel.clone();

    let cats = state.cats.read().unwrap().clone();
    let s = state.settings.read().unwrap().clone();
    let excluded = s.excluded_paths();

    std::thread::spawn(move || {
        let emit = app.clone();
        let report = clean::run(
            &cats,
            &ids,
            &excluded,
            s.use_recycle_bin,
            cancel.clone(),
            move |p: CleanProgress| {
                let _ = emit.emit("sweep:clean-progress", p);
            },
        );

        // Re-run the category scanners so the numbers reflect what is left.
        let fresh = categories::scan_all(Arc::new(AtomicBool::new(false)), |_, _, _| {});
        let st = app.state::<AppState>();
        *st.cats.write().unwrap() = fresh;
        st.busy.store(false, Ordering::SeqCst);
        let _ = app.emit("sweep:clean-done", report);
    });

    Ok(())
}

#[tauri::command]
fn recycle_files(state: State<AppState>, paths: Vec<String>) -> Result<CleanReport, String> {
    // Only paths Sweep itself indexed during a scan are accepted.
    let scans = state.scans.read().unwrap();
    let known: Vec<PathBuf> = paths
        .iter()
        .filter(|p| {
            scans
                .values()
                .any(|s| s.large.iter().any(|f| f.path.eq_ignore_ascii_case(p)))
        })
        .map(PathBuf::from)
        .collect();

    if known.len() != paths.len() {
        return Err("some of those paths are not in the current scan index".into());
    }
    let excluded = state.settings.read().unwrap().excluded_paths();
    Ok(clean::recycle_paths(&known, &excluded))
}

#[tauri::command]
fn activity_recent(state: State<AppState>, limit: usize) -> Vec<ActivityEvent> {
    activity::snapshot(&state.activity, limit.clamp(1, 400))
}

#[tauri::command]
fn watch_roots(state: State<AppState>) -> Vec<String> {
    state
        .watch
        .lock()
        .unwrap()
        .as_ref()
        .map(|s| s.roots.clone())
        .unwrap_or_default()
}

#[tauri::command]
fn open_in_explorer(path: String) -> Result<(), String> {
    let p = PathBuf::from(&path);
    if !p.exists() {
        return Err(format!("{path} no longer exists"));
    }
    let arg = if p.is_dir() {
        format!("\"{}\"", p.display())
    } else {
        format!("/select,\"{}\"", p.display())
    };
    std::process::Command::new("explorer.exe")
        .raw_arg(arg)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_NAME: &str = "Sweep";

#[tauri::command]
fn get_autostart() -> bool {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(RUN_KEY)
        .and_then(|k| k.get_value::<String, _>(RUN_NAME))
        .is_ok()
}

/// Registers under the current user only — no elevation, no service, and the
/// entry launches Sweep minimised so booting stays quiet.
#[tauri::command]
fn set_autostart(on: bool) -> Result<bool, String> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey(RUN_KEY)
        .map_err(|e| e.to_string())?;
    if on {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        key.set_value(RUN_NAME, &format!("\"{}\" --startup", exe.display()))
            .map_err(|e| e.to_string())?;
    } else {
        let _ = key.delete_value(RUN_NAME);
    }
    Ok(on)
}

#[tauri::command]
fn pick_folder() -> Option<String> {
    rfd::FileDialog::new()
        .set_title("Choose a folder Sweep should never touch")
        .pick_folder()
        .map(|p| p.to_string_lossy().into_owned())
}

#[tauri::command]
fn win_minimize(window: tauri::Window) {
    let _ = window.minimize();
}

#[tauri::command]
fn win_toggle_max(window: tauri::Window) {
    let _ = window.is_maximized().map(|m| {
        if m {
            let _ = window.unmaximize();
        } else {
            let _ = window.maximize();
        }
    });
}

#[tauri::command]
fn win_close(window: tauri::Window) {
    let _ = window.close();
}

// ------------------------------------------------------------------ wiring

fn sync_watcher(app: &AppHandle, state: &State<AppState>) {
    let s = state.settings.read().unwrap().clone();
    let mut slot = state.watch.lock().unwrap();
    if !s.watch_enabled {
        *slot = None;
        return;
    }
    let excluded = s.excluded_paths();
    let mut roots = activity::default_roots(&[]);
    roots.retain(|r| {
        let lr = r.to_string_lossy().to_lowercase();
        !excluded
            .iter()
            .any(|e| lr.starts_with(&e.to_string_lossy().to_lowercase()))
    });
    match activity::start(roots, state.activity.clone()) {
        Ok(session) => *slot = Some(session),
        Err(e) => {
            let _ = app.emit("sweep:watch-error", e);
            *slot = None;
        }
    }
}

fn main() {
    tauri::Builder::default()
        .manage(AppState::new())
        .invoke_handler(tauri::generate_handler![
            sys_info,
            list_drives,
            get_settings,
            save_settings,
            overview,
            categories,
            start_scan,
            cancel_scan,
            drive_map,
            large_files,
            clean,
            recycle_files,
            activity_recent,
            watch_roots,
            open_in_explorer,
            pick_folder,
            get_autostart,
            set_autostart,
            win_minimize,
            win_toggle_max,
            win_close,
        ])
        .setup(|app| {
            let handle = app.handle().clone();
            let state = handle.state::<AppState>();
            sync_watcher(&handle, &state);

            // Launched by the Run key: come up minimised so a boot costs nothing
            // more than an idle window.
            if std::env::args().any(|a| a == "--startup") {
                if let Some(w) = handle.get_webview_window("main") {
                    let _ = w.minimize();
                }
            }

            // Push file system events to the UI, but only when something has
            // actually changed — an idle machine wakes this thread and nothing
            // else.
            let pump = handle.clone();
            std::thread::spawn(move || {
                let mut seen = 0u64;
                loop {
                    std::thread::sleep(Duration::from_millis(1500));
                    let st = pump.state::<AppState>();
                    let mode = st.settings.read().unwrap().activity_mode.clone();
                    if mode == "manual" {
                        continue;
                    }
                    let rev = activity::revision(&st.activity);
                    if rev == seen {
                        continue;
                    }
                    seen = rev;
                    let recent = activity::snapshot(&st.activity, 60);
                    if !recent.is_empty() {
                        let _ = pump.emit("sweep:activity", recent);
                    }
                }
            });
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("failed to start Sweep");
}
