/* Sweep — view layer. Every number on screen comes from a Rust command;
   nothing here invents data. */

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const getWin = window.__TAURI__.window.getCurrentWindow;

/* ------------------------------------------------------------- helpers */

const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => Array.from(r.querySelectorAll(s));
const esc = (s) =>
  String(s ?? '').replace(/[&<>"']/g, (c) =>
    ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));

function fmt(n) {
  const u = ['B', 'KB', 'MB', 'GB', 'TB', 'PB'];
  let i = 0;
  let x = Number(n) || 0;
  while (x >= 1024 && i < u.length - 1) { x /= 1024; i++; }
  let v;
  if (i === 0) v = String(Math.round(x));
  else if (x >= 100) v = x.toFixed(0);
  else v = x.toFixed(1);
  return { v, u: u[i] };
}
const fmts = (n) => { const f = fmt(n); return `${f.v} ${f.u}`; };

function ago(ms) {
  if (!ms) return 'never';
  const d = Date.now() - Number(ms);
  if (d < 0) return 'just now';
  const m = d / 60000;
  if (m < 1) return 'just now';
  if (m < 60) return `${Math.round(m)} min ago`;
  const h = m / 60;
  if (h < 24) return `${Math.round(h)} hr ago`;
  const days = h / 24;
  if (days < 30) return `${Math.round(days)} day${Math.round(days) === 1 ? '' : 's'} ago`;
  const mo = days / 30.44;
  if (mo < 24) return `${Math.round(mo)} mo ago`;
  return `${Math.round(mo / 12)} yr ago`;
}
const clock = (ms) => {
  const d = new Date(Number(ms) || Date.now());
  return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
};
function stamp(ms) {
  if (!ms) return 'never';
  const d = new Date(Number(ms));
  const today = new Date();
  const same = d.toDateString() === today.toDateString();
  return same
    ? `Today, ${clock(ms)}`
    : d.toLocaleDateString(undefined, { day: 'numeric', month: 'short' }) + `, ${clock(ms)}`;
}
function secs(s) {
  if (!s) return '—';
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.round(s / 60)} min`;
  return `${(s / 3600).toFixed(1)} hr`;
}

/** Heat ramp shared with the treemap: 20% full is green, 80% is red. */
const hueForPct = (pct) => 150 - Math.max(0, Math.min(1, (pct - 20) / 60)) * 122;
const lightFor = (hue) => (0.66 + (Math.max(28, Math.min(170, hue)) - 28) / 142 * 0.18).toFixed(3);

let toastTimer = null;
function toast(msg) {
  const t = $('#toast');
  t.textContent = msg;
  gsap.killTweensOf(t);
  gsap.fromTo(t, { autoAlpha: 0, y: 10 }, { autoAlpha: 1, y: 0, duration: 0.3 });
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => gsap.to(t, { autoAlpha: 0, y: 8, duration: 0.35 }), 3200);
}

async function call(cmd, args) {
  try {
    return await invoke(cmd, args);
  } catch (e) {
    toast(typeof e === 'string' ? e : 'Something went wrong');
    throw e;
  }
}

/* --------------------------------------------------------------- state */

const S = {
  screen: 'dashboard',
  sys: { computer: '', user: '', elevated: false },
  drives: [],
  settings: null,
  overview: null,
  cats: [],
  picked: new Set(),
  map: null,
  mapDrive: null,
  mapSelected: null,
  mapRest: false,
  autostart: false,
  large: [],
  largeSel: new Set(),
  largeMin: 524288000,
  largeAge: 0,
  events: [],
  eventSel: null,
  scanning: false,
  cleaning: false,
  ack: false,
};

/* -------------------------------------------------------------- motion */

gsap.defaults({ duration: 0.5, ease: 'power2.out' });
let reduce = false;
gsap.matchMedia().add('(prefers-reduced-motion: reduce)', () => {
  reduce = true;
  return () => { reduce = false; };
});

function enter(root) {
  if (reduce || !root) return;
  const kids = $$('.card, .dcard, .table, .livebar, .mapbox, .selcard', root);
  if (!kids.length) return;
  gsap.from(kids, { y: 14, autoAlpha: 0, duration: 0.45, stagger: 0.045, overwrite: true });
}

/** Tween a numeric readout to a new value. */
function countTo(node, to, render) {
  const from = Number(node.dataset.v || 0);
  node.dataset.v = to;
  if (reduce || Math.abs(to - from) < 0.05) { node.textContent = render(to); return; }
  const o = { n: from };
  gsap.to(o, {
    n: to,
    duration: 0.7,
    ease: 'power2.out',
    onUpdate: () => { node.textContent = render(o.n); },
  });
}

/* ----------------------------------------------------------- rendering */

function go(screen) {
  S.screen = screen;
  // The scan screen has no nav entry of its own; it belongs to the drive map.
  const lit = screen === 'scan' ? 'drives' : screen;
  $$('.nav').forEach((n) => n.classList.toggle('on', n.dataset.go === lit));
  $$('.screen').forEach((s) => s.classList.toggle('on', s.id === `s-${screen}`));
  const root = $(`#s-${screen}`);
  enter(root);
  if (screen === 'drives') renderMapScreen();
  if (screen === 'cleanup') renderCleanup();
  if (screen === 'large') loadLarge();
  if (screen === 'activity') renderActivity();
  if (screen === 'settings') renderSettings();
}

function renderChrome() {
  $('#machine').textContent = (S.sys.computer || '').toUpperCase();
  $('#adminBadge').style.display = S.sys.elevated ? '' : 'none';
}

