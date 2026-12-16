// The song in the player as a waveform, the way DJ software shows it: the whole song on top (click or drag to
// jump) and below it a zoomed view that scrolls past a fixed playhead, with Serato's beatgrid (beats, bars, bar
// numbers) and the hot cues. Colors: bass red, mids green, highs blue. Drag the zoomed view (or scroll sideways)
// to move through the song, scroll up and down to zoom, right-click to set a hot cue on the spot.
// With GRID on, a toolbar moves the beatgrid (setGrid ops): a ms at a time, or so that a bar starts at the playhead;
// and bar markers (tempo changes, as in Serato's beatgrid editor) are added, picked, dragged and removed.
// The page decodes the file itself (Web Audio), so this needs no ffmpeg; a worker does the sums.
import { cueMenu, cueMenuAt, cueOverlay, onSnapChange, snapping, snapToggle } from './cuePads.js';
import { cssColor, gridBeats, gridBpm, gridShiftMs, gridStretch, moveGridMarker, nearestBeat } from './model.js';
import { player } from './player.js';
import { store } from './store.js';
import { clear, h, prefs, toast } from './ui.js';
import { _, _n } from './i18n.js';
import { mixDown, waveColor, waveColumn } from './waveData.js';

const ZOOMS = [2, 4, 8, 16, 32, 64]; // seconds across the zoomed view
const LONG = 20 * 60; // longer songs (mixes) are decoded at a lower rate, to keep memory down
const TOO_LONG = 90 * 60; // and these not at all
const CACHE = 8; // waveforms kept (by file), so going back to a song is instant
const BG = '#0b0d11';
const BG_PX = (255 << 24) | (0x11 << 16) | (0x0d << 8) | 0x0b; // BG as an ImageData pixel (ABGR)

let panel;
let toggleHost;
let overview;
let main;
let statusEl;
let shown = prefs.get('player.waveform', true);
let gridMode = false; // the beatgrid toolbar is open
let gridTools; // its host
let modesEl; // SNAP and GRID, at the top right of the zoomed view
let zoom = Math.min(ZOOMS.length - 1, Math.max(0, prefs.get('wave.zoom', 2)));
const cache = new Map(); // src -> { wave } | { error } | { loading: true }
let raf = 0;
let drag = null; // { x, t (when pressed), from (the time the drag began from), moved, flag, at } while the zoomed view is dragged
let scrub = null; // { t, x, moved, key } while the overview is pressed: where the song goes when let go
let wheelTimer = 0; // while sideways scrolling holds a playing song (see holdForWheel)
const WHEEL_RESUME_MS = 250;
let flags = []; // the cue flags drawn on the zoomed view: { slot, x0, x1, y1 } (CSS px)
let handles = []; // the bar markers' handles drawn on it while GRID is on: { i, x0, x1, y0 } (CSS px)
let picked = null; // the bar marker GRID's tools move: { song, i, n (markers then) }, or null = the whole grid
let markerDrag = null; // { song, i, x, pos, moved, preview } while a marker's handle is dragged
let bpmEl = null; // the toolbar's tempo, kept up to date with the playhead
let overviewImg = null; // { key, w, h, wave, canvas }: the whole song drawn once
let mainImg = null; // the zoomed view's pixels, kept between frames

export function mountWaveform(host, toggleSlot) {
  panel = host;
  toggleHost = toggleSlot;
  overview = h('canvas', { class: 'wave-overview', title: _('wave.overviewHint') });
  main = h('canvas', { class: 'wave-main-canvas', title: _('wave.mainHint') });
  statusEl = h('div', { class: 'wave-status' });
  gridTools = h('div', { class: 'wave-grid-tools', hidden: true });
  modesEl = h('div', { class: 'wave-modes' });
  const zoomBtn = (dir, label, title) =>
    h(
      'button',
      {
        class: 'wave-zoom',
        title,
        onmousedown: (e) => e.preventDefault(), // keep the keyboard focus (the list's shortcuts)
        onclick: () => setZoom(zoom + dir),
      },
      label,
    );
  clear(
    panel,
    overview,
    h('div', { class: 'wave-main' }, main, statusEl, gridTools, modesEl, h('div', { class: 'wave-tools' }, zoomBtn(-1, '+', _('wave.zoomIn')), zoomBtn(1, '−', _('wave.zoomOut')))),
  );
  new ResizeObserver(() => {
    fit(overview);
    fit(main);
    redraw();
  }).observe(panel);
  bindOverview();
  bindMain();
  player.onChange(update);
  player.onTick(redraw);
  store.subscribe(() => {
    renderGridTools(); // the grid moved, or read from the file
    renderModes();
    redraw(); // cues edited, or read from the file
  });
  onSnapChange(() => {
    renderModes();
    renderGridTools();
  });
  update();
}

/** SNAP and GRID, at the zoomed view's top right (they used to sit in the player bar). */
function renderModes() {
  if (!modesEl) return;
  const song = cueOverlay()?.id ?? null;
  clear(
    modesEl,
    snapToggle('wave-mode'),
    h(
      'button',
      {
        class: `wave-mode ${gridMode ? 'is-on' : ''}`,
        disabled: song == null,
        title: song == null ? _('grid.notSerato') : _(gridMode ? 'grid.close' : 'grid.open'),
        onmousedown: (e) => e.preventDefault(),
        onclick: () => {
          gridMode = !gridMode;
          update();
        },
      },
      _('grid.label'),
    ),
  );
}

