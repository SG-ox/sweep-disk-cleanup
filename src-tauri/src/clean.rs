//! Deletion. Every path passes `util::deletion_allowed` immediately before the
//! file system call, no matter which scanner produced it.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::Serialize;

use crate::categories::{CategoryScan, M_DELETE, M_EMPTY_BIN, M_EXTERNAL, M_RECYCLE};
use crate::util::{deletion_allowed, prune_empty_dirs, system_root};

#[derive(Serialize, Clone, Debug, Default)]
pub struct CleanReport {
    pub freed: u64,
    pub deleted: u64,
    pub recycled: u64,
    pub skipped: u64,
    pub failed: u64,
    pub errors: Vec<String>,
    pub opened_external: bool,
    pub cancelled: bool,
}

impl CleanReport {
    fn note(&mut self, msg: String) {
        if self.errors.len() < 40 {
            self.errors.push(msg);
        }
    }
}

#[derive(Serialize, Clone, Debug)]
pub struct CleanProgress {
    pub done: u64,
    pub total: u64,
    pub freed: u64,
    pub label: String,
}

fn size_of(p: &Path) -> u64 {
    std::fs::symlink_metadata(p).map(|m| m.len()).unwrap_or(0)
}

/// Send a batch to the Recycle Bin, falling back to one-by-one when the shell
/// rejects the whole operation because of a single bad entry.
fn recycle_batch(batch: &[PathBuf], report: &mut CleanReport) {
    if batch.is_empty() {
        return;
    }
    let sizes: Vec<u64> = batch.iter().map(|p| size_of(p)).collect();
    match trash::delete_all(batch) {
        Ok(_) => {
            for (p, s) in batch.iter().zip(sizes.iter()) {
                if p.exists() {
                    report.failed += 1;
                } else {
                    report.recycled += 1;
                    report.freed += s;
                }
            }
        }
        Err(_) => {
            for (p, s) in batch.iter().zip(sizes.iter()) {
                match trash::delete(p) {
                    Ok(_) => {
                        report.recycled += 1;
                        report.freed += s;
                    }
                    Err(e) => {
                        report.failed += 1;
                        report.note(format!("{}: {e}", p.display()));
                    }
                }
            }
        }
    }
}

fn remove_permanently(p: &Path, report: &mut CleanReport) {
    let s = size_of(p);
    match std::fs::remove_file(p) {
        Ok(_) => {
            report.deleted += 1;
            report.freed += s;
        }
        Err(e) => {
            // In-use files are the normal case here, not an error worth shouting about.
            report.failed += 1;
            if e.kind() != std::io::ErrorKind::PermissionDenied {
                report.note(format!("{}: {e}", p.display()));
            }
        }
    }
}

/// Run the selected categories.
pub fn run(
    cats: &[CategoryScan],
    ids: &[String],
    excluded: &[PathBuf],
    use_recycle_bin: bool,
    cancel: Arc<AtomicBool>,
    mut on_progress: impl FnMut(CleanProgress),
) -> CleanReport {
    let selected: Vec<&CategoryScan> = cats
        .iter()
        .filter(|c| ids.iter().any(|i| i == &c.dto.id))
        .collect();

    let total: u64 = selected.iter().map(|c| c.targets.len() as u64).sum::<u64>()
        + selected
            .iter()
            .filter(|c| c.dto.method == M_EMPTY_BIN)
            .count() as u64;

    let mut report = CleanReport::default();
    let mut done = 0u64;
    let mut touched_roots: Vec<PathBuf> = Vec::new();

    for cat in selected {
        if cancel.load(Ordering::Relaxed) {
            report.cancelled = true;
            break;
        }
        on_progress(CleanProgress {
            done,
            total,
            freed: report.freed,
            label: cat.dto.name.clone(),
        });

        match cat.dto.method.as_str() {
            M_EMPTY_BIN => match crate::recyclebin::empty() {
                Ok(freed) => {
                    report.freed += freed;
                    report.deleted += 1;
                }
                Err(e) => {
                    report.failed += 1;
                    report.note(e);
                }
            },

            M_EXTERNAL => {
                let _ = std::process::Command::new("cmd")
                    .args(["/C", "start", "", "ms-settings:appsfeatures"])
                    .spawn();
                report.opened_external = true;
            }

            method => {
                let recycle = method == M_RECYCLE || (method == M_DELETE && use_recycle_bin);
                let mut batch: Vec<PathBuf> = Vec::with_capacity(400);

                for p in &cat.targets {
                    if cancel.load(Ordering::Relaxed) {
                        report.cancelled = true;
                        break;
                    }
                    done += 1;
                    if done % 200 == 0 {
                        on_progress(CleanProgress {
                            done,
                            total,
                            freed: report.freed,
                            label: cat.dto.name.clone(),
                        });
                    }

                    if let Err(msg) = deletion_allowed(p, excluded) {
                        report.skipped += 1;
                        report.note(msg);
                        continue;
                    }
                    if !p.exists() {
                        report.skipped += 1;
                        continue;
                    }
                    if let Some(parent) = p.parent() {
                        if !touched_roots.iter().any(|r| r == parent) && touched_roots.len() < 2000 {
                            touched_roots.push(parent.to_path_buf());
                        }
                    }

                    if recycle {
                        batch.push(p.clone());
                        if batch.len() >= 400 {
                            recycle_batch(&batch, &mut report);
                            batch.clear();
                        }
                    } else {
                        remove_permanently(p, &mut report);
                    }
                }
                recycle_batch(&batch, &mut report);
            }
        }
    }

    // Tidy up the directory shells the deleted files left behind, but only
    // inside the temp/cache trees Sweep is allowed to clean.
    let win_temp = system_root().join("Temp");
    if let Some(t) = std::env::var_os("TEMP").map(PathBuf::from) {
        prune_empty_dirs(&t, 0);
    }
    prune_empty_dirs(&win_temp, 0);

    on_progress(CleanProgress {
        done: total,
        total,
        freed: report.freed,
        label: "done".into(),
    });
    report
}

/// Recycle an explicit list of paths — used by the "Large & old" screen.
/// The caller must have already checked the paths came from a scan index.
pub fn recycle_paths(paths: &[PathBuf], excluded: &[PathBuf]) -> CleanReport {
    let mut report = CleanReport::default();
    let mut ok: Vec<PathBuf> = Vec::new();
    for p in paths {
        match deletion_allowed(p, excluded) {
            Ok(_) if p.exists() => ok.push(p.clone()),
            Ok(_) => report.skipped += 1,
            Err(msg) => {
                report.skipped += 1;
                report.note(msg);
            }
        }
    }
    for chunk in ok.chunks(400) {
        recycle_batch(chunk, &mut report);
    }
    report
}