function renderDriveCards() {
  const host = $('#driveCards');
  if (!S.drives.length) { host.innerHTML = ''; return; }
  host.innerHTML = S.drives
    .map((d) => {
      const hue = hueForPct(d.pct);
      const L = lightFor(hue);
      const warn = S.settings && d.pct >= S.settings.warn_pct;
      return `
      <div class="dcard">
        <div class="row1">
          <span class="letter">${esc(d.letter)}</span>
          <span class="label">${esc(d.label)}${d.is_system ? ' — System' : ''}</span>
          <span class="pct" style="color:oklch(${L} .2 ${hue.toFixed(0)})">${d.pct.toFixed(0)}% full${warn ? ' ⚠' : ''}</span>
        </div>
        <div class="bar"><i style="width:${d.pct.toFixed(1)}%;background:linear-gradient(90deg,oklch(${(+L + 0.1).toFixed(3)} .17 ${(hue + 30).toFixed(0)}),oklch(${L} .21 ${hue.toFixed(0)}));box-shadow:0 0 20px oklch(${L} .21 ${hue.toFixed(0)} / .7)"></i></div>
        <div class="foot"><span>${fmts(d.used)} of ${fmts(d.total)}</span><span>${fmts(d.free)} free</span></div>
        <div class="linkrow" data-openmap="${esc(d.letter)}">Open map
          <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="m9 18 6-6-6-6"></path></svg>
        </div>
      </div>`;
    })
    .join('');
}

function cleanable() {
  return S.cats.filter((c) => c.available && c.method !== 'external');
}

function renderOverview() {
  const o = S.overview;
  const total = cleanable().reduce((a, c) => a + c.bytes, 0);
  const f = fmt(total);
  if (total > 0) {
    countTo($('#reclaimVal'), Number(f.v), (n) => (n >= 100 ? n.toFixed(0) : n.toFixed(1)));
  } else {
    $('#reclaimVal').dataset.v = 0;
    $('#reclaimVal').textContent = '—';
  }
  $('#reclaimUnit').textContent = total ? f.u : '';
  $('#navCatCount').textContent = S.cats.length ? String(cleanable().length) : '—';

  const scanned = o && o.scanned.length;
  $('#reclaimSub').textContent = scanned
    ? `across ${o.scanned.length} drive${o.scanned.length === 1 ? '' : 's'} · checked ${ago(o.last_scan)}`
    : 'Run a scan to find out';
  $('#lastScan').textContent = scanned ? `Last full scan ${stamp(o.last_scan)}` : 'Not scanned yet';
  $('#btnRescanTop').style.display = scanned ? '' : 'none';
  $('#btnScan').textContent = scanned ? 'Run scan' : 'Run scan';

  const host = $('#topCats');
  if (!S.cats.length) {
    $('#catSummary').textContent = 'not scanned';
    host.innerHTML = `<div class="stamp" style="padding:22px 0;font-size:13.5px;line-height:1.6">
      Sweep has not looked at this PC yet. A scan reads folder sizes and checks nine places
      junk usually collects — it only reads, nothing is changed.</div>`;
    $('#btnReview').disabled = true;
    $('#btnReview').textContent = 'Review the list';
    return;
  }

  const top = cleanable().slice().sort((a, b) => b.bytes - a.bytes);
  $('#catSummary').textContent = `${top.length} categories`;
  const shown = top.slice(0, 5);
  const rest = top.slice(5);
  const restBytes = rest.reduce((a, c) => a + c.bytes, 0);

  host.innerHTML =
    shown
      .map((c, i) => {
        const hue = 28 + (i / Math.max(1, shown.length + (rest.length ? 1 : 0) - 1)) * 122;
        return `<div class="catline">
        <span class="swatch" style="background:oklch(${lightFor(hue)} .19 ${hue.toFixed(0)});box-shadow:0 0 14px oklch(${lightFor(hue)} .19 ${hue.toFixed(0)} / .8)"></span>
        <span class="nm">${esc(c.name)}</span>
        <span class="tag mute">${c.items.toLocaleString()} item${c.items === 1 ? '' : 's'}</span>
        <span class="sz">${fmts(c.bytes)}</span>
      </div>`;
      })
      .join('') +
    (rest.length
      ? `<div class="catline"><span class="swatch" style="background:oklch(.8 .17 150)"></span>
         <span class="nm" style="color:var(--ink-50)">${rest.length} smaller categories</span>
         <span class="sz" style="color:var(--ink-50)">${fmts(restBytes)}</span></div>`
      : '');

  $('#btnReview').disabled = false;
  $('#btnReview').textContent = total ? `Review the list — ${fmts(total)}` : 'Review the list';
}

function renderRecent() {
  const host = $('#recentEvents');
  const list = S.events.slice(0, 4);
  if (!list.length) {
    host.innerHTML = `<div class="stamp" style="padding:14px 0;font-size:13px">No changes seen yet.</div>`;
    return;
  }
  host.innerHTML = list
    .map(
      (e) => `<div class="evrow">
      <span class="t">${clock(e.ts)}</span>
      <div style="min-width:0">
        <div class="n">${esc(e.name)}</div>
        <div class="m">${esc(e.kind)} · ${e.is_dir ? 'folder' : fmts(e.size)} · ${esc(e.dir)}</div>
      </div></div>`
    )
    .join('');
}

/* ------------------------------------------------------------ scanning */

async function startScan() {
  if (S.scanning) return;
  const drives = (S.settings?.drives || []).filter((l) =>
    S.drives.some((d) => d.letter === l && d.scannable)
  );
  if (!drives.length) {
    toast('Pick at least one drive in Settings');
    go('settings');
    return;
  }
  S.scanning = true;
  $('#scanPct').textContent = '0%';
  $('#scanBar').style.width = '0%';
  $('#scanDrives').textContent = `${drives.length} drive${drives.length === 1 ? '' : 's'}`;
  $('#scanKicker').textContent = 'SCANNING — THIS CAN TAKE A FEW MINUTES';
  go('scan');
  try {
    await call('start_scan', { drives });
  } catch {
    S.scanning = false;
    go('dashboard');
  }
}

