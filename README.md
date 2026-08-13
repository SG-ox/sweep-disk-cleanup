# Sweep — disk cleanup for Windows

A working desktop app built from the Claude Design project
**"Sweep Disk Cleanup v2"** (`File Cleanup Tool UI`). The Rust process does all
the work — volume enumeration, a parallel folder walk, squarified treemap
layout, nine cleanup scanners, byte-for-byte duplicate detection, deletion and
a live file system watcher. The window is a static page that only renders what
Rust reports.

```
sweep/
├─ src-tauri/            Rust — the whole application
│  ├─ src/
│  │  ├─ main.rs         Tauri commands, app state, scan orchestration
│  │  ├─ drives.rs       Volume enumeration (Win32 file system API)
│  │  ├─ scan.rs         Parallel directory walk → size tree + large-file index
│  │  ├─ treemap.rs      Squarified treemap layout
│  │  ├─ categories.rs   The nine cleanup scanners
│  │  ├─ clean.rs        Deletion, with the protected-path guard
│  │  ├─ recyclebin.rs   Recycle Bin query / empty (shell API)
│  │  ├─ activity.rs     Live folder watcher
│  │  ├─ settings.rs     Preferences, persisted to %APPDATA%\Sweep
│  │  └─ util.rs         Time, Windows metadata, deletion guard rails
│  └─ tauri.conf.json
└─ dist/                 The view: index.html, app.css, app.js, vendored GSAP + Barlow
```

## Build and run

Needs the Rust MSVC toolchain, MSVC C++ build tools, and the WebView2 runtime
(shipped with Windows 10/11).

```bash
cd sweep/src-tauri && cargo run --release
```

The release binary lands at `src-tauri/target/release/sweep.exe` and is
self-contained apart from the system WebView2 runtime. There is no Node or
bundler step — `dist/` is plain HTML/CSS/JS and gets embedded into the binary
at compile time, so **any change under `dist/` needs a rebuild**.

To produce an installer instead, install the Tauri CLI
(`cargo install tauri-cli --version "^2"`) and run `cargo tauri build`.

## What it actually does

**Overview** — every mounted volume with real capacity, used and free bytes,
coloured on the same green→red heat ramp as the treemap.

**Scan** — a Rayon-parallel walk of the selected drives. Junctions and symlinks
are skipped so the walk cannot loop or double-count. Progress (percentage, files
read, bytes, current path, ETA) streams to the UI on a 130 ms beat and the scan
can be cancelled mid-flight. Roughly 1.3 million files in ~10 s on an NVMe drive.

**Drive map** — a squarified treemap of the size tree, drillable folder by
folder with a breadcrumb. Read-only by design: nothing can be deleted from here.