/** Size a canvas's pixels to its box (sharp on Retina). */
function fit(canvas) {
  const dpr = window.devicePixelRatio || 1;
  const r = canvas.getBoundingClientRect();
  const w = Math.max(1, Math.round(r.width * dpr));
  const hgt = Math.max(1, Math.round(r.height * dpr));
  if (canvas.width !== w || canvas.height !== hgt) Object.assign(canvas, { width: w, height: hgt });
}

function setZoom(i) {
  zoom = Math.min(ZOOMS.length - 1, Math.max(0, i));
  prefs.set('wave.zoom', zoom);
  redraw();
}

/** The player changed (song, play / pause, duration known): show or hide, start reading the file. */
function update() {
  const cur = player.current;
  const visible = shown && !!cur;
  clear(
    toggleHost,
    h(
      'button',
      {
        class: `cue-snap wave-toggle ${shown ? 'is-on' : ''}`,
        disabled: !cur,
        title: _(shown ? 'wave.hide' : 'wave.show'),
        onmousedown: (e) => e.preventDefault(),
        onclick: () => {
          prefs.set('player.waveform', (shown = !shown));
          update();
        },
      },
      _('wave.label'),
    ),
  );
  renderModes();
  toggleHost.parentElement?.classList.toggle('has-wave', visible); // the player bar hides its progress bar
  if (panel.hidden === visible) {
    panel.hidden = !visible;
    if (visible) {
      fit(overview);
      fit(main);
    }
  }
  renderGridTools();
  if (visible) load(cur.src);
  redraw();
}

// ---------- reading the file ----------
let worker = null;
let jobs = 0;
const waiting = new Map(); // job id -> { resolve, reject }

const MIX_CHUNK = 1 << 20; // mixed samples per task (a few ms), so mixing a song does not hold up the page
/**
 * The waveform of decoded samples, worked out by the worker. It is handed one channel at about 22 kHz (mixed here a
 * chunk at a time, then moved, not copied: a song decoded to play from takes 100 MB or more), and it is closed once
 * it has nothing to do, which frees its memory at once (left to itself it kept several songs' worth).
 */
async function analyze(channels, sampleRate) {
  const step = Math.max(1, Math.floor(sampleRate / 22050));
  const n = Math.floor(channels[0].length / step);
  const x = new Float32Array(n);
  for (let i = 0; i < n; i += MIX_CHUNK) {
    const end = Math.min(n, i + MIX_CHUNK);
    x.set(mixDown(channels.map((c) => c.subarray(i * step, end * step)), step), i);
    if (end < n) await new Promise((r) => setTimeout(r));
  }
  if (!worker) {
    const w = (worker = new Worker(new URL('./waveWorker.js', import.meta.url), { type: 'module' }));
    const close = () => {
      w.terminate();
      if (worker === w) worker = null;
    };
    w.onmessage = ({ data }) => {
      const job = waiting.get(data.id);
      waiting.delete(data.id);
      if (!waiting.size) close();
      if (data.error) job?.reject(new Error(data.error));
      else job?.resolve(data.wave);
    };
    // it failed (out of memory, or would not load): its songs show "failed" instead of loading for ever
    w.onerror = () => {
      close();
      const failed = [...waiting.values()];
      waiting.clear();
      for (const job of failed) job.reject(new Error('waveform worker failed'));
    };
  }
  return new Promise((resolve, reject) => {
    const id = ++jobs;
    waiting.set(id, { resolve, reject });
    worker.postMessage({ id, x, sampleRate: sampleRate / step }, [x.buffer]);
  });
}

/** Start working out the waveform of `src` (once its length is known: long mixes are decoded at a lower rate). */
function load(src) {
  if (cache.has(src)) {
    const hit = cache.get(src);
    cache.delete(src); // most recently used last
    cache.set(src, hit);
    return;
  }
  const duration = player.duration;
  if (!duration) return; // update() runs again once the player knows it
  if (duration > TOO_LONG) {
    cache.set(src, { error: _('wave.tooLong') });
    return;
  }
  cache.set(src, { loading: true });
  while (cache.size > CACHE) cache.delete(cache.keys().next().value);
  // A song no longer in the player by the time its samples are there is not worked out (it is again if it comes
  // back): holding ↓ through a list while playing queued every song passed, and the one stopped on waited behind them.
  const gone = () => player.current?.src !== src;
  (async () => {
    // the player's copy, decoded whole to play from; else (a long song, or no Web Audio) one of our own, at a lower rate
    let buf = await player.samples(src);
    if (!buf) {
      if (gone()) return null;
      const res = await fetch(src);
      if (!res.ok) throw new Error(String(res.status));
      const bytes = await res.arrayBuffer();
      const ctx = new OfflineAudioContext(1, 1, duration > LONG ? 8000 : 22050);
      buf = await ctx.decodeAudioData(bytes);
    }
    if (gone()) return null;
    const channels = Array.from({ length: Math.min(2, buf.numberOfChannels) }, (_x, i) => buf.getChannelData(i));
    return analyze(channels, buf.sampleRate);
  })().then(
    (wave) => {
      if (!wave) {
        if (cache.get(src)?.loading) cache.delete(src);
      } else if (cache.has(src)) cache.set(src, { wave });
      redraw();
    },
    () => {
      if (cache.has(src)) cache.set(src, { error: _('wave.failed') });
      redraw();
    },
  );
}

// ---------- time ----------
/**
 * The song's position for drawing: the player's own, never run on with the clock. It moves on every frame already;
 * on the <audio> element WebKit holds it still for about 0.3 s soon after a jump, and running on with the clock in
 * that pause drew the waveform ahead, then it jumped back (the player avoids that pause: see player.js).
 */