function renderProgress(p) {
  const pct = Math.max(0, Math.min(100, p.pct));
  $('#scanPct').textContent = `${pct.toFixed(0)}%`;
  $('#scanBar').style.width = `${pct}%`;
  $('#scanDrive').textContent = p.drive ? `Reading ${p.drive}\\` : 'Working…';
  $('#scanPath').textContent = p.current || '';
  $('#scanFiles').textContent = `${p.files.toLocaleString()} files read`;
  if (p.drive_count) {
    $('#scanDrives').textContent =
      p.drive_count === 1 ? `${p.drive} only` : `${p.drive} · drive ${p.drive_index + 1} of ${p.drive_count}`;
  }
  const b = fmt(p.bytes);
  $('#scanBytes').innerHTML = `${b.v} <span>${b.u}</span>`;
  $('#scanDirs').textContent = p.files.toLocaleString();
  $('#scanEta').textContent = p.eta_secs ? secs(p.eta_secs) : '—';
}

async function refreshAll() {
  const [o, drives] = await Promise.all([call('overview'), call('list_drives')]);
  S.overview = o;
  S.cats = o.categories || [];
  S.drives = drives;
  if (!S.picked.size) {
    S.cats.forEach((c) => { if (c.default_on && c.available) S.picked.add(c.id); });
  }
  renderDriveCards();
  renderOverview();
}

/* ----------------------------------------------------------- drive map */

function renderMapTabs() {
  const scanned = (S.overview?.scanned || []).map((s) => s.letter);
  $('#mapDriveTabs').innerHTML = S.drives
    .filter((d) => scanned.includes(d.letter))
    .map(
      (d) =>
        `<div class="chip ${d.letter === S.mapDrive ? 'on' : ''}" data-mapdrive="${esc(d.letter)}">${esc(d.letter)} · ${fmts(d.used)} / ${fmts(d.total)}</div>`
    )
    .join('');
}

async function renderMapScreen() {
  const scanned = S.overview?.scanned || [];
  const inner = $('#mapInner');
  if (!scanned.length) {
    $('#mapDriveTabs').innerHTML = '';
    $('#mapCrumbs').innerHTML = '';
    $('#mapSel').innerHTML = '';
    inner.innerHTML = emptyBlock(
      'Nothing mapped yet',
      'The map is built from a full folder scan. It reads sizes only — no file is opened or changed.'
    );
    return;
  }
  if (!S.mapDrive || !scanned.some((s) => s.letter === S.mapDrive)) {
    S.mapDrive = scanned[0].letter;
    S.map = null;
  }
  renderMapTabs();
  await openPath(S.map?.path || `${S.mapDrive}\\`);
}

function emptyBlock(title, body) {
  return `<div class="empty"><div class="inner">
    <div class="h1" style="font-size:28px">${esc(title)}</div>
    <p>${esc(body)}</p>
    <button class="btn primary" data-scan="1">Run scan</button>
  </div></div>`;
}

const CHEV = `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="rgba(233,240,248,.35)" stroke-width="2" stroke-linecap="round"><path d="m9 18 6-6-6-6"></path></svg>`;

async function openPath(path, rest = false) {
  const view = await call('drive_map', { path, rest });
  S.map = view;
  S.mapRest = rest;
  S.mapSelected = null;

  const atRoot = view.breadcrumb.length <= 1;
  $('#mapTitle').textContent = rest
    ? `Smaller folders in ${view.name}`
    : atRoot
      ? `${S.mapDrive}\\ — ${S.drives.find((d) => d.letter === S.mapDrive)?.label || 'Drive'}`
      : view.name;

  $('#mapCrumbs').innerHTML =
    view.breadcrumb
      .map(
        (c, i) =>
          `<span class="crumb ${i === 0 ? 'first' : ''}" data-crumb="${esc(c.path)}">${esc(c.name)}</span>` +
          (i < view.breadcrumb.length - 1 ? CHEV : '')
      )
      .join('') +
    (rest ? `${CHEV}<span class="crumb" data-crumb="${esc(view.path)}">smaller folders</span>` : '');

  $('#btnMapUp').disabled = atRoot && !rest;

  $('#mapNote').textContent = !view.omitted
    ? ''
    : view.omitted_n
      ? `${view.omitted_n} folder${view.omitted_n === 1 ? '' : 's'} too small to draw — ${fmts(view.omitted)} between them.`
      : `${fmts(view.omitted)} in items too small to draw.`;

  const inner = $('#mapInner');
  if (!view.cells.length) {
    inner.innerHTML = `<div class="empty"><div class="inner"><p style="margin:0">This folder is empty, or everything in it was unreadable.</p></div></div>`;
  } else {
    inner.innerHTML = view.cells
      .map((c, i) => {
        const L = lightFor(c.hue);
        const h = c.hue.toFixed(0);
        const area = c.w * c.h;
        // The backend caps the cell count, so every tile here has room for a
        // label; size it to the tile rather than hiding it.
        // Narrow tiles cap the type size too, so a long folder name still wraps
        // into something readable instead of being clipped after three letters.
        const nameSize = Math.max(11.5, Math.min(24, 7 + Math.sqrt(area) * 1.45, c.w * 1.25));
        const showSub = c.h > 8 && c.w > 11;
        const showMore = c.bucket && c.h > 14 && c.w > 16;
        const flat = !c.drillable;
        const pad = area < 60 ? 'padding:8px 11px;' : '';
        return `<div class="tile ${flat ? 'flat' : ''} ${c.bucket ? 'bucket' : ''}" data-cell="${i}"
          title="${esc(c.name)} — ${fmts(c.size)} (${c.share.toFixed(1)}%)"
          style="left:${c.x}%;top:${c.y}%;width:${c.w}%;height:${c.h}%">
          <div style="${pad}background:linear-gradient(150deg,oklch(${L} .2 ${h} / .48),oklch(${L} .2 ${h} / .18));
                      border:1px solid oklch(${(+L + 0.06).toFixed(3)} .19 ${h} / .55);
                      box-shadow:inset 0 1px 0 rgba(255,255,255,.18),0 0 34px oklch(${L} .2 ${h} / .2)">
            <div class="tn" style="font-size:${nameSize.toFixed(1)}px">${esc(c.name)}</div>
            ${showSub ? `<div class="ts">${fmts(c.size)} · ${c.share.toFixed(1)}%</div>` : ''}
            ${showMore ? `<div class="tmore">Click to open →</div>` : ''}
          </div></div>`;
      })
      .join('');
    if (!reduce) {
      gsap.from($$('.tile', inner), {
        scale: 0.9,
        autoAlpha: 0,
        transformOrigin: 'center',
        duration: 0.45,
        stagger: { amount: 0.3 },
        overwrite: true,
      });
    }
  }
  renderMapSel(null);
}

