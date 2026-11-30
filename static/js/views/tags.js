// Song info view: every song's genre, comment and color, edited one at a time or many at once.
// Left: the genres (or comments, or colors) in the library with their counts; a click shows those songs, a
// drop of songs on one gives them that value. Right: the songs. Typing on a selected song starts editing the
// active column (Enter opens the palette for colors); Enter commits (and moves on), Tab switches column.
// Edits go into the plan; Apply to Serato writes them to Serato's library.
import { pickCrateDialog } from '../cratePicker.js';
import { commitColors, pickColor, swatch } from '../colors.js';
import { colorChanged, colorKey, colorLabel, colorOf, colorRank, effectivePath, liveTracks, norm, PALETTE, subtreeIds, tagChanged } from '../model.js';
import { noteMark, noteMenuItem } from '../notes.js';
import { player } from '../player.js';
import { tagText } from '../planText.js';
import { parseId, store } from '../store.js';
import { commitTags, createSuggest, editTagsDialog, looksLikeWebAddress, renameValueDialog, spellingGroups, unifySpellingsDialog } from '../tagEditor.js';
import { clear, contextMenu, fmt, h, prefs, revealInFinder, toast, VirtualList } from '../ui.js';
import { _, _n } from '../i18n.js';

const ROW = 40;
const FIELDS = ['genre', 'comments', 'color'];
const FIELD_LABEL = { genre: 'common.genre', comments: 'common.comment', color: 'common.color' };
const other = (f) => (f === 'genre' ? 'comments' : 'genre'); // Tab while typing: between the text columns
const isEmpty = (v) => v == null || v === '';
const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' });

