// Hot cues of the Serato song in the player: pads 1–8 in the player bar and marks on its progress bar.
// An empty pad sets a cue where the song is (on the nearest beat of Serato's beatgrid while snapping is on); a
// set pad plays from its cue. Each edit is a setCue op in the plan; Apply writes the cues into the music file,
// the only place Serato keeps them. Keys: ⌥1–8 press a pad, ⌥⇧1–8 remove its cue (main.js).
// Cue positions are in Serato's time, which for most MP3s runs ~38 ms behind the player's (model.toPlayerTime).
import { colorPicker } from './colors.js';
import { CUE_COLORS, CUE_DEFAULT_COLORS, CUE_NAME_MAX, CUE_SLOTS, cssColor, cueColorLabel, cueMsAt as cueMsFor, cueTime, sameCue, sameGrid, toPlayerTime } from './model.js';
import { cueText } from './planText.js';
import { player } from './player.js';
import { store } from './store.js';
import { clear, contextMenu, h, prefs, promptDialog, toast } from './ui.js';
import { _ } from './i18n.js';

let parts = null; // { progress, cues } from mountPlayerBar
let marks = null; // the layer of cue marks in the progress bar
let shownId = null; // the song whose file was last read
const loading = new Set(); // songs whose file is being read
let snap = prefs.get('cues.snap', true);

export function mountCuePads(playerParts) {
  parts = playerParts;
  marks = h('div', { class: 'cue-marks' });
  parts.progress.append(marks);
  player.onChange(render);
  store.subscribe(render);
  render();
}

/** The Serato song in the player, or null (a file that is not in Serato has no cues here). */
function playingSong() {
  const id = player.current?.trackId;
  return id != null && store.base?.tracks.has(id) ? id : null;
}

/** What the pads can do for the song: { file, cues, canEdit, why } (why: the reason when it cannot edit). */
function stateOf(id) {
  const file = store.fileCues.get(id);
  if (!file) return { file: null, cues: new Map(), canEdit: false, why: _('cues.reading') };
  if (file.error) return { file, cues: new Map(), canEdit: false, why: file.error };
  const canEdit = store.canTag(store.base.tracks.get(id));
  return { file, cues: store.cuesOf(id), canEdit, why: canEdit ? null : _('cues.notEditable') };
}

function fileCue(file, slot) {
  const c = file?.cues.find((x) => x.slot === slot);
  return c ? { ms: c.ms, color: c.color, name: c.name || '' } : null;
}

function render() {
  if (!parts) return;
  const id = playingSong();
  // Read the file each time a song starts, so cues set in Serato meanwhile show (and "was" stays right), and
  // again when it is no longer known (Apply forgets what it may have written).
  if (id != null && (id !== shownId || !store.fileCues.has(id)) && !loading.has(id)) {
    loading.add(id);
    store.loadCues(id).finally(() => {
      loading.delete(id);
      if (playingSong() === id) render();
    });
  }
  shownId = id;
  if (id == null) {
    clear(parts.cues);
    clear(marks);
    return;
  }
  const { file, cues, canEdit, why } = stateOf(id);
  const pending = (slot) => canEdit && !sameCue(cues.get(slot) ?? null, fileCue(file, slot));
  const pads = [];
  for (let slot = 0; slot < CUE_SLOTS; slot++) {
    const cue = cues.get(slot);
    const title = cue
      ? _('cues.padSet', { slot: slot + 1, cue: cueText(cue) }) + (pending(slot) ? `\n${_('cues.notApplied')}` : '')
      : why ?? _('cues.padEmpty', { slot: slot + 1 });
    pads.push(
      h(
        'button',
        {
          class: `cue-pad ${cue ? 'is-set' : ''} ${pending(slot) ? 'is-pending' : ''}`,
          style: cue ? { background: cssColor(cue.color) } : null,
          disabled: !cue && !canEdit,
          title,
          onmousedown: (e) => e.preventDefault(), // keep the keyboard focus where it was (the list's shortcuts)
          onclick: (e) => pressCue(slot, { remove: e.shiftKey }),
          oncontextmenu: (e) => cueMenu(e, id, slot),
        },
        String(slot + 1),
      ),
    );
  }
  clear(parts.cues, pads);

  const d = player.duration;
  clear(
    marks,
    d
      ? [...cues].map(([slot, cue]) =>
          h(
            'div',
            {
              class: `cue-mark ${pending(slot) ? 'is-pending' : ''}`,
              style: { left: `${Math.min(100, Math.max(0, (toPlayerTime(cue.ms / 1000, file) / d) * 100))}%`, background: cssColor(cue.color) },
              title: _('cues.padSet', { slot: slot + 1, cue: cueText(cue) }),
              onclick: (e) => {
                e.stopPropagation();
                playCue(id, cue);
              },
              oncontextmenu: (e) => cueMenu(e, id, slot),
            },
            String(slot + 1),
          ),
        )
      : [],
  );
}