function renderMapSel(cell) {
  const v = S.map;
  const host = $('#mapSel');
  if (!v) { host.innerHTML = ''; return; }
  const name = cell ? cell.name : v.name;
  const path = cell && cell.drillable ? cell.path : v.path;
  const size = cell ? cell.size : v.size;
  const items = cell ? cell.items : v.files;
  host.innerHTML = `
    <div class="eyebrow" style="margin-bottom:8px">SELECTED</div>
    <div style="font-family:var(--display);font-size:22px;font-weight:600;line-height:1.1;letter-spacing:.02em;text-shadow:0 0 22px rgba(148,188,227,.4)">${esc(name)}</div>
    <div class="mono" style="font-size:11.5px;line-height:1.5;color:var(--ink-50);word-break:break-all;margin-top:6px">${esc(path)}</div>
    <div class="stats">
      <div><div class="k">SIZE</div><div class="v">${fmts(size)}</div></div>
      <div><div class="k">FILES</div><div class="v">${(items || 0).toLocaleString()}</div></div>
      <div><div class="k">LAST CHANGED</div><div class="v" style="font-size:15px">${ago(v.modified)}</div></div>
    </div>
    <button class="btn sm" style="width:100%" data-explore="${esc(path)}">Open in Explorer</button>`;
}

/* ------------------------------------------------------------- cleanup */

function renderCleanup() {
  const host = $('#catRows');
  if (!S.cats.length) {
    host.innerHTML = emptyBlock(
      'Nothing to review yet',
      'Sweep checks nine places junk collects — temp files, caches, update leftovers, duplicates and more. Run a scan to fill this list.'
    );
    $('#btnConfirm').disabled = true;
    updateSummary();
    return;
  }
  host.innerHTML = S.cats
    .map((c) => {
      const on = S.picked.has(c.id);
      const dead = !c.available || (c.bytes === 0 && c.items === 0);
      return `<div class="trow ${dead ? 'off' : ''}" data-cat="${esc(c.id)}">
        <span class="box ${on ? 'on' : ''}"><svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="#08111c" stroke-width="3.4" stroke-linecap="round"><path d="M20 6 9 17l-5-5"></path></svg></span>
        <span style="min-width:0">
          <span class="t1">${esc(c.name)}</span>
          <span class="t2">${esc(c.note)}</span>
        </span>
        <span><span class="tag ${c.risk === 'safe' ? 'safe' : 'check'}">${c.risk === 'safe' ? 'Safe' : 'Check first'}</span></span>
        <span class="stamp" style="font-size:13px">${esc(c.age)}${c.needs_admin && !S.sys.elevated ? ' · admin' : ''}</span>
        <span class="sz">${c.method === 'external' ? `${c.items}` : fmts(c.bytes)}</span>
      </div>`;
    })
    .join('');
  updateSummary();
}

function selectedCats() {
  return S.cats.filter((c) => S.picked.has(c.id));
}

function updateSummary() {
  const sel = selectedCats();
  const total = sel.filter((c) => c.method !== 'external').reduce((a, c) => a + c.bytes, 0);
  const f = fmt(total);
  countTo($('#selTotal'), Number(f.v), (n) => (n >= 100 ? n.toFixed(0) : n.toFixed(1)));
  $('#selUnit').textContent = `${f.u} selected`;
  $('#selSub').textContent = `${sel.length} of ${S.cats.length} categories selected`;

  const sys = S.drives.find((d) => d.is_system);
  if (sys) {
    const after = Math.max(0, ((sys.used - total) / sys.total) * 100);
    $('#afterBar').style.width = `${after.toFixed(1)}%`;
    $('#afterTick').style.left = `${sys.pct.toFixed(1)}%`;
    $('#afterNote').textContent =
      total > 0
        ? `${sys.letter} would drop from ${sys.pct.toFixed(0)}% to ${after.toFixed(0)}% full`
        : `the tick marks ${sys.letter} today at ${sys.pct.toFixed(0)}%`;
  }
  $('#btnConfirm').disabled = !sel.length || S.cleaning;
}