function nowTime() {
  if (scrub) return scrub.t; // the overview is pressed: draw the spot chosen, the song goes there when let go
  return player.time;
}

const span = () => ZOOMS[zoom];
/** The zoomed view's seconds per CSS px. */
const secPerPx = () => span() / main.clientWidth;
/** The time at CSS x of the zoomed view (the playhead is in the middle). */
const timeAt = (x, t = nowTime()) => t + (x - main.clientWidth / 2) * secPerPx();
const duration = (wave) => player.duration || wave?.duration || 0;

// ---------- drawing ----------
function redraw() {
  if (!raf && panel && !panel.hidden) raf = requestAnimationFrame(frame);
}

function frame() {
  raf = 0;
  if (panel.hidden) return;
  const cur = player.current;
  const entry = cur ? cache.get(cur.src) : null;
  const wave = entry?.wave ?? null;
  statusEl.textContent = !cur ? '' : entry?.error ?? (wave ? '' : _('wave.loading'));
  statusEl.hidden = !statusEl.textContent;
  statusEl.classList.toggle('is-loading', !!cur && !wave && !entry?.error); // a spinner (app.css)
  const t = nowTime();
  let cues = cueOverlay();
  if (cues && markerDrag?.preview && markerDrag.song === cues.id) cues = { ...cues, grid: markerDrag.preview, gridPending: true };
  if (bpmEl && cues?.grid && pickedMarker(cues) == null) bpmEl.textContent = _('grid.bpm', { bpm: gridBpm(cues.grid, t + cues.shift).toFixed(2) });
  drawMain(wave, t, cues);
  drawOverview(wave, t, cues, cur?.src);
  if (player.playing || drag) raf = requestAnimationFrame(frame);
}

const OUTLINE = 0.7; // the peak's outline, as a part of the core's brightness (half was a dark, blurry fringe)
const COLOR_SPREAD = 2; // px each side: a column takes its neighbours' average color, so colors do not flicker as stripes
let cols = null; // per pixel column, reused between frames: { w, peak, rms, rgb, ok }

/**
 * Paint the background and waveform columns into `img` (an ImageData the canvas's size) and put it on `ctx`:
 * col(x) gives the waveColumn of pixel column x, or null. The outline is the peak, the bright core the loudness.
 */
function paintColumns(ctx, img, col) {
  const w = img.width;
  const hgt = img.height;
  const px = new Uint32Array(img.data.buffer);
  px.fill(BG_PX);
  if (cols?.w !== w) cols = { w, peak: new Float32Array(w), rms: new Float32Array(w), rgb: new Float32Array(w * 3), ok: new Uint8Array(w) };
  const { peak, rms, rgb, ok } = cols;
  for (let x = 0; x < w; x++) {
    const c = col(x);
    ok[x] = c && c.peak > 0 ? 1 : 0;
    if (!ok[x]) continue;
    peak[x] = c.peak;
    rms[x] = c.rms;
    const [r, g, b] = waveColor(c);
    rgb[x * 3] = r;
    rgb[x * 3 + 1] = g;
    rgb[x * 3 + 2] = b;
  }
  const mid = hgt / 2;
  const reach = mid - 1;
  const pack = (r, g, b) => (255 << 24) | (Math.round(b) << 16) | (Math.round(g) << 8) | Math.round(r);
  for (let x = 0; x < w; x++) {
    if (!ok[x]) continue;
    let r = 0;
    let g = 0;
    let b = 0;
    let k = 0;
    for (let j = Math.max(0, x - COLOR_SPREAD); j <= Math.min(w - 1, x + COLOR_SPREAD); j++) {
      if (!ok[j]) continue;
      r += rgb[j * 3];
      g += rgb[j * 3 + 1];
      b += rgb[j * 3 + 2];
      k++;
    }
    r /= k;
    g /= k;
    b /= k;
    const outer = pack(r * OUTLINE, g * OUTLINE, b * OUTLINE);
    const inner = pack(r, g, b);
    const hp = Math.max(1, Math.round(peak[x] * reach));
    const hr = Math.min(hp, Math.round(Math.min(1, rms[x] * 1.6) * reach));
    const top = Math.max(0, Math.round(mid - hp));
    const bottom = Math.min(hgt - 1, Math.round(mid + hp));
    for (let y = top; y <= bottom; y++) px[y * w + x] = Math.abs(y - mid) <= hr ? inner : outer;
  }
  ctx.putImageData(img, 0, 0);
}

