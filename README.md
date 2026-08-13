# Sweep

My disk kept filling up and every "cleaner" app I could find was either abandonware,
bundled a browser toolbar, or wanted a subscription to tell me my `%TEMP%` folder is
big. So I built my own. It's a native Windows app, it's fast because it's Rust, and it
doesn't do anything to your files that you didn't explicitly ask for.

Started from a UI I put together in [Claude Design](https://claude.ai/design) (a
glassy, dark, kind of dramatic "hacker workstation" look — see for yourself below) and
turned it into an actual working app: real disk scanning, a real treemap, real
duplicate detection, the whole thing.

## What it looks like

<table>
<tr>
<td width="50%"><img src="screenshots/overview.png" alt="Overview screen"></td>
<td width="50%"><img src="screenshots/drive-map.png" alt="Drive map treemap"></td>
</tr>
<tr>
<td align="center"><sub>Overview — every drive, and what's safe to clear</sub></td>
<td align="center"><sub>Drive map — a treemap of where your space actually went</sub></td>
</tr>
<tr>
<td width="50%"><img src="screenshots/cleanup.png" alt="Cleanup list"></td>
<td width="50%"><img src="screenshots/large-and-old.png" alt="Large and old files"></td>
</tr>
<tr>
<td align="center"><sub>Cleanup list — tick what you want gone, nothing happens until you confirm</sub></td>
<td align="center"><sub>Large & old — every big file, sorted, filterable by last-opened</sub></td>
</tr>
<tr>
<td width="50%"><img src="screenshots/activity.png" alt="Live activity feed"></td>
<td width="50%"><img src="screenshots/settings.png" alt="Settings screen"></td>
</tr>
<tr>
<td align="center"><sub>Activity — watches your folders live, no polling</sub></td>
<td align="center"><sub>Settings — what gets scanned, what never gets touched</sub></td>
</tr>
</table>

## Why Rust + Tauri instead of Electron 


Because I wanted scanning a few hundred thousand files to actually be fast, and I
didn't want to ship a bundled Chromium *and* a bundled Node runtime just to check disk
usage. Tauri gives you one native binary — the OS's own WebView2 renders the UI, Rust
does literally everything else. The result is a ~5 MB executable that walks roughly
1.3 million files in about 10 seconds on my NVMe drive, using `rayon` to fan the walk
out across every core.

## What's actually in it

- **Overview** — every mounted drive, real free/used bytes, colour-coded by how full
  it is.
- **Scan** — a parallel folder walk that builds a full size tree plus an index of
  every large file, streaming live progress (%, files read, ETA) while it runs. You
  can cancel it any time; nothing is written to disk during a scan, ever.
- **Drive map** — a squarified treemap you can click through folder by folder.
  Read-only — this screen can't delete anything, it's just for looking. I capped it at
  14 cells per view with a "N smaller folders" tile for the long tail, because a raw
  treemap of a real drive root is just noise otherwise. Click the tile and it opens
  into its own full view instead of hiding the small stuff.
- **Cleanup** — nine categories, each backed by a real scanner: temp files, leftover
  installers, the Recycle Bin, Windows Update leftovers, logs & crash dumps,
  byte-for-byte duplicate detection (BLAKE3, not just "same size"), unused apps,
  thumbnail caches, and browser caches across every major browser. Tick what you want,
  review a confirmation screen that lists exactly what's about to happen, and only
  then does anything get touched.
- **Large & old** — every file over 48 MB, filterable by size and by how long since
  you opened it, one click from "send to Recycle Bin."
- **Activity** — a live folder watcher (`notify`, no polling loop) so you can see
  what's actually changing on disk in real time.
- **Settings** — which drives get scanned, a scan reminder schedule, start-with-Windows,
  folders that are permanently off-limits, and how chatty the activity feed is.

## Not letting itself get deleted

This part I actually cared about getting right, because a cleanup tool that deletes
the wrong thing is a disaster, not a bug.

- The UI never sends a file path to delete. It sends a category *id* — the actual list
  of paths comes from that category's own scanner, server-side. The one place a path
  crosses the boundary is "Large & old," and even then it's rejected unless it's a
  path Sweep itself indexed during a scan.