function openConfirm() {
  const sel = selectedCats();
  if (!sel.length) return;
  const total = sel.filter((c) => c.method !== 'external').reduce((a, c) => a + c.bytes, 0);
  const permanent = sel.filter((c) => c.method === 'empty_bin' || (c.method === 'delete' && !S.settings.use_recycle_bin));
  S.ack = false;

  $('#sheet').innerHTML = `
    <div style="display:flex;align-items:flex-start;gap:14px">
      <span class="icon"><svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="#f0cb96" stroke-width="1.5" stroke-linecap="round"><path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3"></path><path d="M12 9v4"></path><path d="M12 17h.01"></path></svg></span>
      <div>
        <h3>Clear ${sel.length} categor${sel.length === 1 ? 'y' : 'ies'}?</h3>
        <div class="lead">This frees about ${fmts(total)}.${permanent.length ? ' Some of it cannot be undone — those lines are marked.' : ' Everything goes to the Recycle Bin.'}</div>
      </div>
    </div>
    <div class="sheetlist">
      ${sel
        .map((c) => {
          const hard = permanent.includes(c);
          const ext = c.method === 'external';
          return `<div class="${hard || ext ? 'warn' : ''}">
            <span>${esc(c.name)}${ext ? ' — opens the Windows uninstaller, Sweep removes nothing' : hard ? ' — cannot be undone' : ''}</span>
            <span>${ext ? `${c.items} apps` : fmts(c.bytes)}</span>
          </div>`;
        })
        .join('')}
    </div>
    <div class="check" id="ackRow" style="margin-bottom:20px">
      <span class="box"><svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="#08111c" stroke-width="3.4" stroke-linecap="round"><path d="M20 6 9 17l-5-5"></path></svg></span>
      <span class="t1" style="margin-top:1px">I have read the list above.</span>
    </div>
    <div class="acts">
      <button class="btn sm" data-close="1">Back to the list</button>
      <button class="btn sm primary" id="btnDoClean" disabled style="padding:0 24px">Clear ${fmts(total)}</button>
    </div>`;
  showModal();
}

function showModal() {
  $('#modal').classList.add('on');
  if (!reduce) gsap.from('#sheet', { y: 18, scale: 0.97, autoAlpha: 0, duration: 0.35 });
}
function closeModal() {
  $('#modal').classList.remove('on');
}

async function runClean() {
  const ids = selectedCats().map((c) => c.id);
  S.cleaning = true;
  $('#sheet').innerHTML = `
    <div style="display:flex;align-items:flex-start;gap:14px">
      <span class="icon ok"><span class="spinner"></span></span>
      <div><h3>Clearing…</h3><div class="lead" id="cleanLabel">Starting</div></div>
    </div>
    <div style="margin:24px 0 8px" class="scantrack"><i id="cleanBar" style="width:0"></i></div>
    <div class="stamp" id="cleanCount">0 of 0</div>`;
  await call('clean', { ids });
}

function cleanDone(r) {
  S.cleaning = false;
  const lines = [
    ['Space freed', fmts(r.freed)],
    ['Sent to Recycle Bin', r.recycled.toLocaleString()],
    ['Deleted outright', r.deleted.toLocaleString()],
  ];
  if (r.skipped) lines.push(['Skipped (protected or gone)', r.skipped.toLocaleString()]);
  if (r.failed) lines.push(['In use, left alone', r.failed.toLocaleString()]);

  $('#sheet').innerHTML = `
    <div style="display:flex;align-items:flex-start;gap:14px">
      <span class="icon ok"><svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="#bcd8f2" stroke-width="2" stroke-linecap="round"><path d="M20 6 9 17l-5-5"></path></svg></span>
      <div><h3>${fmts(r.freed)} freed</h3>
      <div class="lead">${r.opened_external ? 'The Windows uninstaller was opened for the apps you ticked. ' : ''}Files in use by a running program were left where they are.</div></div>
    </div>
    <div class="sheetlist">${lines.map(([k, v]) => `<div><span>${esc(k)}</span><span>${esc(v)}</span></div>`).join('')}</div>
    ${r.errors.length ? `<div class="stamp" style="font-size:11.5px;line-height:1.5;margin-bottom:16px">${esc(r.errors.slice(0, 3).join(' · '))}</div>` : ''}
    <div class="acts"><button class="btn sm primary" data-close="1" style="padding:0 24px">Done</button></div>`;
  S.picked.clear();
  refreshAll().then(() => { S.cats.forEach((c) => { if (c.default_on && c.available) S.picked.add(c.id); }); renderCleanup(); });
}

/* ----------------------------------------------------------- large&old */

async function loadLarge() {
  if (!(S.overview?.scanned || []).length) {
    $('#largeRows').innerHTML = emptyBlock(
      'No file index yet',
      'This list is built from the same scan as the drive map. Run one and every file over 48 MB shows up here.'
    );
    return;
  }
  S.large = await call('large_files', { minBytes: S.largeMin, olderDays: S.largeAge });
  S.largeSel.clear();
  renderLarge();
}

function renderLarge() {
  const host = $('#largeRows');
  if (!S.large.length) {
    host.innerHTML = `<div class="stamp" style="padding:28px 0;text-align:center">Nothing matches those filters.</div>`;
  } else {
    host.innerHTML = S.large
      .map((f, i) => {
        const hue = 28 + Math.min(1, i / Math.max(1, S.large.length - 1)) * 122;
        return `<div class="lrow" data-large="${i}">
          <span class="box sm ${S.largeSel.has(f.path) ? 'on' : ''}"><svg width="10" height="10" viewBox="0 0 24 24" fill="none" stroke="#08111c" stroke-width="3.4" stroke-linecap="round"><path d="M20 6 9 17l-5-5"></path></svg></span>
          <span class="nm" title="${esc(f.name)}">${esc(f.name)}</span>
          <span class="wh" title="${esc(f.dir)}">${esc(f.dir)}</span>
          <span class="stamp" style="font-size:11px">${esc(f.kind)}</span>
          <span class="stamp" style="font-size:13px">${ago(f.accessed || f.modified)}</span>
          <span class="sz" style="color:oklch(${lightFor(hue)} .2 ${hue.toFixed(0)})">${fmts(f.size)}</span>
        </div>`;
      })
      .join('');
  }
  const sel = S.largeSel.size;
  const bytes = S.large.filter((f) => S.largeSel.has(f.path)).reduce((a, f) => a + f.size, 0);
  $('#largeSel').textContent = sel ? `${sel} selected · ${fmts(bytes)}` : 'Nothing selected';
  $('#btnLargeRecycle').disabled = !sel;
  $('#btnLargeOpen').disabled = sel !== 1;
}