function drawMain(wave, t, cues) {
  const ctx = main.getContext('2d');
  const W = main.width;
  const H = main.height;
  const dpr = W / Math.max(1, main.clientWidth);
  const sec = span();
  const t0 = t - sec / 2;
  const perPx = sec / W;
  const end = duration(wave);
  if (wave) {
    if (mainImg?.width !== W || mainImg?.height !== H) mainImg = ctx.createImageData(W, H);
    paintColumns(ctx, mainImg, (x) => (t0 + x * perPx < end ? waveColumn(wave, t0 + x * perPx, t0 + (x + 1) * perPx) : null));
  } else {
    ctx.fillStyle = BG;
    ctx.fillRect(0, 0, W, H);
  }
  const xOf = (s) => (s - t0) / perPx;

  // Serato's beatgrid: a tick each beat, a line each bar, a stronger line and the bar number every 8 bars (or
  // more often when there is room). Grid and cues are in Serato's time, `shift` behind the player's.
  const shift = cues?.shift ?? 0;
  const beats = gridBeats(cues?.grid, t0 + shift, t0 + sec + shift).map((b) => ({ ...b, t: b.t - shift }));
  const editing = gridMode && !!cues?.grid && !store.gridBlocked(cues.id);
  const markerXs = editing ? cues.grid.map((m) => xOf(m.pos - shift)) : [];
  if (beats.length) {
    const beatPx = (beats.length > 1 ? beats[1].t - beats[0].t : 0.5) / perPx / dpr; // CSS px
    const barPx = beatPx * 4;
    const every = [1, 2, 4, 8, 16, 32].find((k) => k * barPx >= 34) ?? 64;
    ctx.font = `${10 * dpr}px -apple-system, BlinkMacSystemFont, sans-serif`;
    ctx.textBaseline = 'bottom';
    // A grid moved in the plan (not in Serato yet) is drawn amber; while editing, every beat gets a line.
    const rgb = cues.gridPending ? '255,184,64' : '255,255,255';
    for (const { t: bt, n } of beats) {
      const x = Math.round(xOf(bt)) + 0.5;
      const bar = n % 4 === 0;
      const phrase = n % 32 === 0;
      if (bar || beatPx >= 8 || (gridMode && beatPx >= 3)) {
        ctx.fillStyle = `rgba(${rgb},${phrase ? 0.55 : bar ? 0.32 : gridMode ? 0.22 : 0.14})`;
        ctx.fillRect(x - 0.5, 0, Math.max(1, Math.round(dpr * (phrase ? 1.5 : 1))), H);
      }
      const tick = (bar ? 9 : 5) * dpr;
      ctx.fillStyle = `rgba(${rgb},${bar ? 0.9 : 0.55})`;
      ctx.fillRect(x - 0.5, 0, Math.max(1, Math.round(dpr)), tick);
      ctx.fillRect(x - 0.5, H - tick, Math.max(1, Math.round(dpr)), tick);
      const barNo = Math.floor(n / 4) + 1;
      if (bar && barNo >= 1 && (barNo - 1) % every === 0) {
        ctx.fillStyle = `rgba(${rgb},0.75)`;
        const onMarker = markerXs.some((mx) => Math.abs(mx - x) < 2 * dpr); // its handle is there
        ctx.fillText(String(barNo), x + (onMarker ? 10 : 3) * dpr, H - 2 * dpr);
      }
    }
  }

  // Bar markers while GRID is on: a strong line and a numbered handle at the bottom (drag it, click to pick it).
  handles = [];
  if (editing) {
    const sel = pickedMarker(cues);
    const hw = 7 * dpr;
    const hh = 13 * dpr;
    ctx.font = `600 ${9 * dpr}px -apple-system, BlinkMacSystemFont, sans-serif`;
    ctx.textBaseline = 'middle';
    ctx.textAlign = 'center';
    markerXs.forEach((x, i) => {
      if (x < -hw || x > W + hw) return;
      const color = i === sel ? MARKER_PICKED : cues.gridPending ? 'rgb(255,184,64)' : 'rgb(235,235,235)';
      ctx.fillStyle = color;
      ctx.fillRect(Math.round(x - dpr), 0, Math.max(2, Math.round(2 * dpr)), H);
      ctx.beginPath();
      ctx.moveTo(x - hw, H);
      ctx.lineTo(x + hw, H);
      ctx.lineTo(x + hw, H - hh);
      ctx.lineTo(x, H - hh - 5 * dpr);
      ctx.lineTo(x - hw, H - hh);
      ctx.fill();
      ctx.fillStyle = '#0b0d11';
      ctx.fillText(String(i + 1), x, H - hh / 2);
      handles.push({ i, x0: (x - hw) / dpr - 2, x1: (x + hw) / dpr + 2, y0: (H - hh - 5 * dpr) / dpr - 4 });
    });
    ctx.textAlign = 'start';
  }

  // hot cues: a line in the cue's color and a flag with its number (and name) at the top
  flags = [];
  ctx.font = `600 ${10 * dpr}px -apple-system, BlinkMacSystemFont, sans-serif`;
  ctx.textBaseline = 'middle';
  for (const cue of cues?.cues ?? []) {
    const x = xOf(cue.ms / 1000 - shift);
    const label = cue.name ? `${cue.slot + 1} ${cue.name.length > 18 ? `${cue.name.slice(0, 17)}…` : cue.name}` : String(cue.slot + 1);
    const fw = ctx.measureText(label).width + 8 * dpr;
    const fh = 14 * dpr;
    if (x + fw < 0 || x > W) continue;
    const color = cssColor(cue.color);
    ctx.fillStyle = color;
    if (cue.pending) {
      ctx.save();
      ctx.strokeStyle = color;
      ctx.lineWidth = 2 * dpr;
      ctx.setLineDash([4 * dpr, 3 * dpr]);
      ctx.beginPath();
      ctx.moveTo(x, fh);
      ctx.lineTo(x, H);
      ctx.stroke();
      ctx.restore();
    } else ctx.fillRect(Math.round(x - dpr), fh, Math.round(2 * dpr), H - fh);
    ctx.fillRect(Math.round(x - dpr), 0, fw, fh);
    if (cue.pending) {
      ctx.save();
      ctx.strokeStyle = '#fff';
      ctx.lineWidth = dpr;
      ctx.setLineDash([3 * dpr, 2 * dpr]);
      ctx.strokeRect(Math.round(x - dpr) + dpr / 2, dpr / 2, fw - dpr, fh - dpr);
      ctx.restore();
    }
    ctx.fillStyle = '#fff';
    ctx.fillText(label, x + 3 * dpr, fh / 2 + 0.5);
    flags.push({ slot: cue.slot, x0: (x - dpr) / dpr, x1: (x - dpr + fw) / dpr, y1: fh / dpr });
  }

  // the playhead
  const cx = Math.round(W / 2);
  ctx.fillStyle = '#fff';
  ctx.fillRect(cx - Math.round(dpr), 0, Math.max(2, Math.round(2 * dpr)), H);
  ctx.beginPath();
  ctx.moveTo(cx - 5 * dpr, 0);
  ctx.lineTo(cx + 5 * dpr, 0);
  ctx.lineTo(cx, 6 * dpr);
  ctx.moveTo(cx - 5 * dpr, H);
  ctx.lineTo(cx + 5 * dpr, H);
  ctx.lineTo(cx, H - 6 * dpr);
  ctx.fill();
}