const snapListeners = new Set();
function setSnap(on) {
  prefs.set('cues.snap', (snap = on));
  render();
  for (const fn of snapListeners) fn();
}
/** fn() when SNAP is switched on or off (the waveform's toggle shows it). */
export const onSnapChange = (fn) => snapListeners.add(fn);

/**
 * SNAP, as a button for the waveform's tools (it used to sit before the pads): new cues and bar starts go on the
 * nearest beat. Also in the pads' right-click menu, for when the waveform is hidden.
 */
export function snapToggle(cls) {
  const id = playingSong();
  const { file, canEdit } = id == null ? {} : stateOf(id);
  const grid = id != null && store.gridOf(id);
  return h(
    'button',
    {
      class: `${cls} ${snap && grid ? 'is-on' : ''}`,
      disabled: !canEdit || !grid,
      title: !grid && file && !file.error ? _('cues.noGrid') : _(snap ? 'cues.snapOn' : 'cues.snapOff'),
      onmousedown: (e) => e.preventDefault(),
      onclick: () => setSnap(!snap),
    },
    _('cues.snapLabel'),
  );
}

/** Whether new cues (and bar starts) go on the nearest beat: SNAP is on and the song has a beatgrid. */
export const snapping = (id) => snap && !!store.gridOf(id);

/** Where a cue set at `sec` (the player's time) goes, in ms: on the nearest beat of the song's beatgrid (as moved in
 * the plan) while snapping. */
const cueMsAt = (id, sec) => cueMsFor(sec, { ...store.fileCues.get(id), grid: store.gridOf(id) }, snap);

/** Play song `id` (the one in the player) from `cue`. */
const playCue = (id, cue) => player.playFrom(Math.max(0, toPlayerTime(cue.ms / 1000, store.fileCues.get(id))));

/** Stage a cue in `slot` at `sec` (where the song is now by default), keeping the color and name. */
function setHere(id, slot, { color = CUE_DEFAULT_COLORS[slot], name = '' } = {}, sec = player.time) {
  store.setCue(id, slot, { ms: cueMsAt(id, sec), color, name });
}

/**
 * The hot cues to draw on the waveform for the song in the player, or null when it is not a Serato song:
 * { id, grid, fileGrid, gridPending, shift, cues: [{ slot, ms, color, name, pending }] } (pending: not written into
 * the file yet). grid: the beatgrid as moved in the plan, fileGrid: as the file has it. Cue and grid positions are
 * in Serato's time: shift (s) is how far behind the player's it runs.
 */
export function cueOverlay() {
  const id = playingSong();
  if (id == null) return null;
  const { file, cues, canEdit } = stateOf(id);
  const grid = file && !file.error ? store.gridOf(id) : null;
  return {
    id,
    grid,
    fileGrid: file?.grid ?? null,
    gridPending: !!grid && !sameGrid(grid, file.grid),
    shift: (file?.shiftMs ?? 0) / 1000,
    cues: [...cues].map(([slot, c]) => ({ slot, ...c, pending: canEdit && !sameCue(c, fileCue(file, slot)) })),
  };
}

/** Right-click on the waveform at `sec`: set a hot cue there, or move one there (on the nearest beat while snapping).
 * more: menu items to add at the end (the beatgrid's). */
