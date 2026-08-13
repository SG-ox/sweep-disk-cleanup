//! Parallel directory walk producing a size tree plus a large-file index.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use rayon::prelude::*;
use serde::Serialize;

use crate::util::{accessed_ms, is_reparse, modified_ms, now_ms};

/// Children are kept as navigable nodes down to this depth; below it only the
/// aggregate size travels back up. Deep node_modules trees stay cheap.
const TREE_DEPTH: u32 = 9;
/// Per level, keep the biggest N folders as drillable nodes. The rest still
/// count towards the parent's size and surface as "Other".
const KEEP_CHILDREN: usize = 64;
/// Files at or above this size land in the "Large & old" index.
const MIN_LARGE: u64 = 48 * 1024 * 1024;

#[derive(Clone, Debug, Serialize)]
pub struct FileRec {
    pub path: String,
    pub name: String,
    pub size: u64,
    pub modified: u64,
    pub accessed: u64,
}

#[derive(Clone, Debug)]
pub struct Node {
    pub name: String,
    pub path: String,
    /// Total bytes in this folder and everything under it.
    pub size: u64,
    /// Bytes of files sitting directly in this folder.
    pub own: u64,
    pub files: u64,
    pub dirs: u64,
    pub modified: u64,
    pub children: Vec<Node>,
}

impl Node {
    fn empty(p: &Path) -> Node {
        Node {
            name: file_label(p),
            path: p.to_string_lossy().into_owned(),
            size: 0,
            own: 0,
            files: 0,
            dirs: 0,
            modified: 0,
            children: Vec::new(),
        }
    }

    /// Depth-first lookup by absolute path (case-insensitive, Windows style).
    pub fn find(&self, target: &str) -> Option<&Node> {
        let t = target.trim_end_matches('\\').to_lowercase();
        let s = self.path.trim_end_matches('\\').to_lowercase();
        if s == t {
            return Some(self);
        }
        if !t.starts_with(&format!("{s}\\")) {
            return None;
        }
        self.children.iter().find_map(|c| c.find(target))
    }
}

fn file_label(p: &Path) -> String {
    p.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.to_string_lossy().into_owned())
}

#[derive(Clone, Serialize, Debug, Default)]
pub struct Progress {
    pub running: bool,
    pub done: bool,
    pub cancelled: bool,
    pub pct: f64,
    pub files: u64,
    pub bytes: u64,
    pub current: String,
    pub drive: String,
    pub drive_index: usize,
    pub drive_count: usize,
    pub eta_secs: u64,
    pub elapsed_ms: u64,
}

pub struct Ctx {
    pub cancel: Arc<AtomicBool>,
    pub files: Arc<AtomicU64>,
    pub bytes: Arc<AtomicU64>,
    pub current: Arc<Mutex<String>>,
    ticks: AtomicU64,
}

impl Ctx {
    pub fn new(cancel: Arc<AtomicBool>) -> Ctx {
        Ctx {
            cancel,
            files: Arc::new(AtomicU64::new(0)),
            bytes: Arc::new(AtomicU64::new(0)),
            current: Arc::new(Mutex::new(String::new())),
            ticks: AtomicU64::new(0),
        }
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn tick(&self, files: u64, bytes: u64, dir: &Path) {
        if files > 0 {
            self.files.fetch_add(files, Ordering::Relaxed);
        }
        if bytes > 0 {
            self.bytes.fetch_add(bytes, Ordering::Relaxed);
        }
        // Only publish the "currently reading" path every so often; taking the
        // lock for every directory would serialise the whole walk.
        if self.ticks.fetch_add(1, Ordering::Relaxed) % 64 == 0 {
            if let Ok(mut c) = self.current.lock() {
                *c = dir.to_string_lossy().into_owned();
            }
        }
    }
}

fn skip_dir(p: &Path) -> bool {
    let name = p
        .file_name()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    matches!(
        name.as_str(),
        "system volume information" | "$recycle.bin" | "config.msi" | "$windows.~ws" | "$windows.~bt"
    )
}

fn walk(dir: &Path, depth: u32, ctx: &Ctx) -> (Node, Vec<FileRec>) {
    if ctx.cancelled() {
        return (Node::empty(dir), Vec::new());
    }

    let mut own = 0u64;
    let mut files = 0u64;
    let mut newest = 0u64;
    let mut subdirs: Vec<PathBuf> = Vec::new();
    let mut large: Vec<FileRec> = Vec::new();

    match std::fs::read_dir(dir) {
        Ok(rd) => {
            for entry in rd.flatten() {
                let Ok(md) = entry.metadata() else { continue };
                if is_reparse(&md) {
                    continue;
                }
                if md.is_dir() {
                    let p = entry.path();
                    if !skip_dir(&p) {
                        subdirs.push(p);
                    }
                } else if md.is_file() {
                    let len = md.len();
                    own += len;
                    files += 1;
                    let m = modified_ms(&md);
                    if m > newest {
                        newest = m;
                    }
                    if len >= MIN_LARGE {
                        large.push(FileRec {
                            path: entry.path().to_string_lossy().into_owned(),
                            name: entry.file_name().to_string_lossy().into_owned(),
                            size: len,
                            modified: m,
                            accessed: accessed_ms(&md),
                        });
                    }
                }
            }
        }
        // Access denied / locked directories simply contribute nothing.
        Err(_) => return (Node::empty(dir), Vec::new()),
    }

    ctx.tick(files, own, dir);

    let results: Vec<(Node, Vec<FileRec>)> = subdirs
        .par_iter()
        .map(|p| walk(p, depth + 1, ctx))
        .collect();

    let mut size = own;
    let mut dirs = 0u64;
    let mut children: Vec<Node> = Vec::new();

    for (node, mut l) in results {
        size += node.size;
        files += node.files;
        dirs += 1 + node.dirs;
        if node.modified > newest {
            newest = node.modified;
        }
        large.append(&mut l);
        if depth < TREE_DEPTH {
            children.push(node);
        }
    }

    children.sort_unstable_by(|a, b| b.size.cmp(&a.size));
    children.truncate(KEEP_CHILDREN);

    if large.len() > 24_000 {
        large.sort_unstable_by(|a, b| b.size.cmp(&a.size));
        large.truncate(9_000);
    }

    (
        Node {
            name: file_label(dir),
            path: dir.to_string_lossy().into_owned(),
            size,
            own,
            files,
            dirs,
            modified: newest,
            children,
        },
        large,
    )
}

#[derive(Clone, Debug)]
pub struct DriveScan {
    pub letter: String,
    pub root: Node,
    pub large: Vec<FileRec>,
    pub scanned_at: u64,
    pub duration_ms: u64,
    pub complete: bool,
}

/// Walk one volume. `on_tick` is polled by the caller's progress thread.
pub fn scan_drive(letter: &str, ctx: &Ctx) -> DriveScan {
    let started = now_ms();
    let root_path = PathBuf::from(format!("{}\\", letter.trim_end_matches('\\')));
    let (mut root, mut large) = walk(&root_path, 0, ctx);
    root.name = format!("{} drive", letter.trim_end_matches('\\'));

    large.sort_unstable_by(|a, b| b.size.cmp(&a.size));
    large.truncate(4_000);

    DriveScan {
        letter: letter.trim_end_matches('\\').to_string(),
        root,
        large,
        scanned_at: now_ms(),
        duration_ms: now_ms().saturating_sub(started),
        complete: !ctx.cancelled(),
    }
}