function drawOverview(wave, t, cues, key) {
  const ctx = overview.getContext('2d');
  const W = overview.width;
  const H = overview.height;
  const dpr = W / Math.max(1, overview.clientWidth);
  const d = duration(wave);
  ctx.fillStyle = BG;
  ctx.fillRect(0, 0, W, H);
  if (wave && d) {
    if (!overviewImg || overviewImg.key !== key || overviewImg.w !== W || overviewImg.h !== H || overviewImg.wave !== wave) {
      const canvas = document.createElement('canvas');
      canvas.width = W;
      canvas.height = H;
      const c2 = canvas.getContext('2d');
      paintColumns(c2, c2.createImageData(W, H), (x) => waveColumn(wave, (x / W) * d, ((x + 1) / W) * d));
      overviewImg = { key, w: W, h: H, wave, canvas };
    }
    ctx.drawImage(overviewImg.canvas, 0, 0);
  }
  if (!d) return;
  const xOf = (s) => (s / d) * W;
  // the part already played is dimmed; the part the zoomed view shows is framed
  ctx.fillStyle = 'rgba(11,13,17,0.55)';
  ctx.fillRect(0, 0, xOf(t), H);
  const sec = span();
  ctx.strokeStyle = 'rgba(255,255,255,0.45)';
  ctx.lineWidth = dpr;
  ctx.strokeRect(xOf(t - sec / 2), dpr / 2, Math.max(2 * dpr, xOf(sec)), H - dpr);
  for (const cue of cues?.cues ?? []) {
    const x = Math.round(xOf(cue.ms / 1000 - (cues.shift ?? 0)));
    ctx.fillStyle = cssColor(cue.color);
    ctx.fillRect(x - Math.round(dpr / 2), 0, Math.max(1, Math.round(dpr)), H);
    ctx.fillRect(x - Math.round(dpr / 2), 0, 7 * dpr, 7 * dpr);
  }
  if (gridMode && cues?.grid && !store.gridBlocked(cues.id)) {
    const sel = pickedMarker(cues);
    cues.grid.forEach((m, i) => {
      const x = Math.round(xOf(m.pos - (cues.shift ?? 0)));
      ctx.fillStyle = i === sel ? MARKER_PICKED : cues.gridPending ? 'rgb(255,184,64)' : 'rgba(235,235,235,0.9)';
      ctx.beginPath();
      ctx.moveTo(x - 4 * dpr, H);
      ctx.lineTo(x + 4 * dpr, H);
      ctx.lineTo(x, H - 6 * dpr);
      ctx.fill();
    });
  }
  ctx.fillStyle = '#fff';
  ctx.fillRect(Math.round(xOf(t)) - Math.round(dpr / 2), 0, Math.max(1, Math.round(1.5 * dpr)), H);
}

// ---------- mouse ----------
/**
 * Sideways scrolling on the zoomed view moves the song like a drag: a playing song is held (seeking it while it
 * played, on every wheel event, made it stutter) and plays on WHEEL_RESUME_MS after the last event, unless the user
 * stopped it or something else played or changed the song meanwhile (a hot cue, another song).
 */
function holdForWheel() {
  if (!player.hold()) return;
  clearTimeout(wheelTimer);
  wheelTimer = setTimeout(() => {
    wheelTimer = 0;
    player.release();
    redraw();
  }, WHEEL_RESUME_MS);
}

/**
 * The overview: press or drag to choose a spot, and the song goes there once, when let go. Seeking on every move
 * made playback stutter and jump around; while dragging, the song is paused (as when the zoomed view is dragged)
 * and only the picture moves, and it plays on from the new spot if it was playing.
 */
function bindOverview() {
  const timeOf = (e) => {
    const d = duration(cache.get(player.current?.src)?.wave);
    const r = overview.getBoundingClientRect();
    return d ? Math.min(d, Math.max(0, ((e.clientX - r.left) / r.width) * d)) : null;
  };
  overview.addEventListener('pointerdown', (e) => {
    if (e.button !== 0 || !player.current) return;
    const t = timeOf(e);
    if (t == null) return;
    overview.setPointerCapture(e.pointerId);
    scrub = { t, x: e.clientX, moved: false, key: player.current.key };
    redraw();
  });
  overview.addEventListener('pointermove', (e) => {
    if (!scrub || !overview.hasPointerCapture(e.pointerId)) return;
    if (!scrub.moved && Math.abs(e.clientX - scrub.x) < 3) return; // a click, not a drag
    if (!scrub.moved) {
      scrub.moved = true;
      player.hold();
    }
    scrub.t = timeOf(e) ?? scrub.t;
    redraw();
  });
  const end = () => {
    if (!scrub) return;
    const s = scrub;
    scrub = null;
    if (player.current?.key === s.key) player.setTime(s.t); // not if another song came meanwhile
    if (s.moved) player.release();
    redraw();
  };
  overview.addEventListener('pointerup', end);
  overview.addEventListener('pointercancel', end);
}