export function createTagsView() {
  let field = prefs.get('tags.field', 'genre'); // the column typing edits, and the values listed on the left
  // Which songs are listed: all | empty | changed | web | value; empty and value name their field, so the
  // list stays the same when the active column changes.
  let filter = prefs.get('tags.filter', { kind: 'all' });
  let crate = prefs.get('tags.crate', null); // only the songs of this crate and the crates under it
  let sort = prefs.get('tags.sort', { by: 'artist', desc: false });
  let query = '';
  let valueQuery = '';
  let scoped = []; // songs in the crate scope (the left panel counts these)
  let rows = []; // songs shown: scope + filter + search, sorted
  const sel = new Set();
  let anchor = -1; // the row the keyboard is on
  let pivot = -1; // where a ⇧ selection starts
  let editor = null; // { field, ids, el, input, suggest } while a cell is being edited
  let dragging = null; // song ids dragged onto a value
  let stale = false; // the store changed while a cell was being edited: redraw when it closes

  // ---------- layout ----------
  const fieldSwitch = h('div', { class: 'segmented tags-field' });
  const valueFilter = h('input', {
    class: 'input input-sm source-filter',
    oninput: (e) => {
      valueQuery = e.target.value;
      renderValues();
    },
    onkeydown: (e) => {
      if (e.key === 'Escape') e.target.blur();
      e.stopPropagation();
    },
  });
  const valuesEl = h('div', { class: 'tags-values-list' });
  const valuesFoot = h('div', { class: 'tags-values-foot' });
  const valuesPanel = h('aside', { class: 'panel tags-values' }, h('div', { class: 'panel-head' }, fieldSwitch, valueFilter), valuesEl, valuesFoot);

  const titleEl = h('div', { class: 'crate-title' });
  const search = h('input', {
    class: 'input input-sm',
    placeholder: _('tags.searchSongs'),
    oninput: (e) => {
      query = e.target.value;
      renderSongs();
    },
    onkeydown: (e) => {
      if (e.key === 'Escape') e.target.blur();
      if (e.key === 'ArrowDown') {
        e.target.blur();
        if (!sel.size && rows[0]) selectOnly(0);
        e.preventDefault();
      }
      e.stopPropagation();
    },
  });
  const scopeEl = h('div', { class: 'tags-scope' });
  const headEl = h('div', { class: 'panel-head crate-head' }, titleEl, h('div', { class: 'toolbar' }, search, scopeEl));
  const selBar = h('div', { class: 'toolbar selbar' });
  const colHead = h('div', { class: 'trow trow-head trow-tags' });
  const vlist = new VirtualList({ rowHeight: ROW, renderRow, className: 'track-list tags-list' });
  const songsPanel = h('section', { class: 'panel tags-songs' }, headEl, selBar, colHead, vlist.el);
  const el = h('div', { class: 'view tags' }, valuesPanel, songsPanel);
  const offPlayer = player.onChange(() => vlist.render());

  // ---------- data ----------
  /** A song's value in a column: text for genre and comment, a color (null = none) for color. */
  const valueOf = (t, f = field) => (f === 'color' ? colorKey(colorOf(store.eff, t)) : store.tagOf(t, f));
  const anyChanged = (t) => tagChanged(store.eff, t, 'genre') || tagChanged(store.eff, t, 'comments') || colorChanged(store.eff, t);
  const matchesFilter = (t) => inFilter(t, filter);
  function inFilter(t, f) {
    const ff = f.field ?? field;
    switch (f.kind) {
      case 'empty':
        return isEmpty(valueOf(t, ff));
      case 'changed':
        return anyChanged(t);
      case 'web':
        return looksLikeWebAddress(valueOf(t, 'comments'));
      case 'value':
        return valueOf(t, ff) === f.value;
      default:
        return true;
    }
  }
  const sortKey = {
    artist: (a, b) => collator.compare(a.artist || '', b.artist || '') || collator.compare(a.title || a.fileName, b.title || b.fileName),
    title: (a, b) => collator.compare(a.title || a.fileName, b.title || b.fileName),
    bpm: (a, b) => (a.bpm || 0) - (b.bpm || 0),
    key: (a, b) => collator.compare(a.key || '', b.key || ''),
    genre: (a, b) => emptyLast(valueOf(a, 'genre'), valueOf(b, 'genre')),
    comments: (a, b) => emptyLast(valueOf(a, 'comments'), valueOf(b, 'comments')),
    color: (a, b) => colorRank(valueOf(a, 'color')) - colorRank(valueOf(b, 'color')), // as Serato sorts: picker order, none last
    added: (a, b) => (a.addedAt || 0) - (b.addedAt || 0),
  };
  function emptyLast(x, y) {
    if (!x !== !y) return x ? -1 : 1;
    return collator.compare(x, y);
  }

  function computeRows() {
    const eff = store.eff;
    let list = liveTracks(eff).filter((t) => store.canTag(t));
    if (crate != null && !eff.crates.has(crate)) setCrate(null, { render: false });
    if (crate != null) {
      const inScope = new Set(subtreeIds(eff, crate).flatMap((c) => eff.members.get(c) || []));
      list = list.filter((t) => inScope.has(t.id));
    }
    scoped = list;
    let shown = list.filter(matchesFilter);
    if (query.trim()) {
      const words = norm(query).split(' ').filter(Boolean);
      shown = shown.filter((t) => {
        const hay = norm(`${t.title} ${t.artist} ${t.remixer} ${t.fileName} ${valueOf(t, 'genre')} ${valueOf(t, 'comments')}`);
        return words.every((w) => hay.includes(w));
      });
    }
    const cmp = sortKey[sort.by] || sortKey.artist;
    shown.sort(sort.desc ? (a, b) => cmp(b, a) : cmp);
    rows = shown;
    const ids = new Set(rows.map((t) => t.id));
    for (const id of sel) if (!ids.has(id)) sel.delete(id);
    if (anchor >= rows.length) anchor = rows.length - 1;
  }

  // ---------- left: values ----------
  function setField(f) {
    if (f === field) return;
    field = f;
    prefs.set('tags.field', f);
    renderAll();
  }
  function setFilter(f, { render = true } = {}) {
    filter = f;
    prefs.set('tags.filter', f);
    if (render) renderAll();
  }
  function setCrate(id, { render = true } = {}) {
    crate = id;
    prefs.set('tags.crate', id);
    if (render) renderAll();
  }

  function renderValues() {
    clear(
      fieldSwitch,
      FIELDS.map((f) => h('button', { class: `seg ${f === field ? 'is-active' : ''}`, onclick: () => setField(f) }, _(FIELD_LABEL[f]))),
    );
    valueFilter.placeholder = _(field === 'genre' ? 'tags.filterGenres' : field === 'comments' ? 'tags.filterComments' : 'tags.filterColors');
    const counts = new Map();
    let empty = 0;
    let changed = 0;
    let web = 0;
    for (const t of scoped) {
      const v = valueOf(t);
      if (!isEmpty(v)) counts.set(v, (counts.get(v) || 0) + 1);
      else empty++;
      if (anyChanged(t)) changed++;
      if (looksLikeWebAddress(valueOf(t, 'comments'))) web++;
    }
    const q = norm(valueQuery);
    const isColor = field === 'color';
    let values = isColor
      ? // Serato's picker in its order (unused colors too, as places to drop songs), then any other colors found
        [...PALETTE.map(([value]) => value), ...[...counts.keys()].filter((v) => !PALETTE.some(([c]) => c === v))].map((value) => ({ value, n: counts.get(value) || 0 }))
      : [...counts].map(([value, n]) => ({ value, n })).sort((a, b) => b.n - a.n || collator.compare(a.value, b.value));
    if (q) values = values.filter((v) => norm(isColor ? colorLabel(v.value) : v.value).includes(q));
    // Comments are mostly one of a kind: list the shared ones; the rest are found by typing in the filter.
    const hidden = field === 'comments' && !q ? values.filter((v) => v.n < 2).length : 0;
    if (hidden) values = values.filter((v) => v.n >= 2);
    const isOn = (f) => filter.kind === f.kind && (filter.field ?? field) === (f.field ?? field) && (f.kind !== 'value' || filter.value === f.value);
    const item = (f, label, n, { cls = '', title } = {}) =>
      h(
        'button',
        {
          class: `source tags-value ${isOn(f) ? 'is-active' : ''} ${cls}`,
          title: title ?? label,
          onclick: () => setFilter(isOn(f) && f.kind !== 'all' ? { kind: 'all' } : f),
          ondblclick: f.kind === 'value' && f.field !== 'color' ? () => renameValue(f) : null,
          oncontextmenu: (e) => valueMenu(e, f, n),
          ondragover: (e) => dropOver(e, f),
          ondragleave: (e) => e.currentTarget.classList.remove('is-drop'),
          ondrop: (e) => dropOn(e, f),
        },
        h('span', { class: 'source-label' }, label),
        h('span', { class: 'count' }, n.toLocaleString()),
      );
    clear(
      valuesEl,
      q
        ? null
        : [
            item({ kind: 'all' }, _('tags.allSongs'), scoped.length),
            item({ kind: 'empty', field }, _(field === 'genre' ? 'tags.noGenre' : field === 'comments' ? 'tags.noComment' : 'colors.none'), empty, { cls: empty && !isColor ? 'is-warn' : '', title: _('tags.dropToClear') }),
            changed ? item({ kind: 'changed' }, _('tags.changedInPlan'), changed, { cls: 'is-changed' }) : null,
            field === 'comments' && web ? item({ kind: 'web' }, _('tags.webAddresses'), web, { cls: 'is-warn', title: _('tags.webAddressesHint') }) : null,
            h('div', { class: 'section-label' }, _n(counts.size, field === 'genre' ? 'tags.genreCount' : field === 'comments' ? 'tags.commentCount' : 'colors.count')),
          ],
      values.length
        ? values.map((v) =>
            isColor
              ? item({ kind: 'value', field, value: v.value }, [swatch(v.value), ' ', colorLabel(v.value)], v.n, { cls: v.n ? '' : 'is-unused', title: colorLabel(v.value) })
              : item({ kind: 'value', field, value: v.value }, v.value, v.n),
          )
        : q
          ? h('div', { class: 'muted small source-empty' }, _('tags.noValueMatches'))
          : null,
      hidden ? h('div', { class: 'muted small source-empty' }, _n(hidden, 'tags.uniqueComments')) : null,
    );
    const groups = field === 'genre' ? spellingGroups(store.tagValues('genre').values) : [];
    clear(
      valuesFoot,
      field === 'genre'
        ? h('button', { class: 'btn btn-sm btn-block', disabled: !groups.length, onclick: unifySpellingsDialog, title: groups.length ? _('tags.spellingsHint') : _('tags.noSpellings') }, _('tags.spellingsButtonLabel'), groups.length ? h('span', { class: 'count count-warn' }, groups.length) : null)
        : field === 'comments' && web
          ? h('button', { class: 'btn btn-sm btn-block', onclick: () => clearWebComments() }, _n(web, 'tags.clearWebButton'))
          : null,
      h('div', { class: 'muted small tags-drop-hint' }, _('tags.dropHint')),
    );
  }

  /** The songs in scope that a row of the left panel stands for. */
  const idsWith = (f) => scoped.filter((t) => inFilter(t, f)).map((t) => t.id);

  function renameValue(f) {
    renameValueDialog(f.field, f.value, idsWith(f));
  }
  function clearWebComments() {
    const ids = idsWith({ kind: 'web' });
    commitTags(store.tagOps(ids, 'comments', ''));
  }

  function valueMenu(e, f, n) {
    const ids = () => idsWith(f);
    if (f.field === 'color') {
      return contextMenu(e, [
        { label: _n(n, 'tags.showSongs'), action: () => setFilter(f) },
        { label: _n(n, 'tags.selectSongs'), action: () => (setFilter(f), selectAll()) },
        'sep',
        f.kind === 'empty' ? { label: _n(n, 'colors.setForMenu'), disabled: !n, action: () => (setFilter(f), selectAll(), startEdit('color')) } : null,
        f.kind === 'value' ? { label: _n(n, 'colors.clearTitle'), disabled: !n, danger: true, action: () => commitColors(store.colorOps(ids(), null)) } : null,
      ]);
    }
    contextMenu(e, [
      { label: _n(n, 'tags.showSongs'), action: () => setFilter(f) },
      { label: _n(n, 'tags.selectSongs'), action: () => (setFilter(f), selectAll()) },
      'sep',
      f.kind === 'value' ? { label: _n(n, f.field === 'genre' ? 'tags.renameGenreMenu' : 'tags.renameCommentMenu'), hint: _('tags.doubleClick'), action: () => renameValue(f) } : null,
      f.kind === 'empty' && f.field === 'genre' ? { label: _n(n, 'tags.setGenreForMenu'), action: () => (setFilter(f), selectAll(), startEdit('genre')) } : null,
      f.kind === 'value' || f.kind === 'web' ? { label: _n(n, f.kind === 'web' || f.field === 'comments' ? 'tags.clearCommentTitle' : 'tags.clearGenreTitle'), danger: true, action: () => commitTags(store.tagOps(ids(), f.kind === 'web' ? 'comments' : f.field, '')) } : null,
      f.kind === 'changed' ? { label: _n(n, 'tags.revertMenu'), action: () => revert(ids()) } : null,
    ]);
  }

  // ---------- dragging songs onto a value ----------
  function dropOver(e, f) {
    if (!dragging || !(f.kind === 'value' || f.kind === 'empty')) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = 'copy';
    e.currentTarget.classList.add('is-drop');
  }
  function dropOn(e, f) {
    e.currentTarget.classList.remove('is-drop');
    if (!dragging || !(f.kind === 'value' || f.kind === 'empty')) return;
    e.preventDefault();
    const ids = dragging;
    dragging = null;
    if (f.field === 'color') commitColors(store.colorOps(ids, f.kind === 'value' ? f.value : null));
    else commitTags(store.tagOps(ids, f.field, f.kind === 'value' ? f.value : ''));
  }

  // ---------- right: songs ----------
  function renderTitle() {
    const eff = store.eff;
    const ff = filter.field ?? field;
    const name =
      filter.kind === 'value'
        ? _(ff === 'genre' ? 'tags.titleGenre' : ff === 'comments' ? 'tags.titleComment' : 'tags.titleColor', { value: ff === 'color' ? colorLabel(filter.value) : filter.value })
        : filter.kind === 'empty'
          ? _(ff === 'genre' ? 'tags.noGenre' : ff === 'comments' ? 'tags.noComment' : 'colors.none')
          : filter.kind === 'changed'
            ? _('tags.changedInPlan')
            : filter.kind === 'web'
              ? _('tags.webAddresses')
              : _('tags.allSongs');
    clear(
      titleEl,
      h('h2', {}, name),
      h('div', { class: 'muted small' }, _n(rows.length, 'common.songs'), crate != null ? ` · ${_('tags.inCrate', { crate: eff.pathOf(crate) })}` : ''),
    );
    clear(
      scopeEl,
      crate != null
        ? h('span', { class: 'chip', title: eff.pathOf(crate) }, h('span', { class: 'ellipsis tags-scope-name' }, eff.crates.get(crate)?.name), h('button', { class: 'chip-x', title: _('tags.allCrates'), onclick: () => setCrate(null) }, '×'))
        : null,
      h('button', { class: 'btn btn-sm', onclick: pickScope }, crate != null ? _('tags.otherCrate') : _('tags.onlyCrate')),
    );
  }
  async function pickScope() {
    const id = await pickCrateDialog({ title: _('tags.pickCrate'), allowCreate: false });
    if (id != null) setCrate(parseId(id));
  }

  function renderHead() {
    const col = (by, label, cls = '', title = null) =>
      h(
        'button',
        {
          class: `th ${cls} ${sort.by === by ? 'is-sorted' : ''} ${by === field ? 'is-active-col' : ''}`,
          title,
          onclick: () => {
            sort = { by, desc: sort.by === by ? !sort.desc : false };
            prefs.set('tags.sort', sort);
            renderSongs();
          },
        },
        label,
        sort.by === by ? (sort.desc ? ' ↓' : ' ↑') : '',
      );
    clear(colHead, h('span'), col('color', '●', 'th-color', _('common.color')), col('artist', _('common.titleArtist')), col('bpm', 'BPM', 'num'), col('key', 'Key'), col('genre', _('common.genre')), col('comments', _('common.comment')), col('added', _('tags.added'), 'num'));
  }

  function renderSelBar() {
    const n = sel.size;
    const changed = [...sel].some((id) => {
      const t = store.base.tracks.get(id);
      return t && anyChanged(t);
    });
    clear(
      selBar,
      n
        ? [
            h('span', { class: 'muted' }, _n(n, 'crates.songsSelected')),
            h('button', { class: 'btn btn-sm', onclick: () => startEdit('genre'), title: field === 'genre' ? 'Enter' : '' }, _('tags.setGenre')),
            h('button', { class: 'btn btn-sm', onclick: () => startEdit('comments'), title: field === 'comments' ? 'Enter' : '' }, _('tags.setComment')),
            h('button', { class: 'btn btn-sm', onclick: (e) => pickColor([...sel], { at: e.currentTarget }), title: field === 'color' ? 'Enter' : '' }, _('colors.button')),
            h('button', { class: 'btn btn-sm', onclick: () => editTagsDialog([...sel], { focus: field === 'color' ? 'genre' : field }), title: '⌘I' }, _('tags.moreEdits')),
            changed ? h('button', { class: 'btn btn-sm', onclick: () => revert([...sel]) }, _('tags.revert')) : null,
            h('button', { class: 'btn btn-ghost btn-sm', onclick: () => (sel.clear(), renderSelBar(), vlist.render()) }, _('crates.deselect')),
          ]
        : h('span', { class: 'muted small' }, _(field === 'genre' ? 'tags.selectHintGenre' : field === 'comments' ? 'tags.selectHintComment' : 'tags.selectHintColor')),
    );
  }

  function renderRow(t, i) {
    const eff = store.eff;
    const cell = (f) => {
      const v = valueOf(t, f);
      const changed = tagChanged(eff, t, f);
      return h(
        'span',
        {
          class: `tag-cell ${changed ? 'is-changed' : ''} ${f === field ? 'is-active-col' : ''}`,
          dataset: { field: f },
          title: changed ? _('tags.wasValue', { now: tagText(v), was: tagText(t[f] ?? '') }) : v,
        },
        v || h('span', { class: 'muted' }, '—'),
      );
    };
    const changed = anyChanged(t);
    const recolored = colorChanged(eff, t);
    const color = colorOf(eff, t);
    return h(
      'div',
      {
        class: `trow trow-tags ${sel.has(t.id) ? 'is-selected' : ''}`,
        dataset: { i },
        draggable: true,
        onclick: (e) => clickRow(e, i),
        ondblclick: (e) => {
          const f = e.target.closest('[data-field]')?.dataset.field;
          if (f) startEdit(f);
          else player.play(t);
        },
        oncontextmenu: (e) => rowMenu(e, t, i),
        ondragstart: (e) => {
          if (!sel.has(t.id)) selectOnly(i);
          dragging = [...sel];
          e.dataTransfer.effectAllowed = 'copy';
          e.dataTransfer.setData('text/plain', _n(sel.size, 'common.songs'));
        },
        ondragend: () => (dragging = null),
      },
      h('span', { class: 'trow-status' }, player.isCurrent(`t${t.id}`) ? (player.playing ? '♪' : '❚❚') : changed ? h('span', { class: 'dot dot-edit', title: _('tags.changedInPlan') }) : ''),
      h(
        'span',
        { class: `color-cell ${field === 'color' ? 'is-active-col' : ''} ${recolored ? 'is-changed' : ''}`, dataset: { field: 'color' } },
        swatch(color, {
          title: recolored ? _('tags.wasValue', { now: colorLabel(color), was: colorLabel(t.color) }) : colorLabel(color),
          onclick: (e) => {
            if (!sel.has(t.id)) selectOnly(i);
            vlist.render();
            pickColor([...sel], { at: e.currentTarget });
          },
        }),
      ),
      h('div', { class: 'trow-main' }, h('div', { class: 'trow-title' }, noteMark({ track: t }), t.title || t.fileName), h('div', { class: 'trow-sub' }, t.artist || '—')),
      h('span', { class: 'num' }, fmt.bpm(t.bpm)),
      h('span', {}, t.key || '–'),
      cell('genre'),
      cell('comments'),
      h('span', { class: 'num muted small' }, fmt.date(t.addedAt)),
    );
  }

  function renderSongs() {
    stopEdit();
    computeRows();
    renderTitle();
    renderHead();
    renderSelBar();
    vlist.setItems(rows, h('div', { class: 'empty' }, query ? _('tags.noSongMatches') : _('tags.noSongs')));
  }

  function renderAll() {
    stopEdit();
    stale = false;
    computeRows();
    renderValues();
    renderTitle();
    renderHead();
    renderSelBar();
    vlist.setItems(rows, h('div', { class: 'empty' }, query ? _('tags.noSongMatches') : _('tags.noSongs')));
  }

  // ---------- selection ----------
  function selectOnly(i) {
    sel.clear();
    if (rows[i]) sel.add(rows[i].id);
    anchor = pivot = i;
    renderSelBar();
    vlist.scrollToIndex(i);
  }
  function selectAll() {
    for (const t of rows) sel.add(t.id);
    renderSelBar();
    vlist.render();
  }
  /** Select from the pivot to row i (⇧-click, ⇧↑ ⇧↓); keep: also keep what was selected (⌘⇧-click). */
  function selectRange(i, keep = false) {
    const from = pivot >= 0 ? pivot : Math.max(anchor, 0);
    if (!keep) sel.clear();
    for (let k = Math.min(from, i); k <= Math.max(from, i); k++) sel.add(rows[k].id);
    anchor = i;
  }
  function clickRow(e, i) {
    if (e.shiftKey && anchor >= 0) selectRange(i, e.metaKey);
    else if (e.metaKey || e.ctrlKey) {
      if (sel.has(rows[i].id)) sel.delete(rows[i].id);
      else sel.add(rows[i].id);
      anchor = pivot = i;
    } else {
      sel.clear();
      sel.add(rows[i].id);
      anchor = pivot = i;
    }
    renderSelBar();
    vlist.render();
  }
  function moveSel(delta, extend) {
    if (!rows.length) return;
    const i = Math.min(rows.length - 1, Math.max(0, (anchor < 0 ? (delta > 0 ? -1 : rows.length) : anchor) + delta));
    if (extend) {
      selectRange(i);
      renderSelBar();
      vlist.scrollToIndex(i);
    } else selectOnly(i);
  }
  /** The selected songs in list order (the first one is where the editor opens). */
  const selectedRows = () => rows.map((t, i) => [t, i]).filter(([t]) => sel.has(t.id));

  function rowMenu(e, t, i) {
    if (!sel.has(t.id)) {
      selectOnly(i);
      vlist.render();
    }
    const ids = [...sel];
    const n = ids.length;
    const changed = ids.some((id) => anyChanged(store.base.tracks.get(id)));
    contextMenu(e, [
      { label: player.isCurrent(`t${t.id}`) && player.playing ? _('common.pause') : _('common.play'), hint: _('common.space'), action: () => player.toggle(t) },
      { label: _('common.showInFinder'), disabled: !t.exists, action: () => revealInFinder(effectivePath(store.eff, t)) },
      noteMenuItem({ track: t }),
      'sep',
      { label: _n(n, 'tags.setGenreMenu'), hint: field === 'genre' ? 'Enter' : null, action: () => startEdit('genre') },
      { label: _n(n, 'tags.setCommentMenu'), hint: field === 'comments' ? 'Enter' : null, action: () => startEdit('comments') },
      { label: n > 1 ? _n(n, 'colors.menuMany') : _('colors.menu'), hint: field === 'color' ? 'Enter' : null, action: () => pickColor(ids, { at: { x: e.clientX, y: e.clientY } }) },
      { label: _('tags.editMenu'), hint: '⌘I', action: () => editTagsDialog(ids, { focus: field === 'color' ? 'genre' : field }) },
      'sep',
      { label: _n(n, 'tags.clearGenreTitle'), action: () => commitTags(store.tagOps(ids, 'genre', '')) },
      { label: _n(n, 'tags.clearCommentTitle'), action: () => commitTags(store.tagOps(ids, 'comments', '')) },
      { label: _n(n, 'colors.clearTitle'), action: () => commitColors(store.colorOps(ids, null)) },
      changed ? { label: _n(n, 'tags.revertMenu'), action: () => revert(ids) } : null,
    ]);
  }

  function revert(ids) {
    const n = store.revertTags(ids);
    if (n) toast(_n(n, 'tags.reverted'));
  }

  // ---------- editing in the list ----------
  /**
   * Edit `f` of the selected songs in place, over the first selected song's cell. initial: the text to start
   * with (a typed character), else the songs' common value.
   */
  function startEdit(f, { initial = null } = {}) {
    stopEdit();
    const chosen = selectedRows();
    if (!chosen.length) return;
    if (f !== field) {
      field = f; // the list stays (filters name their field); the left side shows this field's values
      prefs.set('tags.field', f);
      renderAll();
      return startEdit(f, { initial });
    }
    const [, i] = chosen[0];
    vlist.scrollToIndex(i);
    const cellEl = vlist.rows.querySelector(`.trow[data-i="${i}"] [data-field="${f}"]`);
    if (!cellEl) return;
    const ids = chosen.map(([t]) => t.id);
    if (f === 'color') return pickColor(ids, { at: cellEl });
    const values = new Set(chosen.map(([t]) => valueOf(t, f)));
    const common = values.size === 1 ? [...values][0] : null;
    const input = h('input', {
      class: 'input input-sm',
      value: initial ?? common ?? '',
      placeholder: common == null ? _n(ids.length, 'tags.mixedPlaceholder') : '',
      spellcheck: false,
      autocomplete: 'off',
    });
    const suggest = f === 'genre' ? createSuggest(input, { onAccept: () => commit() }) : null;
    const width = Math.min(vlist.el.clientWidth - 16, Math.max(cellEl.offsetWidth + 12, f === 'genre' ? 240 : 340));
    const left = Math.max(8, Math.min(cellEl.offsetLeft - 6, vlist.el.clientWidth - 8 - width));
    const up = i * ROW - vlist.el.scrollTop > vlist.el.clientHeight - 300;
    const box = h(
      'div',
      { class: `cell-editor ${up ? 'opens-up' : ''}`, style: { top: `${i * ROW + 6}px`, left: `${left}px`, width: `${width}px` } },
      h('div', { class: 'picker' }, input, suggest?.el),
      ids.length > 1 ? h('span', { class: 'pill cell-editor-count' }, _n(ids.length, 'common.songs')) : null,
    );
    vlist.el.append(box);
    editor = { field: f, ids, box, input, suggest };
    let done = false;
    function commit({ next = ids.length === 1 ? 1 : 0, then = null } = {}) {
      if (done) return;
      done = true;
      const value = input.value;
      const at = i;
      stopEdit();
      // A field with mixed values that was left empty changes nothing.
      const ops = common == null && value === '' ? [] : store.tagOps(ids, f, value);
      if (ops.length) commitTags(ops); // the list is redrawn right away (the song may leave it, e.g. "No genre")
      else if (stale) renderAll();
      if (next) {
        const now = rows.findIndex((t) => t.id === ids[0]);
        // Still listed: the next one after it. Gone from the list: the song that took its place.
        const to = now >= 0 ? now + next : next > 0 ? at : at - 1;
        if (rows.length) selectOnly(Math.min(rows.length - 1, Math.max(0, to)));
        vlist.render();
      } else vlist.render();
      if (then) then();
    }
    input.addEventListener('keydown', (e) => {
      if (e.isComposing) return;
      e.stopPropagation(); // the view's own keys (Delete, letters…) stay out while typing
      if (suggest?.hasChoice() && (e.key === 'Enter' || e.key === 'Tab')) {
        e.preventDefault();
        suggest.accept(); // commits (onAccept)
        if (e.key === 'Tab') startEdit(other(f));
        return;
      }
      if (suggest?.handleKey(e)) return e.preventDefault();
      if (e.key === 'Enter') {
        e.preventDefault();
        commit({ next: e.shiftKey ? -1 : ids.length === 1 ? 1 : 0 });
      } else if (e.key === 'Tab') {
        e.preventDefault();
        commit({ next: 0, then: () => startEdit(other(f)) });
      } else if (e.key === 'Escape') {
        e.preventDefault();
        done = true;
        stopEdit();
        if (stale) renderAll();
        else vlist.render();
      }
    });
    input.addEventListener('blur', () => setTimeout(() => editor?.input === input && commit({ next: 0 }), 0));
    input.focus();
    if (initial == null) input.select();
    else {
      input.setSelectionRange(input.value.length, input.value.length);
      suggest?.show(); // typing started this edit: suggest right away
    }
  }
  function stopEdit() {
    if (!editor) return;
    const { box } = editor;
    editor = null;
    box.remove();
  }

  function clearSelected() {
    const ids = [...sel];
    if (!ids.length) return;
    if (field === 'color') return commitColors(store.colorOps(ids, null));
    const ops = store.tagOps(ids, field, '');
    if (!ops.length) return toast(_('tags.nothingChanges'));
    commitTags(ops);
  }

  renderAll();

  return {
    el,
    title: _('tab.songInfo'),
    update() {
      if (editor) stale = true; // redrawing now would close the editor
      else renderAll();
    },
    onKey(e) {
      if (editor) return false;
      const plain = !e.metaKey && !e.ctrlKey && !e.altKey;
      if ((e.metaKey || e.ctrlKey) && e.key === 'a') {
        selectAll();
        return true;
      }
      if ((e.metaKey || e.ctrlKey) && e.key === 'i') {
        if (sel.size) editTagsDialog([...sel], { focus: field === 'color' ? 'genre' : field });
        return true;
      }
      if ((e.metaKey || e.ctrlKey) && e.key === 'f') {
        search.focus();
        search.select();
        return true;
      }
      if (!plain && !(e.shiftKey && !e.metaKey && !e.ctrlKey && !e.altKey)) return false;
      switch (e.key) {
        case 'ArrowDown':
        case 'ArrowUp':
          moveSel(e.key === 'ArrowDown' ? 1 : -1, e.shiftKey);
          return true;
        case 'Enter':
        case 'F2':
          startEdit(field);
          return true;
        case 'Tab':
          setField(FIELDS[(FIELDS.indexOf(field) + (e.shiftKey ? FIELDS.length - 1 : 1)) % FIELDS.length]);
          return true;
        case 'Backspace':
        case 'Delete':
          clearSelected();
          return true;
        case ' ': {
          const t = rows.find((x) => sel.has(x.id)) || rows[0];
          if (t) player.toggle(t);
          return true;
        }
        case 'Escape':
          if (sel.size) {
            sel.clear();
            renderSelBar();
            vlist.render();
          }
          return true;
        default:
          // Typing on a selected song starts editing the active column with that character.
          if (e.key.length === 1 && sel.size && field !== 'color') {
            startEdit(field, { initial: e.key });
            return true;
          }
          return false;
      }
    },
    destroy() {
      stopEdit();
      offPlayer();
      vlist.destroy();
    },
  };
}
