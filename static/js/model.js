import { _, _n } from './i18n.js';
// Pure data logic: snapshot + staged plan -> effective library, plus analysis helpers.

export function buildBase(lib) {
  const tracks = new Map(lib.tracks.map((t) => [t.id, t]));
  const crates = new Map(lib.crates.map((c) => [c.id, { ...c }]));
  const members = new Map();
  for (const id of crates.keys()) members.set(id, []);
  for (const [c, a] of lib.memberships) members.get(c)?.push(a);
  const baseCratesOf = new Map();
  for (const [c, list] of members) for (const a of list) push(baseCratesOf, a, c);
  return { rootId: lib.rootId, tracks, crates, members, baseCratesOf, snapshot: lib.snapshot };
}

function push(map, key, value) {
  const list = map.get(key);
  if (list) list.push(value);
  else map.set(key, [value]);
}

const sameName = (a, b) => a.localeCompare(b, undefined, { sensitivity: 'accent' }) === 0;

/** A file on another drive than the Mac's own: Apply to Serato only writes the local drive's library. */
export const onOtherDrive = (path) => /^\/Volumes\//.test(path || '');

// Plan ops that Apply to Serato can write (see serato_crates/apply.py).
export const APPLY_SUPPORTED = new Set(['createCrate', 'renameCrate', 'moveCrate', 'deleteCrate', 'mergeCrate', 'add', 'remove', 'relocate', 'removeTrack', 'importTrack', 'setTag', 'setColor', 'setCue', 'setGrid']);
/**
 * The plan's changes after an apply: what Apply does not support stays. So do the hot cue and beatgrid edits of
 * songs whose file was not written (notWritten: [{ asset }]), since they live only in the file: the database
 * has nothing of them, unlike genres, comments and colors.
 */
export function changesAfterApply(changes, notWritten = []) {
  const unwritten = new Set(notWritten.map((r) => String(r.asset)));
  const keep = (o) => !APPLY_SUPPORTED.has(o.type) || ((o.type === 'setCue' || o.type === 'setGrid') && unwritten.has(String(o.asset)));
  return changes.map((ch) => ({ ...ch, ops: ch.ops.filter(keep) })).filter((ch) => ch.ops.length);
}

// ---------- Track colors (setColor) ----------
/**
 * Serato's track color picker, in its order: the value stored for each color and a name. Serato's library
 * column shows each one darker (shownColor). White shows like no color there, so Cratify counts it as none.
 */
export const PALETTE = [
  [0xff99ff, 'colors.magenta'],
  [0xff99dd, 'colors.pink'],
  [0xff99bb, 'colors.rose'],
  [0xff9999, 'colors.red'],
  [0xffbb99, 'colors.coral'],
  [0xffdd99, 'colors.orange'],
  [0xffff99, 'colors.yellow'],
  [0xddff99, 'colors.lime'],
  [0xbbff99, 'colors.chartreuse'],
  [0x99ff99, 'colors.green'],
  [0x99ffbb, 'colors.spring'],
  [0x99ffdd, 'colors.mint'],
  [0x99ffff, 'colors.cyan'],
  [0x99ddff, 'colors.sky'],
  [0x99bbff, 'colors.azure'],
  [0x9999ff, 'colors.blue'],
  [0xbb99ff, 'colors.violet'],
  [0xdd99ff, 'colors.purple'],
  [0xbbbbbb, 'colors.grey'],
];
const COLOR_NAMES = new Map(PALETTE);
// What Apply accepts (apply.py SETTABLE_COLORS): the picker, and white.
const SETTABLE_COLORS = new Set([...COLOR_NAMES.keys(), 0xffffff]);
/** A color as Cratify compares and lists it: null for none (and for white, which Serato shows as none). */
export const colorKey = (v) => (v == null || v === 0xffffff ? null : v);
/** The song's color after the plan (stored value, null = none). */
export function colorOf(eff, t) {
  return eff.colors.has(t.id) ? eff.colors.get(t.id) : (t.color ?? null);
}
/** Whether the plan gives the song another color than Serato shows. */
export function colorChanged(eff, t) {
  return eff.colors.has(t.id) && colorKey(eff.colors.get(t.id)) !== colorKey(t.color);
}
/** "Red", "No color", or "#00FFFF" for a color the picker does not have. */
export function colorLabel(v) {
  const k = colorKey(v);
  if (k == null) return _('colors.none');
  return COLOR_NAMES.has(k) ? _(COLOR_NAMES.get(k)) : `#${k.toString(16).toUpperCase().padStart(6, '0')}`;
}
/** CSS color of a stored value as Serato's picker shows it. */
export const cssColor = (v) => `#${v.toString(16).padStart(6, '0')}`;
/** The place of a color in the picker (for sorting like Serato: no color last). */
export function colorRank(v) {
  const k = colorKey(v);
  if (k == null) return 1000;
  const i = PALETTE.findIndex(([c]) => c === k);
  return i >= 0 ? i : 999;
}

// ---------- Genre and comment (setTag) ----------
export const TAG_FIELDS = ['genre', 'comments']; // song fields the plan can change (Serato's column names)
export const TAG_MAX = 1000; // characters; Apply refuses longer values too (apply.py)
/** A genre or comment as it is written to Serato: one line, without spaces around it (clean_tag in apply.py). */
export const cleanTag = (value) => String(value ?? '').replace(/[\r\n\t\v\f]+/g, ' ').trim();
/** The song's genre or comment after the plan (Serato's value when the plan does not change it). */
export function tagOf(eff, t, field) {
  return eff.tags.get(t.id)?.[field] ?? t[field] ?? '';
}
/** Whether the plan changes this field of the song to something else than Serato has. */
export function tagChanged(eff, t, field) {
  const v = eff.tags.get(t.id)?.[field];
  return v != null && v !== (t[field] ?? '');
}