function flagAt(x, y) {
  return flags.findLast((f) => x >= f.x0 && x <= f.x1 && y <= f.y1) ?? null;
}

/** The bar marker whose handle is at (x, y), CSS px of the zoomed view: the nearest one there, or null. */
function handleAt(x, y) {
  let best = null;
  for (const hd of handles) {
    if (x < hd.x0 || x > hd.x1 || y < hd.y0) continue;
    const d = Math.abs(x - (hd.x0 + hd.x1) / 2);
    if (!best || d < best.d) best = { i: hd.i, d };
  }
  return best?.i ?? null;
}

function bindMain() {
  const local = (e) => {
    const r = main.getBoundingClientRect();
    return { x: e.clientX - r.left, y: e.clientY - r.top };
  };
  main.addEventListener('pointerdown', (e) => {
    if (e.button !== 0 || !player.current) return;
    const { x, y } = local(e);
    const marker = handleAt(x, y);
    const cues = cueOverlay();
    main.setPointerCapture(e.pointerId);
    if (marker != null && cues?.grid?.[marker]) {
      // a bar marker's handle: drag it (the playhead stays), or click to pick it
      markerDrag = { song: cues.id, i: marker, x: e.clientX, pos: cues.grid[marker].pos, moved: false, preview: null };
      return;
    }
    const flag = flagAt(x, y);
    drag = { x: e.clientX, t: player.time, from: 0, moved: false, flag, at: x };
  });
  main.addEventListener('pointermove', (e) => {
    if (markerDrag) {
      const dx = e.clientX - markerDrag.x;
      if (!markerDrag.moved && Math.abs(dx) < 3) return;
      markerDrag.moved = true;
      const cues = cueOverlay();
      if (cues?.id !== markerDrag.song) return;
      // drawn from a preview while dragging; the plan gets the move when the handle is let go
      markerDrag.preview = moveGridMarker(cues.grid, markerDrag.i, markerDrag.pos + dx * secPerPx()) ?? markerDrag.preview;
      redraw();
      return;
    }
    if (!drag) {
      const { x, y } = local(e);
      main.style.cursor = handleAt(x, y) != null ? 'ew-resize' : flagAt(x, y) ? 'pointer' : 'grab';
      return;
    }
    const dx = e.clientX - drag.x;
    if (!drag.moved && Math.abs(dx) < 3) return;
    if (!drag.moved) {
      drag.moved = true;
      player.hold(); // move silently, like a paused deck; it plays on when let go
      main.style.cursor = 'grabbing';
      // From where the song is now, not where it was when pressed: it played on while the hand rested, and the
      // picture jumped back by that much as the drag began. (A click still uses the time it was pressed at.)
      drag.from = player.time + dx * secPerPx();
    }
    player.setTime(drag.from - dx * secPerPx());
    redraw();
  });
  const end = (e) => {
    if (markerDrag) {
      const md = markerDrag;
      markerDrag = null;
      if (e.type === 'pointerup') {
        if (!md.moved) pick(md.song, md.i);
        else if (md.preview) {
          store.moveGridMarker(md.song, md.i, md.preview[md.i].pos);
          pick(md.song, md.i);
        }
      }
      renderGridTools();
      redraw();
      return;
    }
    if (!drag) return;
    const d = drag;
    drag = null;
    main.style.cursor = 'grab';
    if (e.type === 'pointerup' && !d.moved) {
      // a click: a cue flag plays from the cue; elsewhere the spot clicked comes to the playhead
      const cues = cueOverlay();
      const cue = d.flag && cues?.cues.find((c) => c.slot === d.flag.slot);
      if (cue) player.playFrom(Math.max(0, cue.ms / 1000 - cues.shift));
      else player.setTime(timeAt(d.at, d.t));
    } else if (d.moved) player.release();
    redraw();
  };
  main.addEventListener('pointerup', end);
  main.addEventListener('pointercancel', end);
  main.addEventListener('contextmenu', (e) => {
    const { x, y } = local(e);
    const flag = flagAt(x, y);
    const cues = cueOverlay();
    if (flag && cues) cueMenu(e, cues.id, flag.slot);
    else cueMenuAt(e, Math.max(0, timeAt(x)), gridItems(cues, timeAt(x)));
  });
  // Sideways (two fingers, or ⇧ + wheel): move through the song. Up and down, or pinch: zoom.
  let zoomAcc = 0;
  main.addEventListener(
    'wheel',
    (e) => {
      if (!player.current) return;
      e.preventDefault();
      const unit = e.deltaMode === 1 ? 16 : 1; // lines → px
      const dx = (e.shiftKey && !e.deltaX ? e.deltaY : e.deltaX) * unit;
      const dy = e.shiftKey && !e.deltaX ? 0 : e.deltaY * unit;
      if (!e.ctrlKey && Math.abs(dx) > Math.abs(dy)) {
        holdForWheel();
        player.setTime(player.time + dx * secPerPx());
      } else {
        zoomAcc += dy * (e.ctrlKey ? 4 : 1);
        if (Math.abs(zoomAcc) >= 60) {
          setZoom(zoom + Math.sign(zoomAcc));
          zoomAcc = 0;
        }
      }
      redraw();
    },
    { passive: false },
  );
}