- Every single path is checked again, right before the delete call, against a
  protected-path guard. Drive roots, `Program Files`, anything outside a small
  allowlist inside `%SystemRoot%`, your Documents/Desktop/Downloads/AppData roots, any
  path with `..` in it, anything you've explicitly excluded in Settings — all
  hard-refused, no matter what asked for it.
- Your own files always go to the Recycle Bin. Never a hard delete. Caches follow a
  setting (on by default) to do the same.
- "Unused apps" doesn't touch anything — ticking it just opens the Windows uninstaller.
  Sweep doesn't uninstall software.
- A file that's open in another program just fails to delete and gets reported as
  "in use, left alone." No force-closing handles, no drama.

## Running it

You need the Rust MSVC toolchain, the MSVC C++ build tools, and WebView2 (already on
your machine if you're running Windows 10/11).

```bash
cd src-tauri
cargo run --release
```

There's no Node step, no bundler — `dist/` is plain HTML/CSS/JS that gets baked into
the binary at compile time, so editing anything in there needs a rebuild. If you want
an actual installer:

```bash
cargo install tauri-cli --version "^2"
cargo tauri build
```

```
sweep/
├─ src-tauri/          all the Rust — this is the whole app
│  └─ src/
│     ├─ main.rs        Tauri commands, app state, orchestration
│     ├─ drives.rs       volume enumeration
│     ├─ scan.rs         the parallel folder walk
│     ├─ treemap.rs      squarified treemap layout
│     ├─ categories.rs   the nine cleanup scanners
│     ├─ clean.rs        deletion + the protected-path guard
│     ├─ recyclebin.rs   Recycle Bin query/empty
│     ├─ activity.rs     live folder watcher
│     ├─ settings.rs     preferences, persisted to %APPDATA%
│     └─ util.rs         time, metadata, the deletion guard rails
└─ dist/                the whole UI — HTML/CSS/JS, no framework
```

## Starting with Windows

Toggle it in Settings. It writes one per-user registry value, nothing more —

```
HKCU\Software\Microsoft\Windows\CurrentVersion\Run
  Sweep = "<path>\sweep.exe" --startup
```

`--startup` just opens the window minimised. Sweep never scans on its own; autostart
only means it's already sitting there when you want it. Untick it and the value's
gone.

## How light it actually is

I was pretty obsessive about this, because "resource-hungry cleanup tool" is a genuine
comedy genre. Minimised, sampled over 12 seconds:

| | |
| --- | --- |
| Idle CPU | 0 ms — zero measurable wake-ups |
| The Rust process itself | 11 MB private, 27 MB working set |
| Whole app (incl. WebView2) | ~370 MB working set across 7 processes |

The Rust half is basically free. The rest is WebView2 doing its Chromium thing, which
is the actual cost of any webview-based desktop app — most of that number is the GPU
process. Things that keep it down:

- No full-window `backdrop-filter` — blurring the entire surface every frame would be
  the single most expensive thing this UI could do, so only individual cards blur.
- The background isn't a blurred video, it's layered gradients, so the drift
  animation doesn't re-rasterise the whole window every frame.
- **Every animation stops the instant the window loses focus.** That's what gets idle
  CPU to zero — a backgrounded app should cost nothing.
- The activity feed only re-renders when something has actually changed (a revision
  counter, not a timer).
- WebView2 launches with background networking, telemetry, sync, and auto-update
  switched off, plus a capped JS heap.
- Release build: fat LTO, one codegen unit, stripped, `panic = "abort"` → 4.6 MB
  binary.

## Where I deviated from the design

- The original design had a "restore points" cleanup category. I swapped it for
  browser caches instead — deleting shadow copies needs elevation, is genuinely
  dangerous, and kills your ability to roll Windows back. Not something I want as a
  checkbox in a cleanup list.
- The background video in the design is a drifting CSS gradient here instead, so the
  app stays fully offline and self-contained — no video asset to fetch or bundle.
- It's a normal rectangular window now, not the floating rounded-corner card from the
  original mockup — wanted it to feel like an actual Windows app, not a hovering
  panel.
- `Sekuya` (used in the design) isn't a real installable font, so it falls back to
  Barlow Condensed, which is what's vendored here.
- Every number you see is real. Drive letters, sizes, file names — whatever's
  actually on the machine it's running on.
