//! Live file system watcher behind the Activity screen.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use notify::event::{CreateKind, ModifyKind, RemoveKind, RenameMode};
use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::Serialize;

use crate::util::{modified_ms, now_ms};

const CAP: usize = 400;

#[derive(Serialize, Clone, Debug)]
pub struct ActivityEvent {
    pub ts: u64,
    /// "Created" | "Modified" | "Deleted" | "Renamed"
    pub kind: String,
    pub name: String,
    pub dir: String,
    pub path: String,
    pub size: u64,
    pub is_dir: bool,
}

/// The event ring plus a revision counter, so the UI pump can stay silent
/// when nothing has happened instead of re-rendering on a timer.
pub struct Feed {
    queue: Mutex<VecDeque<ActivityEvent>>,
    rev: AtomicU64,
}

pub type Buffer = Arc<Feed>;

pub fn new_buffer() -> Buffer {
    Arc::new(Feed {
        queue: Mutex::new(VecDeque::with_capacity(CAP)),
        rev: AtomicU64::new(0),
    })
}

pub fn revision(buf: &Buffer) -> u64 {
    buf.rev.load(Ordering::Relaxed)
}

fn noisy(p: &Path) -> bool {
    let s = p.to_string_lossy().to_lowercase();
    s.contains("\\$recycle.bin\\")
        || s.contains("\\appdata\\local\\temp\\")
        || s.contains("\\appdata\\roaming\\sweep\\")
        || s.contains("\\system volume information\\")
        || s.ends_with(".tmp")
        || s.ends_with(".crdownload")
        || s.ends_with("~")
}

fn kind_label(k: &EventKind) -> Option<&'static str> {
    match k {
        EventKind::Create(CreateKind::Any | CreateKind::File | CreateKind::Folder | CreateKind::Other) => {
            Some("Created")
        }
        EventKind::Remove(RemoveKind::Any | RemoveKind::File | RemoveKind::Folder | RemoveKind::Other) => {
            Some("Deleted")
        }
        EventKind::Modify(ModifyKind::Name(RenameMode::To | RenameMode::From | RenameMode::Both | RenameMode::Any | RenameMode::Other)) => Some("Renamed"),
        EventKind::Modify(_) => Some("Modified"),
        _ => None,
    }
}

fn push(buf: &Buffer, ev: ActivityEvent) {
    let Ok(mut b) = buf.queue.lock() else { return };
    // Collapse repeats of the same file within a couple of seconds — a single
    // save can otherwise fire a dozen Modify events.
    if let Some(front) = b.front() {
        if front.path == ev.path && front.kind == ev.kind && ev.ts.saturating_sub(front.ts) < 2000 {
            b.pop_front();
        }
    }
    if b.len() >= CAP {
        b.pop_back();
    }
    b.push_front(ev);
    buf.rev.fetch_add(1, Ordering::Relaxed);
}

pub struct Session {
    _watcher: RecommendedWatcher,
    pub roots: Vec<String>,
}

/// Watch the user's own folders plus any extra roots. Watching a whole system
/// drive produces far more noise than signal, so it is deliberately not done.
pub fn default_roots(extra: &[String]) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = [
        dirs::download_dir(),
        dirs::document_dir(),
        dirs::desktop_dir(),
        dirs::picture_dir(),
        dirs::video_dir(),
    ]
    .into_iter()
    .flatten()
    .collect();
    for e in extra {
        v.push(PathBuf::from(e));
    }
    v.retain(|p| p.is_dir());
    v.sort();
    v.dedup();
    v
}

pub fn start(roots: Vec<PathBuf>, buf: Buffer) -> Result<Session, String> {
    let sink = buf.clone();
    let mut watcher = RecommendedWatcher::new(
        move |res: Result<Event, notify::Error>| {
            let Ok(ev) = res else { return };
            let Some(kind) = kind_label(&ev.kind) else { return };
            for p in ev.paths {
                if noisy(&p) {
                    continue;
                }
                let md = std::fs::symlink_metadata(&p).ok();
                let is_dir = md.as_ref().map(|m| m.is_dir()).unwrap_or(false);
                let size = md.as_ref().map(|m| m.len()).unwrap_or(0);
                // Ignore tiny churn so the list stays readable.
                if !is_dir && size < 16 * 1024 && kind == "Modified" {
                    continue;
                }
                push(
                    &sink,
                    ActivityEvent {
                        ts: md.as_ref().map(modified_ms).filter(|t| *t > 0).unwrap_or_else(now_ms),
                        kind: kind.into(),
                        name: p
                            .file_name()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                        dir: p
                            .parent()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                        path: p.to_string_lossy().into_owned(),
                        size,
                        is_dir,
                    },
                );
            }
        },
        Config::default(),
    )
    .map_err(|e| e.to_string())?;

    let mut watched = Vec::new();
    for r in &roots {
        if watcher.watch(r, RecursiveMode::Recursive).is_ok() {
            watched.push(r.to_string_lossy().into_owned());
        }
    }
    if watched.is_empty() {
        return Err("no watchable folders".into());
    }

    Ok(Session { _watcher: watcher, roots: watched })
}

pub fn snapshot(buf: &Buffer, limit: usize) -> Vec<ActivityEvent> {
    buf.queue
        .lock()
        .map(|b| b.iter().take(limit).cloned().collect())
        .unwrap_or_default()
}