// ---------- the beatgrid ----------
const NUDGE_MS = 1;
const NUDGE_BIG_MS = 10;
const MARKER_PICKED = '#4cc2ff';

/** The song's state for the grid tools: { id, cues, why } (why: why its grid cannot be moved), or null. */
function gridSong() {
  const cues = cueOverlay();
  return cues ? { id: cues.id, cues, why: store.gridBlocked(cues.id) } : null;
}

/** The bar marker picked for the song's grid, or null (the whole grid). Forgotten when the song changes or its grid
 * gets more or fewer markers (an undo, say), since the numbers then point at other markers. */
function pickedMarker(cues) {
  if (!picked || !cues?.grid || picked.song !== cues.id || picked.n !== cues.grid.length) return null;
  return picked.i;
}
function pick(song, i) {
  const n = store.gridOf(song)?.length ?? 0;
  picked = i == null || i >= n ? null : { song, i, n };
  renderGridTools();
  redraw();
}

/** Where a bar would start for a spot heard at `sec` in the player: that spot (Serato's time), or the nearest beat
 * while snapping, which keeps every beat where it is and only changes where the bars are counted from. */
function downbeatAt(song, sec) {
  const t = sec + song.cues.shift;
  return snapping(song.id) ? (nearestBeat(t, song.cues.grid) ?? t) : t;
}

/** Add a bar marker at the bar start nearest to `sec` (the player's time) and pick it. */
function addMarker(song, sec) {
  const at = store.addGridMarker(song.id, sec + song.cues.shift);
  if (at != null) pick(song.id, at);
}

/** Menu items for the waveform's right-click at `sec` (the player's time): make a bar start there, add a marker. */
function gridItems(cues, sec) {
  if (!cues?.grid || store.gridBlocked(cues.id)) return [];
  const song = { id: cues.id, cues };
  const at = Math.max(0, sec);
  return [
    { label: _('grid.downbeatHere'), disabled: cues.grid.length !== 1, action: () => store.setDownbeat(cues.id, downbeatAt(song, at)) },
    { label: _('grid.markerAddHere'), action: () => addMarker(song, at) },
  ];
}

/** ⌥← / ⌥→ (⇧: 10 ms) move the picked bar marker, or the whole beatgrid, while the GRID tools are open. True when
 * the key was used. */
export function gridKey(e) {
  if (!gridMode || panel?.hidden || !e.altKey || e.metaKey || e.ctrlKey || (e.code !== 'ArrowLeft' && e.code !== 'ArrowRight')) return false;
  const song = gridSong();
  if (!song || song.why) return false;
  nudge(song, (e.code === 'ArrowLeft' ? -1 : 1) * (e.shiftKey ? NUDGE_BIG_MS : NUDGE_MS));
  return true;
}

function nudge(song, ms) {
  const i = pickedMarker(song.cues);
  if (i == null) store.nudgeGrid(song.id, ms);
  else store.nudgeGridMarker(song.id, i, ms);
}

/** Pick the bar marker before (dir -1) or after (1) the picked one, or the playhead, and bring the playhead to it. */
function stepMarker(song, dir) {
  const { grid, shift } = song.cues;
  const cur = pickedMarker(song.cues);
  const t = player.time + shift;
  let i;
  if (cur != null) i = cur + dir;
  else if (dir > 0) i = grid.findIndex((m) => m.pos > t + 0.001);
  else i = grid.findLastIndex((m) => m.pos < t - 0.001);
  if (i < 0 || i >= grid.length) return;
  pick(song.id, i);
  player.setTime(Math.max(0, grid[i].pos - shift));
}

/**
 * The toolbar's tempo, a button: clicked, it becomes a box to type the tempo of the stretch at `at()` (Serato's
 * time) in, with that stretch's tempo to start from. Enter or leaving the box sets it, Esc does not.
 */
function tempoField(song, at, label, title) {
  const { grid, fileGrid } = song.cues;
  const pending = (() => {
    const i = gridStretch(grid, at());
    const was = fileGrid?.[Math.min(i, fileGrid.length - 1)];
    return fileGrid?.length === grid.length && Math.abs(gridBpm(grid, grid[i].pos) - gridBpm(fileGrid, was.pos)) >= 0.005;
  })();
  const el = h('button', { class: `wave-grid-bpm wave-grid-tempo ${pending ? 'is-pending' : ''}`, title, onmousedown: (e) => e.preventDefault(), onclick: () => editTempo(song, at(), el) }, label);
  return el;
}

function editTempo(song, sec, el) {
  const now = gridBpm(song.cues.grid, sec);
  const input = h('input', { class: 'input input-sm wave-grid-tempo-input', type: 'text', inputmode: 'decimal', spellcheck: false, value: now.toFixed(2), 'aria-label': _('grid.tempoHint') });
  if (bpmEl === el) bpmEl = null; // not updated with the playhead while typing
  el.replaceWith(input);
  input.focus();
  input.select();
  let done = false;
  const finish = (save) => {
    if (done) return;
    done = true;
    if (save) {
      const bpm = Number(input.value.trim().replace(',', '.'));
      if (input.value.trim() === '' || Math.abs(bpm - now) < 0.005) {
        // unchanged
      } else if (!Number.isFinite(bpm) || bpm < 20 || bpm > 400) toast(_('grid.tempoRange'), { tone: 'danger' });
      else if (!store.setGridTempo(song.id, sec, bpm)) toast(_('grid.tempoNo'), { tone: 'danger' });
    }
    renderGridTools();
  };
  input.addEventListener('keydown', (e) => {
    if (e.key === 'Enter') finish(true);
    else if (e.key === 'Escape') {
      e.stopPropagation(); // only the box closes
      finish(false);
    }
  });
  input.addEventListener('blur', () => finish(true));
}