/* ------------------------------------------------------------ activity */

function renderActivity() {
  const host = $('#actList');
  if (!S.events.length) {
    host.innerHTML = `<div class="stamp" style="padding:22px 4px;font-size:13.5px;line-height:1.6">
      Nothing yet. Sweep watches your Downloads, Documents, Desktop, Pictures and Videos folders and
      lists changes as they happen.</div>`;
    $('#actSide').innerHTML = '';
    return;
  }
  const now = Date.now();
  let header = '';
  host.innerHTML = S.events
    .slice(0, 80)
    .map((e, i) => {
      const recent = now - e.ts < 15 * 60000;
      let h = '';
      const want = recent ? 'LAST FEW MINUTES' : 'EARLIER';
      if (want !== header) { header = want; h = `<div class="eyebrow" style="padding:${i ? '18px' : '2px'} 0 10px">${want}</div>`; }
      const k = e.kind.toLowerCase();
      return `${h}<div class="actitem ${S.eventSel === e.path ? 'on' : ''}" data-ev="${i}">
        <span class="ts">${clock(e.ts)}</span>
        <span class="kindpill ${k}">${esc(e.kind)}</span>
        <span style="min-width:0;flex:1">
          <span style="font:500 14px/1.3 Barlow,sans-serif;display:block;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${esc(e.name)}</span>
          <span class="mono" style="font-size:11.5px;line-height:1.3;color:rgba(233,240,248,.42);display:block;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${esc(e.dir)}</span>
        </span>
        <span class="num" style="font-size:17px;flex:none">${e.is_dir ? '—' : fmts(e.size)}</span>
      </div>`;
    })
    .join('');

  const sel = S.events.find((e) => e.path === S.eventSel) || S.events[0];
  S.eventSel = sel.path;
  const sameFolder = S.events.filter((e) => e.dir === sel.dir && e.path !== sel.path).length;
  $('#actSide').innerHTML = `
    <div>
      <div class="eyebrow" style="margin-bottom:9px">SELECTED CHANGE</div>
      <div style="font-family:var(--display);font-size:22px;font-weight:600;line-height:1.15;word-break:break-all;text-shadow:0 0 24px rgba(148,188,227,.35)">${esc(sel.name)}</div>
      <div class="mono" style="font-size:12px;line-height:1.5;color:var(--ink-45);margin-top:6px;word-break:break-all">${esc(sel.dir)}</div>
    </div>
    <div class="hatch"><div style="position:relative;font:400 11px/1.5 var(--mono);color:var(--ink-50);text-align:center">${esc(sel.is_dir ? 'folder' : sel.kind.toLowerCase())}<br>${esc(sel.name.split('.').pop().slice(0, 8))}</div></div>
    <div>
      <div class="kv"><span>Size</span><span>${sel.is_dir ? '—' : fmts(sel.size)}</span></div>
      <div class="kv"><span>Change</span><span>${esc(sel.kind)}</span></div>
      <div class="kv"><span>Seen</span><span>${stamp(sel.ts)}</span></div>
      <div class="kv"><span>Folder</span><span>${esc(sel.dir.split('\\').pop())}</span></div>
    </div>
    ${sameFolder ? `<div style="font:400 12.5px/1.5 Barlow,sans-serif;color:var(--ink-60);padding:13px 15px;border-radius:14px;background:rgba(148,188,227,.1);border:1px solid rgba(148,188,227,.2)">${sameFolder} other change${sameFolder === 1 ? '' : 's'} in this folder in the last few minutes.</div>` : ''}
    <div style="margin-top:auto;display:flex;flex-direction:column;gap:9px">
      <button class="btn sm" data-explore="${esc(sel.path)}">Open in Explorer</button>
    </div>`;
}

/* ------------------------------------------------------------ settings */

function renderSettings() {
  const s = S.settings;
  if (!s) return;
  $$('#segSchedule span').forEach((n) => n.classList.toggle('on', n.dataset.v === s.schedule));
  $$('#segActivity span').forEach((n) => n.classList.toggle('on', n.dataset.v === s.activity_mode));
  $('#setDrives').innerHTML = S.drives
    .filter((d) => d.scannable)
    .map(
      (d) =>
        `<span class="chip ${s.drives.includes(d.letter) ? 'on' : ''}" data-setdrive="${esc(d.letter)}">${esc(d.letter)}</span>`
    )
    .join('');
  $$('.check[data-toggle]').forEach((n) => {
    $('.box', n).classList.toggle('on', !!s[n.dataset.toggle]);
  });
  $('#autostartRow .box').classList.toggle('on', S.autostart);
  $('#setExcluded').innerHTML =
    s.excluded
      .map(
        (p) => `<span class="pathchip">${esc(p)}<b data-unexclude="${esc(p)}" title="Remove">✕</b></span>`
      )
      .join('') + `<span class="addchip" id="btnAddFolder">+ Add folder</span>`;
  $('#warnPct').textContent = `${s.warn_pct}%`;
  $('.slider > i').style.width = `${s.warn_pct}%`;
  $('.slider > b').style.left = `${s.warn_pct}%`;
}

async function saveSettings(patch) {
  S.settings = await call('save_settings', { next: { ...S.settings, ...patch } });
  renderSettings();
  renderDriveCards();
}

/* -------------------------------------------------------------- events */

