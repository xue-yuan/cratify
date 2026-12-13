// Song colors: swatches, and the picker that gives songs one of Serato's track colors. Each change is a
// setColor op in the plan; Apply to Serato writes it to Serato's library (not to the music files).
import { colorKey, colorLabel, colorOf, cssColor, PALETTE } from './model.js';
import { store } from './store.js';
import { h, toast } from './ui.js';
import { _, _n } from './i18n.js';

/** A round swatch of a stored color (hollow for none). */
export function swatch(value, { title, onclick } = {}) {
  const k = colorKey(value);
  return h('span', {
    class: `swatch ${k == null ? 'is-none' : ''} ${onclick ? 'is-button' : ''}`,
    style: k == null ? null : { background: cssColor(k) },
    title: title ?? colorLabel(value),
    onclick: onclick
      ? (e) => {
          e.stopPropagation();
          onclick(e);
        }
      : null,
    ondblclick: onclick ? (e) => e.stopPropagation() : null,
  });
}

/** Serato shows a colored song with a stripe in this color: a row style for lists (none: no stripe). */
export function colorStripe(t) {
  const k = colorKey(colorOf(store.eff, t));
  return k == null ? null : { boxShadow: `inset 3px 0 0 ${cssColor(k)}` };
}

/** The title of a change that recolors songs (data only; the color's name is made when shown). */
export function colorChangeTitle(ops) {
  const n = new Set(ops.map((o) => o.asset)).size;
  const values = new Set(ops.map((o) => colorKey(o.value)));
  if (values.size !== 1) return { key: 'colors.editedTitle', n };
  const [value] = values;
  return value == null ? { key: 'colors.clearTitle', n } : { key: 'colors.setTitle', n, params: { color: { color: value } } };
}

/** Stage color ops as one change; tells when nothing would change. */
export function commitColors(ops) {
  if (!ops.length) {
    toast(_('tags.nothingChanges'));
    return null;
  }
  return store.commit(colorChangeTitle(ops), ops);
}

// ---------- the picker ----------
let open = null;

/**
 * A palette next to a point or an element: Serato's 18 colors, grey, and no color. Arrow keys move, Enter
 * or a click picks, Esc closes. current: the songs' common color (marked), undefined when they differ.
 * choices / labelOf / cols: another palette (the hot cue colors), how to name its colors, cells per row.
 */
export function colorPicker({ at, current, onPick, title, choices = [...PALETTE.map(([value]) => value), null], labelOf = colorLabel, cols = 10 }) {
  open?.close();
  // Start on the songs' color; with none (or different ones) on the first color, so the arrows go somewhere.
  let index = current === undefined || colorKey(current) == null ? 0 : Math.max(0, choices.findIndex((c) => colorKey(c) === colorKey(current)));
  const cells = choices.map((value, i) =>
    h(
      'button',
      {
        class: `palette-cell ${current !== undefined && colorKey(current) === colorKey(value) ? 'is-current' : ''}`,
        title: labelOf(value),
        onmousedown: (e) => e.preventDefault(),
        onclick: () => pick(i),
        onmousemove: () => focus(i),
      },
      swatch(value, { title: labelOf(value) }),
    ),
  );
  const label = h('div', { class: 'palette-label small' });
  const el = h('div', { class: 'palette', role: 'dialog' }, title ? h('div', { class: 'palette-title small muted' }, title) : null, h('div', { class: 'palette-grid', style: { gridTemplateColumns: `repeat(${cols}, 26px)` } }, cells), label);
  document.body.append(el);
  const r = at instanceof Element ? at.getBoundingClientRect() : { left: at.x, right: at.x, top: at.y, bottom: at.y };
  const box = el.getBoundingClientRect();
  const x = Math.max(8, Math.min(r.left, window.innerWidth - box.width - 8));
  const y = r.bottom + 6 + box.height > window.innerHeight - 8 ? Math.max(8, r.top - box.height - 6) : r.bottom + 6;
  Object.assign(el.style, { left: `${x}px`, top: `${y}px` });

  function focus(i) {
    index = (i + cells.length) % cells.length;
    cells.forEach((c, k) => c.classList.toggle('is-active', k === index));
    label.textContent = labelOf(choices[index]);
  }
  function pick(i) {
    close();
    onPick(choices[i]);
  }
  const none = choices.indexOf(null);
  const onKey = (e) => {
    const moves = { ArrowRight: 1, ArrowLeft: -1, ArrowDown: cols, ArrowUp: -cols };
    if (e.key in moves) focus(Math.min(cells.length - 1, Math.max(0, index + moves[e.key])));
    else if (e.key === 'Enter' || e.key === ' ') pick(index);
    else if (e.key === 'Escape') close();
    else if ((e.key === 'Backspace' || e.key === 'Delete') && none >= 0) pick(none); // no color
    else return close(); // other keys go on to the page
    e.preventDefault();
    e.stopPropagation();
  };
  const onDown = (e) => {
    if (!el.contains(e.target)) close();
  };
  function close() {
    if (open?.el !== el) return;
    open = null;
    el.remove();
    document.removeEventListener('keydown', onKey, true);
    document.removeEventListener('mousedown', onDown, true);
    window.removeEventListener('blur', close);
  }
  document.addEventListener('keydown', onKey, true);
  document.addEventListener('mousedown', onDown, true);
  window.addEventListener('blur', close);
  open = { el, close };
  focus(index);
  return open;
}

/** Choose a color for these songs (at: an element or a { x, y } point) and stage it. */
export function pickColor(ids, { at } = {}) {
  const tracks = ids.map((id) => store.base.tracks.get(id)).filter((t) => store.canTag(t));
  if (!tracks.length) {
    toast(_('tags.nothingEditable'), { tone: 'danger' });
    return;
  }
  const values = new Set(tracks.map((t) => colorKey(colorOf(store.eff, t))));
  colorPicker({
    at: at ?? { x: window.innerWidth / 2 - 150, y: window.innerHeight / 3 },
    current: values.size === 1 ? [...values][0] : undefined,
    title: tracks.length > 1 ? _n(tracks.length, 'colors.forSongs') : null,
    onPick: (value) => commitColors(store.colorOps(tracks.map((t) => t.id), value)),
  });
}

/** Context-menu item "Color…" for these songs; the picker opens where the menu was. */
export function colorMenuItem(ids, e, { hint } = {}) {
  const n = ids.filter((id) => store.canTag(store.base.tracks.get(id))).length;
  const at = { x: e.clientX, y: e.clientY };
  return { label: n > 1 ? _n(n, 'colors.menuMany') : _('colors.menu'), hint, disabled: !n, action: () => pickColor(ids, { at }) };
}