function renderGridTools() {
  if (!gridTools) return;
  bpmEl = null;
  const song = gridMode && !panel.hidden ? gridSong() : null;
  gridTools.hidden = !song;
  if (!song) return clear(gridTools);
  const keep = { onmousedown: (e) => e.preventDefault() }; // keep the keyboard focus (the list's shortcuts)
  if (song.why) return clear(gridTools, h('span', { class: 'wave-grid-why' }, song.why));
  const { grid, fileGrid, gridPending, shift } = song.cues;
  const sel = pickedMarker(song.cues);
  const btn = (label, title, onclick, more = {}) => h('button', { ...keep, class: `wave-grid-btn ${more.text ? 'wave-grid-text' : ''}`, title, disabled: !!more.disabled, onclick }, label);
  const nudgeBtn = (dir, label, key) =>
    btn(label, _(sel == null ? (dir < 0 ? 'grid.earlier' : 'grid.later') : dir < 0 ? 'grid.markerEarlier' : 'grid.markerLater', { ms: NUDGE_MS, big: NUDGE_BIG_MS, key }), (e) =>
      nudge(song, dir * (e.shiftKey ? NUDGE_BIG_MS : NUDGE_MS)),
    );
  const steps =
    grid.length > 1
      ? [btn('‹', _('grid.prevMarker'), () => stepMarker(song, -1)), btn('›', _('grid.nextMarker'), () => stepMarker(song, 1))]
      : [];
  let what;
  let tempo;
  let place;
  if (sel == null) {
    // the whole grid: how far it has moved, the tempo at the playhead, and make a bar start here
    // a one-marker grid whose tempo was typed has still only moved by its marker
    const offset = grid.length === 1 && fileGrid?.length === 1 ? Math.round((grid[0].pos - fileGrid[0].pos) * 10000) / 10 : gridShiftMs(grid, fileGrid);
    what = h(
      'span',
      { class: `wave-grid-offset ${gridPending ? 'is-pending' : ''}`, title: _(gridPending ? (offset == null ? 'grid.markersPending' : 'grid.offsetPending') : 'grid.offsetNone') + ' · ' + _('grid.wholeHint') },
      offset == null ? _n(grid.length, 'grid.markersShort') : offset ? _('grid.offset', { ms: `${offset > 0 ? '+' : '−'}${Math.abs(offset).toFixed(1)}` }) : _('grid.offsetZero'),
    );
    tempo = bpmEl = tempoField(song, () => player.time + shift, _('grid.bpm', { bpm: gridBpm(grid, player.time + shift).toFixed(2) }), _('grid.tempoHint'));
    place = btn(_('grid.downbeat'), grid.length !== 1 ? _('grid.downbeatTempoChanges') : _(snapping(song.id) ? 'grid.downbeatSnap' : 'grid.downbeatExact'), () => store.setDownbeat(song.id, downbeatAt(song, player.time)), {
      text: true,
      disabled: grid.length !== 1,
    });
  } else {
    // one bar marker: which, the tempo on both sides of it, and move it to the playhead
    const m = grid[sel];
    what = h(
      'button',
      { ...keep, class: 'wave-grid-btn wave-grid-text wave-grid-picked', title: _('grid.markerUnpick'), onclick: () => pick(song.id, null) },
      _('grid.marker', { i: sel + 1, n: grid.length }),
      ' ✕',
    );
    const after = gridBpm(grid, m.pos).toFixed(2);
    const before = sel > 0 ? gridBpm(grid, m.pos - 1e-6).toFixed(2) : null;
    tempo = tempoField(song, () => m.pos, before ? _('grid.markerBpm', { from: before, to: after }) : _('grid.bpm', { bpm: after }), `${_('grid.markerBpmHint')} · ${_('grid.tempoMarkerHint')}`);
    const toPlayhead = () => {
      const pos = player.time + shift;
      if (moveGridMarker(grid, sel, pos)) store.moveGridMarker(song.id, sel, pos);
      else toast(_('grid.markerHereNo'), { tone: 'danger' });
    };
    place = btn(_('grid.markerHere'), _('grid.markerHereHint'), toPlayhead, { text: true });
  }
  clear(
    gridTools,
    nudgeBtn(-1, '◀', '⌥←'),
    nudgeBtn(1, '▶', '⌥→'),
    ...steps,
    what,
    tempo,
    place,
    btn(_('grid.markerAdd'), _('grid.markerAddHint'), () => addMarker(song, player.time), { text: true }),
    sel != null
      ? btn(
          _('grid.markerRemove'),
          _(grid.length > 1 ? 'grid.markerRemoveHint' : 'grid.markerRemoveOnly'),
          () => {
            if (store.removeGridMarker(song.id, sel)) pick(song.id, null);
          },
          { text: true, disabled: grid.length < 2 },
        )
      : null,
    gridPending ? btn(_('grid.revert'), _('grid.revertHint'), () => store.revertGrid(song.id), { text: true }) : null,
  );
}