document.addEventListener('click', async (ev) => {
  const t = ev.target;
  const near = (sel) => t.closest(sel);

  const nav = near('[data-go]');
  if (nav) { go(nav.dataset.go); return; }

  if (near('#btnMin')) return void invoke('win_minimize');
  if (near('#btnMax')) return void invoke('win_toggle_max');
  if (near('#btnClose')) return void invoke('win_close');

  if (near('#btnScan') || near('#btnRescanTop') || near('[data-scan]') || near('#btnMapRescan')) return void startScan();
  if (near('#btnScanBg')) return void go('dashboard');
  if (near('#btnScanStop')) { await call('cancel_scan'); toast('Stopping the scan…'); return; }

  const openMap = near('[data-openmap]');
  if (openMap) {
    S.mapDrive = openMap.dataset.openmap;
    S.map = null;
    go('drives');
    return;
  }
  const tab = near('[data-mapdrive]');
  if (tab) { S.mapDrive = tab.dataset.mapdrive; S.map = null; renderMapTabs(); await openPath(`${S.mapDrive}\\`); return; }
  const crumb = near('[data-crumb]');
  if (crumb) return void openPath(crumb.dataset.crumb);
  if (near('#btnMapUp') && S.map) {
    // Leaving the roll-up returns to the folder, not to its parent.
    if (S.mapRest) return void openPath(S.map.path, false);
    if (S.map.breadcrumb.length > 1) {
      return void openPath(S.map.breadcrumb[S.map.breadcrumb.length - 2].path);
    }
    return;
  }
  const tile = near('[data-cell]');
  if (tile) {
    const cell = S.map.cells[+tile.dataset.cell];
    if (cell.bucket) return void openPath(S.map.path, true);
    if (cell.drillable) return void openPath(cell.path);
    $$('.tile').forEach((n) => n.classList.remove('sel'));
    tile.classList.add('sel');
    S.mapSelected = cell;
    renderMapSel(cell);
    return;
  }

  if (near('#btnReview')) return void go('cleanup');

  const row = near('[data-cat]');
  if (row) {
    if (row.classList.contains('off')) { toast('Nothing found in this category'); return; }
    const id = row.dataset.cat;
    S.picked.has(id) ? S.picked.delete(id) : S.picked.add(id);
    $('.box', row).classList.toggle('on', S.picked.has(id));
    updateSummary();
    return;
  }
  if (near('#btnSelectSafe')) {
    S.picked = new Set(S.cats.filter((c) => c.risk === 'safe' && c.available && c.bytes > 0).map((c) => c.id));
    renderCleanup();
    return;
  }
  if (near('#btnClearAll')) { S.picked.clear(); renderCleanup(); return; }
  if (near('#btnConfirm')) return void openConfirm();

  if (near('#ackRow')) {
    S.ack = !S.ack;
    $('#ackRow .box').classList.toggle('on', S.ack);
    $('#btnDoClean').disabled = !S.ack;
    return;
  }
  if (near('#btnDoClean')) return void runClean();
  if (near('[data-close]')) return void closeModal();

  const lrow = near('[data-large]');
  if (lrow) {
    const f = S.large[+lrow.dataset.large];
    S.largeSel.has(f.path) ? S.largeSel.delete(f.path) : S.largeSel.add(f.path);
    renderLarge();
    return;
  }
  if (near('#btnLargeOpen')) {
    const p = Array.from(S.largeSel)[0];
    if (p) await call('open_in_explorer', { path: p });
    return;
  }
  if (near('#btnLargeRecycle')) {
    const paths = Array.from(S.largeSel);
    const bytes = S.large.filter((f) => S.largeSel.has(f.path)).reduce((a, f) => a + f.size, 0);
    $('#sheet').innerHTML = `
      <div style="display:flex;align-items:flex-start;gap:14px">
        <span class="icon"><svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="#f0cb96" stroke-width="1.5" stroke-linecap="round"><path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3"></path><path d="M12 9v4"></path><path d="M12 17h.01"></path></svg></span>
        <div><h3>Send ${paths.length} file${paths.length === 1 ? '' : 's'} to the Recycle Bin?</h3>
        <div class="lead">${fmts(bytes)}. You can restore them from the bin until you empty it.</div></div>
      </div>
      <div class="sheetlist">${S.large.filter((f) => S.largeSel.has(f.path)).slice(0, 12).map((f) => `<div><span>${esc(f.name)}</span><span>${fmts(f.size)}</span></div>`).join('')}</div>
      <div class="acts"><button class="btn sm" data-close="1">Cancel</button>
      <button class="btn sm primary" id="btnDoRecycle" style="padding:0 24px">Move to Recycle Bin</button></div>`;
    showModal();
    return;
  }
  if (near('#btnDoRecycle')) {
    const paths = Array.from(S.largeSel);
    closeModal();
    const r = await call('recycle_files', { paths });
    toast(`${fmts(r.freed)} moved to the Recycle Bin`);
    await loadLarge();
    await refreshAll();
    return;
  }

  const expl = near('[data-explore]');
  if (expl) return void call('open_in_explorer', { path: expl.dataset.explore });

  const evRow = near('[data-ev]');
  if (evRow) { S.eventSel = S.events[+evRow.dataset.ev].path; renderActivity(); return; }

  const segSize = near('#segSize span');
  if (segSize) { S.largeMin = +segSize.dataset.v; $$('#segSize span').forEach((n) => n.classList.toggle('on', n === segSize)); loadLarge(); return; }
  const segAge = near('#segAge span');
  if (segAge) { S.largeAge = +segAge.dataset.v; $$('#segAge span').forEach((n) => n.classList.toggle('on', n === segAge)); loadLarge(); return; }

  const sched = near('#segSchedule span');
  if (sched) return void saveSettings({ schedule: sched.dataset.v });
  const actMode = near('#segActivity span');
  if (actMode) return void saveSettings({ activity_mode: actMode.dataset.v });
  const setDrive = near('[data-setdrive]');
  if (setDrive) {
    const l = setDrive.dataset.setdrive;
    const next = S.settings.drives.includes(l)
      ? S.settings.drives.filter((x) => x !== l)
      : [...S.settings.drives, l];
    if (!next.length) { toast('Keep at least one drive'); return; }
    return void saveSettings({ drives: next });
  }
  if (near('#autostartRow')) {
    S.autostart = await call('set_autostart', { on: !S.autostart });
    renderSettings();
    toast(S.autostart ? 'Sweep will start with Windows' : 'Sweep will not start with Windows');
    return;
  }
  const tog = near('.check[data-toggle]');
  if (tog) return void saveSettings({ [tog.dataset.toggle]: !S.settings[tog.dataset.toggle] });
  const unex = near('[data-unexclude]');
  if (unex) return void saveSettings({ excluded: S.settings.excluded.filter((p) => p !== unex.dataset.unexclude) });
  if (near('#btnAddFolder')) {
    const p = await call('pick_folder');
    if (p && !S.settings.excluded.includes(p)) await saveSettings({ excluded: [...S.settings.excluded, p] });
    return;
  }
});