A raw treemap of a drive root degenerates into a handful of big blocks and a
comb of unreadable slivers, so the backend caps what it draws: at most 14 cells,
none smaller than 1.4% of the parent. Everything below that is rolled into one
"N smaller folders" tile. Clicking it re-runs the same layout against the tail
alone, so the small folders become full-size blocks in their own view — nothing
is hidden, it is just paged by size. Whatever is still too small to draw at the
second level is reported as a footnote ("4 folders too small to draw — 22.8 MB
between them") rather than rendered as a hairline.

**Cleanup** — nine scanners, each returning both a summary and the concrete file
list it would remove:

| Category | What it collects | Risk |
| --- | --- | --- |
| Temporary files | `%TEMP%` and `%SystemRoot%\Temp`, older than a day | safe |
| Leftover installers | `.exe/.msi/.msix/.appx/.msu` in Downloads, 90 days+ | safe |
| Recycle bin | queried and emptied through the shell API | check first |
| Windows Update leftovers | `SoftwareDistribution\Download`, DataStore logs, Delivery Optimization | safe |
| Logs & crash reports | `Windows\Logs`, `Panther`, `Minidump`, `CrashDumps`, WER queues | safe |
| Duplicate files | personal folders, ≥1 MiB, matched by size → head hash → full BLAKE3 | check first |
| Unused apps | registry uninstall entries untouched for a year | check first |
| Thumbnail & icon cache | `thumbcache_*.db`, `iconcache_*.db` | safe |
| Browser caches | Chrome, Edge, Brave, Vivaldi, Opera, Firefox — per profile | safe |

**Large & old** — every file over 48 MB from the scan index, filterable by size
and last-opened age, selectable and removable to the Recycle Bin.

**Activity** — a `notify` watcher over Downloads, Documents, Desktop, Pictures
and Videos. Repeat events for the same file inside two seconds are collapsed and
sub-16 KB modifications are dropped, so the list stays readable.

**Settings** — drives to scan, reminder schedule, start-with-Windows, safety
toggles, excluded folders (native folder picker), activity refresh mode and the
drive-full warning threshold. Persisted to `%APPDATA%\Sweep\settings.json`.

## Starting with Windows

The "Start Sweep when I sign in" toggle writes a single per-user registry value —
no service, no scheduled task, no elevation:

```
HKCU\Software\Microsoft\Windows\CurrentVersion\Run
  Sweep = "<path>\sweep.exe" --startup
```

`--startup` brings the window up minimised. Sweep never scans on its own; the
autostart entry only means it is already open when you want it. Untick the
setting (or delete that value) to undo it.

## Resource use

Measured on the release build, minimised, over a 12-second sample:

| | |
| --- | --- |
| Idle CPU | 0 ms — no measurable wake-ups |
| Rust process | 11 MB private, 27 MB working set |
| Whole app | ~370 MB working set across 7 processes |

The Rust side is genuinely small; the rest is WebView2, which is a Chromium
instance and is what a webview-based desktop app costs. The GPU process accounts
for most of it. What was done to keep it down:

- No full-window `backdrop-filter`. Blurring the entire surface every frame is
  the most expensive thing this UI could do; only the cards blur.
- The background aurora is built from soft gradient stops rather than a CSS
  `blur()` filter, so its drift does not re-rasterise the window each frame.
- **Every looping animation stops when the window loses focus** (`body.idle`),
  which is what takes idle CPU to zero.
- The activity pump carries a revision counter and stays silent when nothing has
  changed, instead of re-rendering the list on a timer.
- WebView2 launches with background networking, component update, sync, pings,
  translate and media-router disabled, and a 128 MB JS heap cap.
- Release profile: fat LTO, one codegen unit, `panic = "abort"`, stripped —
  4.6 MB binary.

If you want the GPU process gone at the cost of software compositing, add
`--disable-gpu` to `additionalBrowserArgs` in `tauri.conf.json`.

## Safety

Deletion is deliberately hard to misuse:

- **The UI cannot name a path.** It sends a category id; the paths come from the
  list that category's own scanner built. The one exception is "Large & old",
  and those paths are rejected unless they appear in the current scan index.
- **Every path is re-checked immediately before the file system call**
  (`util::deletion_allowed`). It refuses drive roots, anything under
  `%SystemRoot%` outside a small allowlist of temp/log/update folders, anything
  under `Program Files`, the known-folder roots themselves (Documents, Desktop,
  Downloads, AppData, …), any path containing `..`, and anything inside a folder
  you excluded in Settings.
- **Your own files always go to the Recycle Bin** — installers and duplicates
  are never deleted outright. Caches follow the "Send cache files to the Recycle
  Bin too" setting, which is on by default.
- **Unused apps are never removed by Sweep.** Ticking that row opens the Windows
  uninstaller instead.
- Files held open by a running program fail to delete and are reported as
  "in use, left alone" rather than forced.
- Scanning is read-only. Nothing is written during a scan.

Some categories (Windows Update leftovers, parts of the logs) need Sweep to run
as administrator to remove everything; without elevation those files are simply
skipped and counted.

## Differences from the design

- The design's "Old backups & restore points" row is **Browser caches** here.
  Deleting shadow copies is genuinely dangerous, needs elevation, and removes
  your ability to roll Windows back — not a good default in a cleanup list.
- The background video is replaced with a drifting CSS aurora so the app stays
  self-contained and offline.
- The window is transparent and undecorated, so only the rounded shell is
  painted — there is no square backdrop behind it. On Windows this goes through
  DWM blur-behind with an empty region, which works on Windows 10 as well as 11.
  Screen-capture tools that use `PrintWindow` will still show black in the
  transparent margin; that is the capture, not the app.
- `Sekuya` is not a real font; the design already falls back to Barlow
  Condensed, which is what is vendored here alongside Barlow.
- Sample content (drive letters, sizes, file names, the 87.9 GB figure) is
  replaced by whatever is actually on the machine.