// ---------- Hot cues (setCue) ----------
// Serato keeps a song's hot cues only in its file; the page reads them from there (/api/cues/<id>) and the plan
// holds edits per slot. Apply writes them into the file (apply.py, filetags.py).
export const CUE_SLOTS = 8; // hot cues 1–8 (slots 0–7)
export const CUE_NAME_MAX = 64; // characters (filetags.CUE_NAME_MAX)
const CUE_MS_MAX = 2 ** 24 - 1;
/** Serato's hot cue colors (stored values) with a name, around the color wheel from red. */
export const CUE_COLORS = [
  [0xcc0000, 'colors.red'],
  [0xcc4400, 'colors.coral'],
  [0xcc8800, 'colors.orange'],
  [0xcccc00, 'colors.yellow'],
  [0x88cc00, 'colors.lime'],
  [0x44cc00, 'colors.chartreuse'],
  [0x00cc00, 'colors.green'],
  [0x00cc44, 'colors.spring'],
  [0x00cc88, 'colors.mint'],
  [0x00cccc, 'colors.cyan'],
  [0x0088cc, 'colors.sky'],
  [0x0044cc, 'colors.azure'],
  [0x0000cc, 'colors.blue'],
  [0x4400cc, 'colors.violet'],
  [0x8800cc, 'colors.purple'],
  [0xcc00cc, 'colors.magenta'],
  [0xcc0088, 'colors.pink'],
  [0xcc0044, 'colors.rose'],
];
const CUE_COLOR_NAMES = new Map(CUE_COLORS);
/** The color Serato gives a new hot cue in each slot. */
export const CUE_DEFAULT_COLORS = [0xcc0000, 0xcc8800, 0x0000cc, 0xcccc00, 0x00cc00, 0xcc00cc, 0x00cccc, 0x8800cc];
/** "Red", or "#123456" for a color Serato's cue picker does not have (written by another program). */
export const cueColorLabel = (v) => (CUE_COLOR_NAMES.has(v) ? _(CUE_COLOR_NAMES.get(v)) : `#${v.toString(16).toUpperCase().padStart(6, '0')}`);
/** A cue as Apply writes it ({ ms, color, name }), or null when it is not one (clean_cue in apply.py). */
export function cleanCue(c) {
  // any 0xRRGGBB: the palette offers Serato's 18 colors, and a cue moved or renamed keeps the one it had
  if (!c || !Number.isInteger(c.ms) || !Number.isInteger(c.color) || c.ms < 0 || c.ms > CUE_MS_MAX || c.color < 0 || c.color > 0xffffff) return null;
  const name = String(c.name ?? '').replace(/[\x00-\x1f\x7f]+/g, ' ').trim();
  return name.length > CUE_NAME_MAX ? null : { ms: c.ms, color: c.color, name };
}
export const sameCue = (a, b) => (a == null || b == null ? a == null && b == null : a.ms === b.ms && a.color === b.color && (a.name || '') === (b.name || ''));
/** A song's hot cues after the plan: slot → { ms, color, name }. fileCues: what its file has ([{ slot, ms, color, name }]). */
export function cuesOf(eff, id, fileCues = []) {
  const out = new Map(fileCues.map(({ slot, ms, color, name }) => [slot, { ms, color, name: name || '' }]));
  for (const [slot, cue] of eff.cues.get(id) || []) {
    if (cue) out.set(slot, cue);
    else out.delete(slot);
  }
  return out;
}
/** "1:23.4" */
export function cueTime(ms) {
  const tenths = Math.round(ms / 100);
  const s = Math.floor(tenths / 10);
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}.${tenths % 10}`;
}
/**
 * The beat of Serato's beatgrid nearest to `sec`, or null without a grid. grid: markers { pos, beats } (beats to
 * the next marker) and a last one { pos, bpm }; before the first marker and after the last the beats go on.
 */
export function nearestBeat(sec, grid) {
  if (!grid?.length) return null;
  const len = (i) => (grid[i].bpm ? 60 / grid[i].bpm : (grid[i + 1].pos - grid[i].pos) / grid[i].beats);
  let i = 0;
  while (i < grid.length - 1 && sec >= grid[i + 1].pos) i++;
  const step = len(i);
  if (!(step > 0)) return null;
  let k = Math.round((sec - grid[i].pos) / step);
  if (!grid[i].bpm && i > 0) k = Math.max(0, k);
  if (!grid[i].bpm) k = Math.min(k, grid[i].beats);
  let beat = grid[i].pos + k * step;
  while (beat < 0) beat += step;
  return beat;
}

/**
 * Serato's time and the player's: Serato plays most MP3s (those with a gapless Info header) ~38 ms later than
 * Apple's decoder does. file: a song's api.cues answer, whose shiftMs says by how much (0 for other files).
 * Cue and beatgrid positions are in Serato's time; the player, the waveform and what the user hears in the app
 * are in the player's.
 */
export const toPlayerTime = (seratoSec, file) => seratoSec - (file?.shiftMs ?? 0) / 1000;
export const toSeratoTime = (playerSec, file) => playerSec + (file?.shiftMs ?? 0) / 1000;

/** The cue position (ms, Serato's time) for a spot heard at `playerSec` in the app, on the nearest beat of the
 * song's beatgrid when snapping. */
export function cueMsAt(playerSec, file, snap) {
  const sec = toSeratoTime(playerSec, file);
  const beat = snap ? nearestBeat(sec, file?.grid) : null;
  return Math.max(0, Math.round((beat ?? sec) * 1000));
}

// ---------- Hot cues of duplicates (merging copies of a song) ----------
const CUE_SAME_MS = 30; // a cue this close to one the kept copy has is that one
const CUE_ALIGN_MAX = 0.05; // s: a grid phase difference above this is not taken as the copies' offset
/**
 * How much later (ms) a spot in song `from` is in song `to`, both in Serato's time, for copies of the same audio:
 * the difference of their shifts (see toSeratoTime), refined by their beatgrids when both have one tempo, the same
 * one: the copies' beats then line up (an encoder's delay, a few ms of silence). from / to: { shiftMs, grid }.
 */
export function cueOffsetMs(from, to) {
  const base = ((to.shiftMs ?? 0) - (from.shiftMs ?? 0)) / 1000;
  const [a, b] = [from.grid, to.grid];
  if (a?.length !== 1 || b?.length !== 1 || Math.abs(a[0].bpm - b[0].bpm) > 0.05) return base * 1000;
  const beat = 60 / b[0].bpm;
  let d = (b[0].pos - (a[0].pos + base)) % beat;
  if (d > beat / 2) d -= beat;
  else if (d <= -beat / 2) d += beat;
  return (Math.abs(d) <= CUE_ALIGN_MAX ? base + d : base) * 1000;
}
/**
 * The hot cues of copies that leave the library, carried over to the copy kept (merging duplicates).
 * sources: [{ cues: [{ slot, ms, color, name }], shiftMs, grid }] in order (the first one's cues win a slot);
 * keeper: { cues: Map slot → { ms, color, name } (after the plan), shiftMs, grid }.
 * A cue goes into its own slot, or the first free one when that is taken; one the keeper already has (within
 * 30 ms, any slot) is left out. Returns { moves: [{ slot, value }], had: cues already there, full: no free slot }.
 */
export function carryCues(sources, keeper) {
  const taken = new Map(keeper.cues);
  const moves = [];
  let had = 0;
  let full = 0;
  for (const src of sources) {
    const off = cueOffsetMs(src, keeper);
    for (const c of [...(src.cues || [])].sort((x, y) => x.slot - y.slot)) {
      const value = cleanCue({ ms: Math.max(0, Math.round(c.ms + off)), color: c.color, name: c.name });
      if (!value) continue;
      if ([...taken.values()].some((k) => Math.abs(k.ms - value.ms) <= CUE_SAME_MS)) {
        had++;
        continue;
      }
      const own = Number.isInteger(c.slot) && c.slot >= 0 && c.slot < CUE_SLOTS && !taken.has(c.slot);
      const slot = own ? c.slot : [...Array(CUE_SLOTS).keys()].find((k) => !taken.has(k));
      if (slot == null) {
        full++;
        continue;
      }
      taken.set(slot, value);
      moves.push({ slot, value });
    }
  }
  return { moves, had, full };
}

// ---------- Beatgrid (setGrid) ----------
// Serato keeps the beatgrid only in the file too (its database has the BPM and a lock flag). The page reads it with
// the cues; the plan holds the grid as it should be. Each marker is a bar start (a "bar marker" in Serato's beatgrid
// editor); more than one = tempo changes. Cratify moves the whole grid, or adds, moves and removes markers.
const GRID_MARKERS_MAX = 64;
const GRID_BPM_MIN = 20; // the tempo of a stretch between two markers, as for the last marker's
const GRID_BPM_MAX = 400;
/** A beatgrid as Apply writes it (markers { pos, beats } and a last { pos, bpm }, rising), or null (clean_grid in apply.py). */
export function cleanGrid(g) {
  if (!Array.isArray(g) || !g.length || g.length > GRID_MARKERS_MAX) return null;
  const out = [];
  for (let i = 0; i < g.length; i++) {
    const m = g[i];
    if (!m || !Number.isFinite(m.pos) || m.pos < -60 || m.pos > CUE_MS_MAX / 1000 || (out.length && m.pos <= out.at(-1).pos)) return null;
    if (i < g.length - 1) {
      if (!Number.isInteger(m.beats) || m.beats < 1) return null;
      out.push({ pos: m.pos, beats: m.beats });
    } else {
      if (!Number.isFinite(m.bpm) || m.bpm < 20 || m.bpm > 400) return null;
      out.push({ pos: m.pos, bpm: m.bpm });
    }
  }
  return out;
}
/** Whether two grids are the same as the file stores them (32-bit floats). */
export function sameGrid(a, b) {
  if (!a || !b) return !a && !b;
  return a.length === b.length && a.every((m, i) => Math.fround(m.pos) === Math.fround(b[i].pos) && (i < a.length - 1 ? m.beats === b[i].beats : Math.fround(m.bpm) === Math.fround(b[i].bpm)));
}
/** A song's beatgrid after the plan. fileGrid: what its file has. */
export const gridOf = (eff, id, fileGrid) => eff.grids.get(id) ?? fileGrid ?? null;
/** The grid moved by `sec` seconds (later when positive). */
export const shiftGrid = (grid, sec) => grid.map((m) => ({ ...m, pos: m.pos + sec }));
/** Whether two grids have the same markers, beats between them and last tempo (their positions may differ). */
export const sameGridShape = (a, b) =>
  !!a && !!b && a.length === b.length && a.every((m, i) => (i < a.length - 1 ? m.beats === b[i].beats : Math.fround(m.bpm) === Math.fround(b[i].bpm)));
/**
 * How far `grid` is from `was` (the file's) when it is the same grid moved as a whole: ms rounded to 0.1 ms,
 * positive = later. null when it is not just moved (markers added, removed or moved apart).
 */
export function gridShiftMs(grid, was) {
  if (!grid || !was) return 0;
  if (!sameGridShape(grid, was)) return null;
  const d = grid[0].pos - was[0].pos;
  return grid.every((m, i) => Math.abs(m.pos - was[i].pos - d) < 1e-4) ? Math.round(d * 10000) / 10 : null;
}
/** The length of a beat (s) in stretch i of a grid: from marker i to the next, or after the last marker. */
const beatLen = (grid, i) => (i === grid.length - 1 ? 60 / grid[i].bpm : (grid[i + 1].pos - grid[i].pos) / grid[i].beats);
/** Which stretch of the grid `sec` is in: the last marker at or before it (0 before the first). */
export function gridStretch(grid, sec) {
  let i = 0;
  while (i < grid.length - 1 && sec >= grid[i + 1].pos) i++;
  return i;
}
const tempoOk = (bpm) => bpm >= GRID_BPM_MIN && bpm <= GRID_BPM_MAX;
/**
 * A bar marker added at the bar start nearest to `sec` (counted from the marker before it), which leaves every beat
 * where it is: { grid, at } with the index of the marker there; the grid is unchanged when a marker is already at
 * that bar. null when it cannot have more markers.
 */
export function addGridMarker(grid, sec) {
  if (!grid?.length) return null;
  const copy = grid.map((m) => ({ ...m }));
  if (sec < grid[0].pos) {
    // before the first marker: its stretch goes on backwards; the new marker becomes the first (not before 0)
    const step = beatLen(grid, 0);
    let k = Math.round((grid[0].pos - sec) / step / 4) * 4;
    while (k > 0 && grid[0].pos - k * step < 0) k -= 4;
    if (k <= 0) return { grid, at: 0 };
    if (grid.length >= GRID_MARKERS_MAX) return null;
    return { grid: [{ pos: grid[0].pos - k * step, beats: k }, ...copy], at: 0 };
  }
  const i = gridStretch(grid, sec);
  const last = i === grid.length - 1;
  const step = beatLen(grid, i);
  const k = Math.round((sec - grid[i].pos) / step / 4) * 4;
  if (k <= 0) return { grid, at: i };
  if (!last && k >= grid[i].beats) return { grid, at: i + 1 };
  if (grid.length >= GRID_MARKERS_MAX) return null;
  const pos = grid[i].pos + k * step;
  copy[i] = { pos: grid[i].pos, beats: k };
  copy.splice(i + 1, 0, last ? { pos, bpm: grid[i].bpm } : { pos, beats: grid[i].beats - k });
  return { grid: copy, at: i + 1 };
}
/**
 * Marker i moved to `pos` (s). The beats between markers stay, so the stretches on both sides of it get faster or
 * slower (the last marker keeps its tempo); with one marker the whole grid moves. null when it would pass a
 * neighbouring marker or make a stretch slower than 20 or faster than 400 BPM.
 */
export function moveGridMarker(grid, i, pos) {
  if (!grid?.[i] || !Number.isFinite(pos)) return null;
  const out = grid.map((m) => ({ ...m }));
  out[i].pos = pos;
  for (const j of [i - 1, i]) {
    if (j < 0 || j >= out.length - 1) continue;
    const len = out[j + 1].pos - out[j].pos;
    if (!(len > 0) || !tempoOk((60 * out[j].beats) / len)) return null;
  }
  return out;
}
/**
 * Marker i removed: the markers next to it stay where they are and the stretch before it goes on to the next one
 * (or, for the last marker, to the end at its own tempo); without the first, the second one starts the grid. null
 * for a grid's only marker.
 */
export function removeGridMarker(grid, i) {
  if (!grid || grid.length < 2 || !grid[i]) return null;
  const out = grid.map((m) => ({ ...m }));
  if (i === 0) out.shift();
  else if (i < grid.length - 1) {
    out[i - 1].beats += out[i].beats;
    out.splice(i, 1);
  } else {
    const bpm = 60 / beatLen(grid, i - 1);
    if (!tempoOk(bpm)) return null;
    out[i - 1] = { pos: out[i - 1].pos, bpm };
    out.pop();
  }
  return out;
}
/**
 * A one-tempo grid moved so that a bar starts at `sec` (Serato's time): its marker goes to the bar start nearest to
 * where it was, so Serato counts the bars from about the same place. null for grids with tempo changes.
 */
export function downbeatGrid(grid, sec) {
  if (grid?.length !== 1 || !(grid[0].bpm > 0)) return null;
  const bar = (4 * 60) / grid[0].bpm;
  return [{ ...grid[0], pos: sec + Math.round((grid[0].pos - sec) / bar) * bar }];
}
/**
 * The stretch of the grid at `sec` (Serato's time) given tempo `bpm`, its bar marker staying where it is: after the
 * last marker its tempo changes (with one marker, the whole song's); between two markers the next one moves, so the
 * stretch after that gets faster or slower and every later marker stays. null when the tempo is outside 20–400 BPM
 * or the next marker would pass the one after it.
 */
export function setGridTempo(grid, sec, bpm) {
  if (!grid?.length || !Number.isFinite(bpm) || !tempoOk(bpm)) return null;
  const i = gridStretch(grid, sec);
  if (i === grid.length - 1) return grid.map((m, j) => (j === i ? { pos: m.pos, bpm } : { ...m }));
  return moveGridMarker(grid, i + 1, grid[i].pos + (60 * grid[i].beats) / bpm);
}
/** The tempo at `sec` (Serato's time): the last marker's BPM, or the beats between two markers. */
export function gridBpm(grid, sec = 0) {
  if (!grid?.length) return null;
  return 60 / beatLen(grid, gridStretch(grid, sec));
}

/**
 * The beats of Serato's beatgrid from `from` to `to` seconds (not before 0), at most `max` of them: [{ t, n }],
 * n counting beats from the first marker (negative before it). Serato counts bars of 4 from the first marker, so
 * n % 4 === 0 starts a bar. Beats go on before the first marker and after the last, as in nearestBeat.
 */
export function gridBeats(grid, from, to, max = 2000) {
  const out = [];
  if (!grid?.length) return out;
  from = Math.max(0, from);
  let n0 = 0; // beats from the first marker to marker i
  for (let i = 0; i < grid.length && out.length < max; i++) {
    const m = grid[i];
    const last = !!m.bpm || i === grid.length - 1;
    const step = m.bpm ? 60 / m.bpm : (grid[i + 1].pos - m.pos) / m.beats;
    if (!(step > 0)) break;
    // beats k of this stretch: from the start (or forever back, for the first) to before the next marker
    const kMin = Math.max(i === 0 ? -Infinity : 0, Math.ceil((from - m.pos) / step - 1e-9));
    const kMax = Math.min(last ? Infinity : m.beats - 1, Math.floor((to - m.pos) / step + 1e-9));
    for (let k = kMin; k <= kMax && out.length < max; k++) out.push({ t: m.pos + k * step, n: n0 + k });
    if (last) break;
    n0 += m.beats;
  }
  return out;
}

// ---------- Effective state ----------
export function applyPlan(base, changes) {
  const crates = new Map();
  for (const [id, c] of base.crates) crates.set(id, { ...c, status: {} });
  const members = new Map();
  for (const [id, list] of base.members) members.set(id, list.slice());
  const removedTracks = new Map();
  const rejectedTracks = new Set(); // removed because the user does not want the song: file goes to the Trash too
  const relocated = new Map();
  // Files the plan adds to Serato (importTrack): pathKey -> { id, path, crate }. They have no Serato id
  // until the plan is applied, so they are kept apart from members (crate contents of Serato songs).
  const imports = new Map();
  const tags = new Map(); // asset -> { genre?, comments? }: the values the plan sets (last one wins)
  const colors = new Map(); // asset -> color the plan sets (null = none; last one wins)
  const cues = new Map(); // asset -> Map(slot -> cue the plan sets, null = removed; last one wins)
  const grids = new Map(); // asset -> the beatgrid the plan sets (last one wins)
  let seratoPaths = null; // pathKey -> ids of the songs whose Serato record points at that file
  const owners = () => {
    if (!seratoPaths) {
      seratoPaths = new Map();
      for (const t of base.tracks.values()) push(seratoPaths, pathKey(t.path), t.id);
    }
    return seratoPaths;
  };
  const inSerato = (k) => owners().has(k);
  // Whether a song other than `self` that stays in Serato points at the file (as Apply checks it, step by step).
  const fileTaken = (k, self) =>
    (owners().get(k) || []).some((id) => id !== self && !removedTracks.has(id) && !relocated.has(id)) ||
    [...relocated].some(([id, p]) => id !== self && !removedTracks.has(id) && pathKey(p) === k);
  const issues = [];
  let maxOrder = Math.max(0, ...[...crates.values()].map((c) => c.order || 0));

  const isDescendant = (id, ancestor) => {
    for (let cur = crates.get(id)?.parent; cur != null; cur = crates.get(cur)?.parent) {
      if (cur === ancestor) return true;
    }
    return false;
  };
  const childrenOf = (parent) => [...crates.values()].filter((c) => c.parent === parent);
  // Order value that puts a crate just before sibling `before` under `parent` (missing / not a sibling: last).
  const orderBefore = (parent, before, self) => {
    const b = before != null ? crates.get(before) : null;
    if (!b || b.parent !== parent || b.id === self) return ++maxOrder;
    const sibs = childrenOf(parent).filter((x) => x.id !== self).sort((x, y) => x.order - y.order);
    const i = sibs.findIndex((x) => x.id === b.id);
    return ((i > 0 ? sibs[i - 1].order : b.order - 1) + b.order) / 2;
  };
  const nameTaken = (parent, name, exceptId) =>
    childrenOf(parent).some((c) => c.id !== exceptId && sameName(c.name, name));
  const validParent = (p) => p === base.rootId || crates.has(p);

  const deleteCrate = (id) => {
    for (const child of childrenOf(id)) deleteCrate(child.id);
    crates.delete(id);
    members.delete(id);
    for (const imp of imports.values()) if (imp.crate === id) imp.crate = null; // still added, just not in a crate (as Apply does)
  };

  const mergeInto = (from, into) => {
    const target = members.get(into);
    const have = new Set(target);
    for (const a of members.get(from) || []) if (!have.has(a)) target.push(a);
    crates.get(into).status.merged = true;
    for (const imp of imports.values()) if (imp.crate === from) imp.crate = into;
    for (const child of childrenOf(from)) {
      const clash = childrenOf(into).find((c) => sameName(c.name, child.name));
      if (clash) mergeInto(child.id, clash.id);
      else {
        child.parent = into;
        child.order = ++maxOrder;
      }
    }
    crates.delete(from);
    members.delete(from);
  };

  const apply = (op) => {
    switch (op.type) {
      case 'add': {
        if (!members.has(op.crate)) return _('model.crateGone');
        if (!base.tracks.has(op.asset) || removedTracks.has(op.asset)) return _('model.songGone');
        const list = members.get(op.crate);
        if (!list.includes(op.asset)) list.push(op.asset);
        return null;
      }
      case 'remove': {
        const list = members.get(op.crate);
        if (!list) return _('model.crateGone');
        const i = list.indexOf(op.asset);
        if (i >= 0) list.splice(i, 1);
        return null;
      }
      case 'createCrate': {
        const name = String(op.name).trim(); // as Apply writes it
        if (crates.has(op.id)) return _('model.crateExists');
        if (!validParent(op.parent)) return _('model.parentCrateGone');
        if (!name) return _('model.emptyName');
        if (nameTaken(op.parent, name)) return _('model.nameTakenAtLevel', { name });
        crates.set(op.id, { id: op.id, parent: op.parent, name, order: ++maxOrder, status: { created: true } });
        members.set(op.id, []);
        return null;
      }
      case 'renameCrate': {
        const c = crates.get(op.crate);
        const name = String(op.name).trim();
        if (!c) return _('model.crateGone');
        if (!name) return _('model.emptyName');
        if (nameTaken(c.parent, name, c.id)) return _('model.nameTakenAtLevel', { name });
        if (!c.status.created && c.status.originalName == null) c.status.originalName = c.name;
        c.name = name;
        if (c.status.originalName === c.name) delete c.status.originalName;
        return null;
      }
      case 'moveCrate': {
        const c = crates.get(op.crate);
        if (!c) return _('model.crateGone');
        if (!validParent(op.parent)) return _('model.targetCrateGone');
        if (op.parent === c.id || isDescendant(op.parent, c.id)) return _('model.cannotMoveIntoItself');
        if (nameTaken(op.parent, c.name, c.id)) return _('model.nameTakenInTarget', { name: c.name });
        if (!c.status.created && c.status.originalParent === undefined) c.status.originalParent = c.parent;
        // "before" (a sibling id, or null for last) places it; plans from before that always went last.
        c.order = 'before' in op ? orderBefore(op.parent, op.before, c.id) : ++maxOrder;
        if ('before' in op && op.parent === c.parent && !c.status.created) c.status.reordered = true;
        c.parent = op.parent;
        if (c.status.originalParent === c.parent) delete c.status.originalParent;
        return null;
      }
      case 'importTrack': {
        const k = pathKey(op.path);
        if (onOtherDrive(op.path)) return _('model.otherDriveImport');
        if (inSerato(k)) return _('common.alreadyInSerato');
        if (imports.has(k)) return _('model.alreadyPlanned');
        if (op.crate != null && !crates.has(op.crate)) return _('model.crateGone');
        imports.set(k, { id: op.id, path: op.path, crate: op.crate ?? null });
        return null;
      }
      case 'deleteCrate': {
        if (!crates.has(op.crate)) return _('model.crateGone');
        deleteCrate(op.crate);
        return null;
      }
      case 'mergeCrate': {
        if (!crates.has(op.from) || !crates.has(op.into)) return _('model.crateGone');
        if (op.from === op.into || isDescendant(op.into, op.from)) return _('model.cannotMergeIntoItself');
        mergeInto(op.from, op.into);
        return null;
      }
      case 'removeTrack': {
        if (!base.tracks.has(op.asset)) return _('model.songGone');
        removedTracks.set(op.asset, op.reason || '');
        if (op.deleteFile) rejectedTracks.add(op.asset);
        for (const list of members.values()) {
          const i = list.indexOf(op.asset);
          if (i >= 0) list.splice(i, 1);
        }
        return null;
      }
      case 'setTag': {
        if (!TAG_FIELDS.includes(op.field)) return _('model.unknownTagField', { field: op.field });
        const t = base.tracks.get(op.asset);
        if (!t || removedTracks.has(op.asset)) return _('model.songGone');
        if (onOtherDrive(t.path)) return _('model.otherDriveTag');
        const value = cleanTag(op.value);
        if (value.length > TAG_MAX) return _('model.tagTooLong', { n: TAG_MAX });
        // "was": Serato's value when the edit was made. Changed in Serato since: Apply would refuse it too.
        if ('was' in op && (op.was ?? '') !== (t[op.field] ?? '')) {
          return _(op.field === 'genre' ? 'model.genreChangedInSerato' : 'model.commentChangedInSerato', { now: t[op.field] || '–' });
        }
        tags.set(op.asset, { ...tags.get(op.asset), [op.field]: value });
        return null;
      }
      case 'setColor': {
        const t = base.tracks.get(op.asset);
        if (!t || removedTracks.has(op.asset)) return _('model.songGone');
        if (onOtherDrive(t.path)) return _('model.otherDriveTag');
        if (op.value != null && !SETTABLE_COLORS.has(op.value)) return _('model.colorUnknown');
        if ('was' in op && (op.was ?? null) !== (t.color ?? null)) return _('model.colorChangedInSerato', { now: colorLabel(t.color) });
        colors.set(op.asset, op.value ?? null);
        return null;
      }
      case 'setCue': {
        const t = base.tracks.get(op.asset);
        if (!t || removedTracks.has(op.asset)) return _('model.songGone');
        if (onOtherDrive(t.path)) return _('model.otherDriveTag');
        if (!Number.isInteger(op.slot) || op.slot < 0 || op.slot >= CUE_SLOTS) return _('model.cueSlot');
        const cue = op.value == null ? null : cleanCue(op.value);
        if (op.value != null && !cue) return _('model.cueInvalid');
        cues.set(op.asset, new Map(cues.get(op.asset)).set(op.slot, cue));
        return null;
      }
      case 'setGrid': {
        const t = base.tracks.get(op.asset);
        if (!t || removedTracks.has(op.asset)) return _('model.songGone');
        if (onOtherDrive(t.path)) return _('model.otherDriveTag');
        const grid = cleanGrid(op.value);
        const was = cleanGrid(op.was);
        if (!grid || !was) return _('model.gridInvalid');
        grids.set(op.asset, grid);
        return null;
      }
      case 'relocate': {
        if (!base.tracks.has(op.asset)) return _('model.songGone');
        if (onOtherDrive(op.path)) return _('model.otherDriveRelocate');
        if (fileTaken(pathKey(op.path), op.asset)) return _('model.fileTaken');
        relocated.set(op.asset, op.path);
        return null;
      }
      default:
        return _('model.unknownAction', { type: op.type });
    }
  };

  // Names of the crates each op refers to, as they are just before it runs, so the plan's steps read
  // in order (planText.js); the rest of the app uses the final state.
  const stepNames = new Map();
  const pathNow = (id) => {
    const parts = [];
    for (let c = crates.get(id); c; c = crates.get(c.parent)) parts.unshift(c.name);
    return parts.length ? parts.join(PATH_SEP) : null;
  };
  const recordNames = (op) => {
    const at = {};
    for (const field of ['crate', 'parent', 'from', 'into']) if (op[field] != null) at[field] = pathNow(op[field]);
    if (op.before != null) at.before = crates.get(op.before)?.name ?? null;
    if (op.crate != null) at.name = crates.get(op.crate)?.name ?? null;
    stepNames.set(op, at);
  };

  for (const ch of changes) {
    for (const op of ch.ops) {
      recordNames(op);
      const problem = apply(op);
      if (problem) issues.push({ changeId: ch.id, op, message: problem });
    }
  }

  // Derived indexes
  const children = new Map();
  for (const c of crates.values()) push(children, c.parent, c.id);
  for (const list of children.values()) list.sort((a, b) => crates.get(a).order - crates.get(b).order);
  const cratesOf = new Map();
  for (const [c, list] of members) for (const a of list) push(cratesOf, a, c);

  const pathCache = new Map();
  const pathOf = (id) => {
    if (pathCache.has(id)) return pathCache.get(id);
    const c = crates.get(id);
    if (!c) return _('model.deleted');
    const p = c.parent === base.rootId || !crates.has(c.parent) ? c.name : `${pathOf(c.parent)}${PATH_SEP}${c.name}`;
    pathCache.set(id, p);
    return p;
  };

  return { base, crates, members, children, cratesOf, removedTracks, rejectedTracks, relocated, imports, tags, colors, cues, grids, issues, pathOf, stepNames, rootId: base.rootId };
}

export function liveTracks(eff) {
  return [...eff.base.tracks.values()].filter((t) => !eff.removedTracks.has(t.id));
}

export function addedInPlan(eff, assetId) {
  const before = new Set(eff.base.baseCratesOf.get(assetId) || []);
  return (eff.cratesOf.get(assetId) || []).filter((c) => !before.has(c));
}

export function subtreeIds(eff, id) {
  const out = [id];
  for (const child of eff.children.get(id) || []) out.push(...subtreeIds(eff, child));
  return out;
}

/**
 * Between the crates of a path shown to people ("Open Format › Dance / Bass"). Not "/": crate names often have one
 * ("Dance / Bass", "Boom Bap/90s Rap"), and a path joined with it could not be read back. Typed paths may use either.
 */
export const PATH_SEP = ' › ';
/** A typed "Parent / Name" or "Parent › Name" split into its crate names. */
export const splitTypedPath = (s) => s.split(/[/›]/u).map((x) => x.trim()).filter(Boolean);

// ---------- Text normalisation ----------
export function norm(s) {
  return (s || '')
    .normalize('NFKC')
    .toLowerCase()
    .replace(/\.(mp3|wav|m4a|aiff?|flac|mp4)$/u, '')
    .replace(/[([]\s*original( mix)?\s*[)\]]/gu, ' ')
    .replace(/[^\p{L}\p{N}]+/gu, ' ')
    .trim();
}

/** eff (optional): match the genre the plan gives the song. */
export function trackMatches(t, q, eff) {
  if (!q) return true;
  const hay = norm(`${t.title} ${t.artist} ${t.remixer} ${eff ? tagOf(eff, t, 'genre') : t.genre} ${t.fileName}`);
  return norm(q).split(' ').every((w) => hay.includes(w));
}

export function crateSearch(eff, query, { exclude, limit = 12 } = {}) {
  const words = norm(query).split(' ').filter(Boolean);
  const results = [];
  for (const id of eff.crates.keys()) {
    if (exclude?.has(id)) continue;
    const path = eff.pathOf(id);
    const hay = norm(path);
    if (!words.every((w) => hay.includes(w))) continue;
    const leaf = norm(eff.crates.get(id).name);
    let score = path.length / 100;
    if (words.length && leaf.startsWith(words[words.length - 1])) score -= 2;
    if (words.length && leaf === words.join(' ')) score -= 3;
    results.push({ id, path, score });
  }
  results.sort((a, b) => a.score - b.score || a.path.localeCompare(b.path));
  return results.slice(0, limit);
}

// ---------- Suggestions ----------
// Signals: words from the track's genre tag, folder names and the crates it already sits in
// (e.g. "TBD / Future House"), matched against each crate's own name and its tracks' words.
// BPM only adjusts a score; it never produces a suggestion on its own.
const STOP = new Set(['the', 'and', 'feat', 'ft', 'mix', 'music', 'pack', 'vol', 'edit', 'users', 'download', 'all', 'by', 'of', 'x', 'tbd', 'temp', 'inbox', 'new', 'crate', 'spotify', 'playlist']);

function words(s, out = new Set()) {
  for (const w of norm(s).split(' ')) if (w.length >= 2 && !STOP.has(w) && !/^\d+$/.test(w)) out.add(w);
  return out;
}

function contentWords(eff, t, out = new Set()) {
  words(tagOf(eff, t, 'genre'), out);
  const dirs = t.path.split('/').slice(0, -1);
  const musicIdx = dirs.lastIndexOf('Music');
  return words(dirs.slice(musicIdx >= 0 ? musicIdx + 1 : -2).slice(-2).join(' '), out);
}

export function buildProfiles(eff) {
  const profiles = new Map();
  const df = new Map();
  for (const [id, list] of eff.members) {
    if (!list.length && (eff.children.get(id) || []).length) continue; // pure folder crate
    const live = list.map((a) => eff.base.tracks.get(a)).filter(Boolean);
    const freq = new Map();
    const artists = new Map();
    const bpms = [];
    for (const t of live) {
      for (const w of contentWords(eff, t)) freq.set(w, (freq.get(w) || 0) + 1);
      for (const a of splitArtists(t.artist)) artists.set(a, (artists.get(a) || 0) + 1);
      if (t.bpm) bpms.push(t.bpm);
    }
    for (const [w, n] of freq) freq.set(w, n / live.length);
    const name = words(eff.pathOf(id));
    for (const w of new Set([...name, ...[...freq].filter(([, f]) => f >= 0.2).map(([w]) => w)])) df.set(w, (df.get(w) || 0) + 1);
    bpms.sort((a, b) => a - b);
    const enough = bpms.length >= 3;
    profiles.set(id, {
      name,
      freq,
      artists,
      bpmLo: enough ? bpms[Math.floor(bpms.length * 0.1)] : null,
      bpmHi: enough ? bpms[Math.floor(bpms.length * 0.9)] : null,
    });
  }
  return { profiles, df, n: profiles.size };
}

function splitArtists(s) {
  return norm(s)
    .split(/\b(?:feat|ft|vs|x|and)\b/u)
    .map((a) => a.trim())
    .filter((a) => a.length > 1);
}

const BPM_RANGE = /^(\d{2,3})\s*[-–~]\s*(\d{2,3})$/;
/** { lo, hi } if the crate or one of its parents is named like "120-129". */
function bpmRangeOf(eff, id) {
  for (let cur = id; cur != null && eff.crates.has(cur); cur = eff.crates.get(cur).parent) {
    const m = BPM_RANGE.exec(eff.crates.get(cur).name.trim());
    if (m && Number(m[1]) < Number(m[2])) return { lo: Number(m[1]), hi: Number(m[2]) };
  }
  return null;
}

export function suggestCrates(eff, model, track, { limit = 5, exclude } = {}) {
  const have = new Set(eff.cratesOf.get(track.id) || []);
  const toks = contentWords(eff, track);
  for (const c of have) words(eff.pathOf(c), toks);
  const artists = splitArtists(track.artist);
  const scored = [];
  for (const [id, p] of model.profiles) {
    if (have.has(id) || exclude?.has(id) || !eff.crates.has(id)) continue;
    let score = 0;
    let best = null;
    for (const w of toks) {
      const inName = p.name.has(w);
      const m = (inName ? 1 : 0) + (p.freq.get(w) || 0);
      if (!m) continue;
      const s = m * Math.log(1 + model.n / (model.df.get(w) || 1));
      score += s;
      if (!best || s > best.s) best = { s, text: inName ? _('model.nameMatches', { word: w }) : _('model.genreFolder', { word: w }) };
    }
    const reasons = best ? [best.text] : [];
    const artistHits = artists.reduce((n, a) => n + (p.artists.get(a) || 0), 0);
    if (artistHits) {
      score += Math.min(3, artistHits) * 0.6;
      reasons.push(_n(artistHits, 'model.songsBySameArtist'));
    }
    // Crates named by a BPM range ("Open Format / 120-129 / All"): the song's BPM decides.
    const range = bpmRangeOf(eff, id);
    if (range) {
      if (!track.bpm || track.bpm < range.lo || track.bpm >= range.hi + 1) continue; // never suggest the wrong range
      score += norm(eff.crates.get(id).name) === 'all' ? 1.6 : 0.9;
      reasons.unshift(_('model.bpmInRange', { bpm: Math.round(track.bpm * 10) / 10, lo: range.lo, hi: range.hi }));
    }
    if (!score) continue;
    if (track.bpm && p.bpmLo && p.bpmHi - p.bpmLo <= 35) {
      const b = track.bpm;
      const within = (x) => x >= p.bpmLo - 2 && x <= p.bpmHi + 2;
      if (within(b)) {
        score += 0.5;
        if (!range) reasons.push(`BPM ${Math.round(p.bpmLo)}–${Math.round(p.bpmHi)}`);
      } else if (within(b * 2) || within(b / 2)) score += 0.1;
      else score -= 0.8;
    }
    if (score > 0.5) scored.push({ id, score, reasons });
  }
  scored.sort((a, b) => b.score - a.score);
  return scored.slice(0, limit);
}

// ---------- Cleanup analysis ----------
export function findDuplicates(eff, quality) {
  const groups = new Map();
  for (const t of liveTracks(eff)) {
    const title = norm(t.title || t.fileName);
    if (!title) continue;
    const key = `${norm(t.artist)}|${title}`;
    push(groups, key, t);
  }
  const out = [];
  for (const [key, list] of groups) {
    if (list.length < 2) continue;
    const lengths = list.map((t) => t.lengthMs || 0).filter(Boolean);
    const spread = lengths.length ? Math.max(...lengths) - Math.min(...lengths) : 0;
    out.push({ key, tracks: list, spreadMs: spread, keeper: pickKeeper(eff, list, quality) });
  }
  out.sort((a, b) => a.spreadMs - b.spreadMs || b.tracks.length - a.tracks.length);
  return out;
}

const LOSSLESS = new Set(['wav', 'aiff', 'aif', 'flac']);
// `quality(track)` (optional) returns a score from the real codec, so AAC 256 ranks with MP3 320.
export function pickKeeper(eff, list, quality) {
  const fileScore = (t) => quality?.(t) ?? (LOSSLESS.has((t.format || '').toLowerCase()) ? 2000 : 0) + (t.bitRate || 0) / 1000;
  const score = (t) =>
    (t.exists || eff.relocated.has(t.id) ? 10000 : 0) +
    fileScore(t) +
    (eff.cratesOf.get(t.id)?.length || 0) * 20 +
    (t.plays || 0) * 10;
  return list.reduce((best, t) => (score(t) > score(best) ? t : best)).id;
}

export function findMissing(eff) {
  return liveTracks(eff).filter((t) => !t.exists);
}

export function findEmptyCrates(eff) {
  return [...eff.crates.keys()].filter(
    (id) => !(eff.members.get(id) || []).length && !(eff.children.get(id) || []).length,
  );
}

export function findUncategorized(eff) {
  return liveTracks(eff).filter((t) => !(eff.cratesOf.get(t.id) || []).length);
}

// ---------- Classification rules (shared by the Folders and Sort views) ----------
// A track counts as "classified" when it sits in at least one crate that is not skipped.
// Skipped by default: inbox crates (TBD / Temp / … and everything under them) and crates that are
// just a whole disk folder dragged into Serato (crate name = folder name, holding most of that
// folder's tracks). Per-crate overrides ('count' | 'skip') are inherited by sub-crates.
export const INBOX_NAMES = /^(tbd|temp|inbox|new|待整理|未分類)$/i;
const FOLDER_CRATE_COVERAGE = 0.6;

export const pathKey = (p) => (p || '').normalize('NFC').toLowerCase();
export const dirOf = (p) => p.slice(0, p.lastIndexOf('/'));
export const baseName = (p) => p.slice(p.lastIndexOf('/') + 1);

export function effectivePath(eff, t) {
  return eff.relocated.get(t.id) ?? t.path;
}

export function classificationRules(eff, overrides = {}) {
  const auto = new Map(); // crateId -> { kind: 'inbox' } | { kind: 'folder', dir, n, total }
  for (const id of eff.children.get(eff.rootId) || []) {
    if (INBOX_NAMES.test(eff.crates.get(id).name)) auto.set(id, { kind: 'inbox' });
  }
  const inInbox = (id) => {
    for (let cur = id; cur != null && eff.crates.has(cur); cur = eff.crates.get(cur).parent) if (auto.get(cur)?.kind === 'inbox') return true;
    return false;
  };

  const tracksPerDir = new Map();
  const dirKeyOf = new Map();
  for (const t of liveTracks(eff)) {
    const p = effectivePath(eff, t);
    const k = pathKey(dirOf(p));
    dirKeyOf.set(t.id, [k, dirOf(p)]);
    tracksPerDir.set(k, (tracksPerDir.get(k) || 0) + 1);
  }
  for (const [id, list] of eff.members) {
    if (!list.length || inInbox(id)) continue;
    const counts = new Map();
    for (const a of list) {
      const d = dirKeyOf.get(a);
      if (!d) continue;
      const c = counts.get(d[0]) || { n: 0, dir: d[1] };
      c.n++;
      counts.set(d[0], c);
    }
    let best = null;
    for (const [k, c] of counts) if (!best || c.n > best.n) best = { k, ...c };
    if (!best) continue;
    const total = tracksPerDir.get(best.k) || 0;
    if (norm(eff.crates.get(id).name) === norm(baseName(best.dir)) && best.n / total >= FOLDER_CRATE_COVERAGE) {
      auto.set(id, { kind: 'folder', dir: best.dir, n: best.n, total });
    }
  }

  const skip = new Set();
  const decide = (id) => {
    for (let cur = id; cur != null && eff.crates.has(cur); cur = eff.crates.get(cur).parent) {
      const o = overrides[String(cur)];
      if (o) return o === 'skip';
      if (auto.has(cur)) return true;
    }
    return false;
  };
  for (const id of eff.crates.keys()) if (decide(id)) skip.add(id);
  return { auto, skip, overrides };
}

export function isClassified(eff, rules, assetId) {
  return (eff.cratesOf.get(assetId) || []).some((c) => !rules.skip.has(c));
}