// Warn-threshold slider.
(() => {
  const sl = $('#warnSlider');
  let dragging = false;
  const set = (e) => {
    const r = sl.getBoundingClientRect();
    const pct = Math.round(Math.max(50, Math.min(99, ((e.clientX - r.left) / r.width) * 100)));
    $('#warnPct').textContent = `${pct}%`;
    $('.slider > i').style.width = `${pct}%`;
    $('.slider > b').style.left = `${pct}%`;
    return pct;
  };
  sl.addEventListener('pointerdown', (e) => { dragging = true; sl.setPointerCapture(e.pointerId); set(e); });
  sl.addEventListener('pointermove', (e) => { if (dragging) set(e); });
  sl.addEventListener('pointerup', (e) => { dragging = false; saveSettings({ warn_pct: set(e) }); });
})();

// Window edge resize.
$$('.rz').forEach((h) => {
  h.addEventListener('mousedown', (e) => {
    if (e.button !== 0) return;
    getWin().startResizeDragging(h.dataset.rz);
  });
});

document.addEventListener('keydown', (e) => {
  if (e.key === 'Escape') closeModal();
});

// Background = idle. Every looping animation stops, so Sweep sitting behind
// another window costs no CPU or GPU.
const setIdle = (idle) => document.body.classList.toggle('idle', idle);
window.addEventListener('focus', () => setIdle(false));
window.addEventListener('blur', () => setIdle(true));
document.addEventListener('visibilitychange', () => setIdle(document.hidden || !document.hasFocus()));
if (!document.hasFocus()) setIdle(true);

/* -------------------------------------------------------- live streams */

listen('sweep:progress', (e) => {
  const p = e.payload;
  if (S.screen === 'scan') renderProgress(p);
});

listen('sweep:scan-done', async (e) => {
  S.scanning = false;
  await refreshAll();
  const cancelled = e.payload === true;
  $('#scanKicker').textContent = cancelled ? 'SCAN STOPPED' : 'SCAN COMPLETE';
  toast(cancelled ? 'Scan stopped — partial results kept' : `Scan complete · ${fmts(cleanable().reduce((a, c) => a + c.bytes, 0))} can be cleared`);
  if (S.screen === 'scan') go('dashboard');
  if (S.screen === 'drives') renderMapScreen();
});

listen('sweep:clean-progress', (e) => {
  const p = e.payload;
  const bar = $('#cleanBar');
  if (!bar) return;
  const pct = p.total ? (p.done / p.total) * 100 : 0;
  bar.style.width = `${pct}%`;
  $('#cleanLabel').textContent = p.label === 'done' ? 'Finishing up' : p.label;
  $('#cleanCount').textContent = `${p.done.toLocaleString()} of ${p.total.toLocaleString()} · ${fmts(p.freed)} freed`;
});

listen('sweep:clean-done', (e) => cleanDone(e.payload));

listen('sweep:activity', (e) => {
  S.events = e.payload;
  renderRecent();
  if (S.screen === 'activity') renderActivity();
  const bar = $('#liveBar');
  if (bar) {
    bar.style.width = `${Math.min(100, S.events.length * 3)}%`;
    $('#liveSentence').textContent =
      S.events.length === 0
        ? 'Watching for changes…'
        : `${S.events.length} recent change${S.events.length === 1 ? '' : 's'} · newest ${ago(S.events[0].ts)}`;
  }
});

listen('sweep:watch-error', (e) => {
  $('#watchNote').textContent = 'Folder watching is off';
  $('#watchKicker').textContent = 'WATCHER UNAVAILABLE';
  console.warn('watcher:', e.payload);
});

/* ---------------------------------------------------------------- boot */

(async function boot() {
  const [sys, drives, settings, autostart] = await Promise.all([
    invoke('sys_info'),
    invoke('list_drives'),
    invoke('get_settings'),
    invoke('get_autostart'),
  ]);
  S.sys = sys;
  S.drives = drives;
  S.settings = settings;
  S.autostart = autostart;

  // Drop any remembered drive letters that are no longer mounted.
  const live = settings.drives.filter((l) => drives.some((d) => d.letter === l && d.scannable));
  if (!live.length) {
    const sysDrive = drives.find((d) => d.is_system) || drives.find((d) => d.scannable);
    if (sysDrive) S.settings = await invoke('save_settings', { next: { ...settings, drives: [sysDrive.letter] } });
  }

  renderChrome();
  renderDriveCards();
  await refreshAll();

  const roots = await invoke('watch_roots');
  $('#watchNote').textContent = roots.length
    ? `Watching ${roots.length} folder${roots.length === 1 ? '' : 's'} · updates every few seconds`
    : 'Folder watching is off';
  $('#watchKicker').textContent = roots.length
    ? `WATCHING ${roots.length} FOLDER${roots.length === 1 ? '' : 'S'}`
    : 'WATCHER OFF';

  S.events = await invoke('activity_recent', { limit: 80 });
  renderRecent();
  enter($('#s-dashboard'));
})();