export function cueMenuAt(e, sec, more = []) {
  const id = playingSong();
  if (id == null) return void e.preventDefault();
  const { cues, canEdit, why } = stateOf(id);
  if (!canEdit) {
    e.preventDefault();
    if (why) toast(why, { tone: 'danger' });
    return;
  }
  const ms = cueMsAt(id, sec);
  const items = [{ label: _('cues.atTime', { time: cueTime(ms) }), disabled: true, action: () => {} }, 'sep'];
  for (let slot = 0; slot < CUE_SLOTS; slot++) {
    const cue = cues.get(slot);
    items.push({
      label: _(cue ? 'cues.moveSlotHere' : 'cues.setSlotHere', { slot: slot + 1 }),
      hint: cue ? cueTime(cue.ms) : null,
      action: () => setHere(id, slot, cue ?? {}, sec),
    });
  }
  if (more.length) items.push('sep', ...more);
  contextMenu(e, items);
}

/**
 * A pad of the song in the player was pressed (slot 0–7): play from its cue, or set one there; remove: take the
 * cue away. Returns false when no Serato song is playing (the key is left to the page).
 */
export function pressCue(slot, { remove = false } = {}) {
  const id = playingSong();
  if (id == null) return false;
  const { file, cues, canEdit, why } = stateOf(id);
  const cue = cues.get(slot);
  if (remove) {
    if (cue && canEdit) store.setCue(id, slot, null);
    else if (cue) toast(why, { tone: 'danger' });
    return true;
  }
  if (cue) playCue(id, cue);
  else if (canEdit) setHere(id, slot);
  else if (file) toast(why, { tone: 'danger' });
  return true;
}

/** The menu of hot cue `slot` of song `id` (a pad, or its mark on the progress bar or the waveform). */
export function cueMenu(e, id, slot) {
  const { file, cues, canEdit } = stateOf(id);
  const cue = cues.get(slot);
  const changed = canEdit && !sameCue(cue ?? null, fileCue(file, slot));
  contextMenu(e, [
    cue ? { label: _('cues.playFrom', { time: cueTime(cue.ms) }), action: () => playCue(id, cue) } : null,
    canEdit ? { label: cue ? _('cues.moveHere') : _('cues.setHere'), action: () => setHere(id, slot, cue ?? {}) } : null,
    cue && canEdit ? { label: _('cues.rename'), action: () => renameCue(id, slot, cue) } : null,
    cue && canEdit ? { label: _('cues.color'), action: () => recolorCue(id, slot, cue, { x: e.clientX, y: e.clientY }) } : null,
    changed ? 'sep' : null,
    changed ? { label: _('cues.revert'), action: () => store.revertOps((op) => op.type === 'setCue' && op.asset === id && op.slot === slot) } : null,
    cue && canEdit ? 'sep' : null,
    cue && canEdit ? { label: _('cues.remove'), hint: '⇧', danger: true, action: () => store.setCue(id, slot, null) } : null,
    canEdit && store.gridOf(id) ? 'sep' : null,
    canEdit && store.gridOf(id) ? { label: `${snap ? '✓ ' : ''}${_('cues.snapMenu')}`, action: () => setSnap(!snap) } : null,
  ]);
}

async function renameCue(id, slot, cue) {
  const name = await promptDialog({
    title: _('cues.renameTitle', { slot: slot + 1 }),
    value: cue.name,
    placeholder: _('cues.namePlaceholder'),
    allowEmpty: true,
    validate: (v) => (v.trim().length > CUE_NAME_MAX ? _('cues.nameTooLong', { n: CUE_NAME_MAX }) : null),
  });
  if (name != null) store.setCue(id, slot, { ...cue, name: name.trim() });
}

function recolorCue(id, slot, cue, at) {
  colorPicker({
    at,
    current: cue.color,
    choices: CUE_COLORS.map(([value]) => value),
    labelOf: cueColorLabel,
    cols: 9,
    title: _('cues.colorTitle', { slot: slot + 1 }),
    onPick: (color) => store.setCue(id, slot, { ...cue, color }),
  });
}
