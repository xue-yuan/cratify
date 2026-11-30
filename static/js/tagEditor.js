// Editing songs' genre and comment: genre suggestions while typing, the edit dialog for one or many songs,
// renaming a value everywhere, and unifying spellings of the same genre. Every edit is a setTag op in the
// plan; Apply to Serato writes it to Serato's library (the tags inside the music files stay as they are).
import { colorChangeTitle, swatch } from './colors.js';
import { cleanTag, colorKey, colorLabel, colorOf, PALETTE, TAG_MAX } from './model.js';
import { tagText } from './planText.js';
import { store } from './store.js';
import { clear, h, modal, toast } from './ui.js';
import { _, _n } from './i18n.js';

// ---------- genre suggestions ----------
/**
 * A list of the library's genres under `input`, best matches first. ↑ ↓ choose, Enter / Tab take the
 * highlighted one (handleKey), a click takes it too. Typing a prefix of a genre highlights that genre;
 * "Use "…"" at the end keeps exactly what was typed. The list shows once typing starts (or on ↓), so it
 * does not cover the rest of a dialog when the field is merely focused.
 */
export function createSuggest(input, { onAccept } = {}) {
  let items = [];
  let active = -1;
  let open = false;
  let armed = false; // typed (or ↓) since the field got the focus
  const list = h('div', { class: 'picker-results suggest', hidden: true });

  function refresh() {
    const q = cleanTag(input.value);
    const key = q.toLowerCase();
    const { values } = store.tagValues('genre');
    let matches;
    if (!key) matches = values.slice(0, 8).map((v) => v.value);
    else {
      const rank = (v) => {
        const s = v.toLowerCase();
        if (s === key) return 0;
        if (s.startsWith(key)) return 1;
        if (s.split(/[^\p{L}\p{N}]+/u).some((w) => w.startsWith(key))) return 2;
        return s.includes(key) ? 3 : 9;
      };
      matches = values
        .map((v) => ({ ...v, r: rank(v.value) }))
        .filter((v) => v.r < 9)
        .sort((a, b) => a.r - b.r || b.n - a.n)
        .slice(0, 8)
        .map((v) => v.value);
    }
    items = matches.map((value) => ({ value }));
    if (q && !matches.includes(q)) items.push({ value: q, typed: true });
    // A genre that starts like the text (any case) is what was meant; otherwise keep the text as typed.
    const best = key ? items.findIndex((it) => !it.typed && it.value.toLowerCase().startsWith(key)) : -1;
    active = best >= 0 ? best : items.findIndex((it) => it.typed);
    open = armed && document.activeElement === input && items.length > 0;
    list.hidden = !open;
    const counts = store.tagValues('genre').byKey;
    list.replaceChildren(
      ...items.map((it, i) =>
        h(
          'div',
          {
            class: `picker-item ${i === active ? 'is-active' : ''} ${it.typed ? 'is-create' : ''}`,
            onmousedown: (e) => {
              e.preventDefault(); // keep the focus in the input
              accept(i);
            },
            onmousemove: () => {
              if (active !== i) {
                active = i;
                paint();
              }
            },
          },
          it.typed ? _('tags.useTyped', { value: it.value }) : h('span', { class: 'grow ellipsis' }, it.value),
          it.typed ? null : h('span', { class: 'muted small' }, counts.get(it.value) || ''),
        ),
      ),
    );
  }
  const paint = () => [...list.children].forEach((el, i) => el.classList.toggle('is-active', i === active));

  function accept(i = active) {
    const it = items[i];
    if (!it) return false;
    input.value = it.value;
    close();
    onAccept?.(it.value);
    return true;
  }
  function close() {
    open = false;
    armed = false;
    list.hidden = true;
  }
  /** Show the list now (typing has started, or ↓ asked for it). */
  function show() {
    armed = true;
    refresh();
  }

  input.addEventListener('input', show);
  input.addEventListener('blur', close);

  return {
    el: list,
    isOpen: () => open,
    hasChoice: () => open && active >= 0,
    accept,
    close,
    show,
    /** ↑ ↓ Enter Tab Esc while the list is open (↓ also opens it). Returns true when it used the key. */
    handleKey(e) {
      if (!open && e.key === 'ArrowDown' && !e.isComposing) {
        show();
        return open;
      }
      if (!open) return false;
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        active = (active + (e.key === 'ArrowDown' ? 1 : items.length - 1 + (active < 0 ? 1 : 0))) % items.length;
        paint();
        return true;
      }
      if ((e.key === 'Enter' || e.key === 'Tab') && active >= 0) return accept();
      if (e.key === 'Escape') {
        close();
        return true;
      }
      return false;
    },
  };
}

// ---------- texts ----------
/** "House 8 · Tech House 4 · +2" for the values these songs have now. */
function valueSummary(tracks, field) {
  const counts = new Map();
  for (const t of tracks) {
    const v = store.tagOf(t, field);
    counts.set(v, (counts.get(v) || 0) + 1);
  }
  const top = [...counts].sort((a, b) => b[1] - a[1]);
  const text = top.slice(0, 3).map(([v, n]) => `${tagText(v)} ${n}`).join(' · ');
  return top.length > 3 ? `${text}${_n(top.length - 3, 'summary.moreValues')}` : text;
}

/** The title of a change that edits genres, comments and / or colors (stored as data, see Store.commit). */
export function tagChangeTitle(ops) {
  const songs = new Set(ops.map((o) => o.asset)).size;
  const colorOps = ops.filter((o) => o.type === 'setColor');
  if (colorOps.length === ops.length) return colorChangeTitle(ops);
  if (colorOps.length) return { key: 'tags.editedSongs', n: songs };
  const fields = new Set(ops.map((o) => o.field));
  if (fields.size > 1) return { key: 'tags.editedSongs', n: songs };
  if (fields.has('genre')) {
    const values = new Set(ops.map((o) => o.value));
    if (values.size === 1) {
      const [value] = values;
      return value ? { key: 'tags.setGenreTitle', n: songs, params: { value } } : { key: 'tags.clearGenreTitle', n: songs };
    }
    return { key: 'tags.genresEdited', n: songs };
  }
  return ops.every((o) => !o.value) ? { key: 'tags.clearCommentTitle', n: songs } : { key: 'tags.commentsEdited', n: songs };
}

/** Stage ops that edit genres / comments as one change; tells when nothing would change. */
export function commitTags(ops, { silent = false } = {}) {
  if (!ops.length) {
    if (!silent) toast(_('tags.nothingChanges'));
    return null;
  }
  return store.commit(tagChangeTitle(ops), ops);
}

// ---------- the edit dialog ----------
const COMMENT_MODES = [
  ['set', 'tags.modeSet'],
  ['prepend', 'tags.modePrepend'],
  ['append', 'tags.modeAppend'],
  ['replace', 'tags.modeReplace'],
  ['clear', 'tags.modeClear'],
];

/** Find `find` in `text` and put `repl` there, every time; letter case counts only with matchCase. */
export function replaceText(text, find, repl, matchCase) {
  if (!find) return text;
  const escaped = find.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  return text.replace(new RegExp(escaped, matchCase ? 'g' : 'gi'), () => repl);
}

/** What the comment fields ask for: a function (current comment) → new comment, or null for no change. */
export function commentEdit({ mode, text = '', find = '', repl = '', matchCase = false, touched = false }) {
  const add = cleanTag(text);
  switch (mode) {
    case 'set':
      return touched ? () => text : null;
    case 'prepend':
      return add ? (cur) => (cur ? `${add} ${cur}` : add) : null;
    case 'append':
      return add ? (cur) => (cur ? `${cur} ${add}` : add) : null;
    case 'replace':
      return find ? (cur) => replaceText(cur, find, repl, matchCase) : null;
    case 'clear':
      return () => '';
    default:
      return null;
  }
}

/**
 * Edit the genre and comment of these songs. With several songs, a field left alone stays as each song
 * has it. Resolves to the staged change, or null.
 */
export function editTagsDialog(ids, { focus = 'genre' } = {}) {
  const tracks = ids.map((id) => store.base.tracks.get(id)).filter((t) => store.canTag(t));
  if (!tracks.length) {
    toast(_('tags.nothingEditable'), { tone: 'danger' });
    return Promise.resolve(null);
  }
  const songIds = tracks.map((t) => t.id);
  const n = tracks.length;
  const common = (field) => {
    const values = new Set(tracks.map((t) => store.tagOf(t, field)));
    return values.size === 1 ? [...values][0] : null;
  };

  // genre
  const genreCommon = common('genre');
  let genreTouched = false;
  let genreCleared = false; // the Clear button: empty means "no genre" even when the songs' genres differ
  const genre = h('input', {
    class: 'input',
    value: genreCommon ?? '',
    placeholder: genreCommon == null ? _('tags.keepEachGenre') : _('tags.noGenrePlaceholder'),
    spellcheck: false,
    autocomplete: 'off',
    maxLength: TAG_MAX,
  });
  const suggest = createSuggest(genre, { onAccept: () => ((genreTouched = true), preview()) });
  genre.addEventListener('input', () => ((genreTouched = true), (genreCleared = false), preview()));
  genre.addEventListener('keydown', (e) => {
    if (suggest.handleKey(e)) {
      e.preventDefault();
      e.stopPropagation();
    }
  });

  // comment
  const commentCommon = common('comments');
  let commentTouched = false;
  let mode = 'set';
  const comment = h('input', {
    class: 'input',
    value: commentCommon ?? '',
    placeholder: commentCommon == null ? _('tags.keepEachComment') : _('tags.noCommentPlaceholder'),
    spellcheck: false,
    autocomplete: 'off',
    maxLength: TAG_MAX,
    oninput: () => ((commentTouched = true), preview()),
  });
  const find = h('input', { class: 'input', placeholder: _('tags.find'), spellcheck: false, oninput: () => preview() });
  const repl = h('input', { class: 'input', placeholder: _('tags.replaceWith'), spellcheck: false, oninput: () => preview() });
  const matchCase = h('input', { type: 'checkbox', onchange: () => preview() });
  const modeSelect = h(
    'select',
    {
      class: 'input input-sm',
      onchange: (e) => {
        mode = e.target.value;
        if (mode === 'set') comment.value = commentCommon ?? '';
        else comment.value = '';
        commentTouched = false;
        layoutComment();
        preview();
        (mode === 'replace' ? find : comment).focus();
      },
    },
    COMMENT_MODES.map(([m, label]) => h('option', { value: m }, _(label))),
  );
  const commentFields = h('div', { class: 'tag-fields' });
  function layoutComment() {
    if (mode === 'replace') clear(commentFields, find, repl, h('label', { class: 'check' }, matchCase, _('tags.matchCase')));
    else if (mode === 'clear') clear(commentFields, h('div', { class: 'muted small' }, _n(n, 'tags.clearCommentTitle')));
    else {
      comment.placeholder = mode === 'set' ? (commentCommon == null ? _('tags.keepEachComment') : _('tags.noCommentPlaceholder')) : _('tags.textToAdd');
      clear(commentFields, comment);
    }
  }
  layoutComment();

  // color: left alone unless a color is clicked (clicking it again leaves it alone again)
  const colorValues = new Set(tracks.map((t) => colorKey(colorOf(store.eff, t))));
  const colorCommon = colorValues.size === 1 ? [...colorValues][0] : undefined;
  let colorChoice; // undefined: keep each song's color
  const colorCells = [...PALETTE.map(([value]) => value), null].map((value) =>
    h(
      'button',
      {
        type: 'button',
        class: 'palette-cell',
        title: colorLabel(value),
        onclick: () => {
          colorChoice = colorChoice !== undefined && colorKey(colorChoice) === colorKey(value) ? undefined : value;
          paintColors();
          preview();
        },
      },
      swatch(value),
    ),
  );
  const colorNow = h('div', { class: 'muted small tag-now' });
  function paintColors() {
    const shown = colorChoice !== undefined ? colorChoice : colorCommon;
    [...PALETTE.map(([value]) => value), null].forEach((value, i) => {
      colorCells[i].classList.toggle('is-current', shown !== undefined && colorKey(shown) === colorKey(value));
      colorCells[i].classList.toggle('is-chosen', colorChoice !== undefined && colorKey(colorChoice) === colorKey(value));
    });
    colorNow.textContent =
      colorChoice !== undefined
        ? _('colors.willBe', { color: colorLabel(colorChoice) })
        : n > 1 && colorCommon === undefined
          ? _('tags.now', { values: [...colorValues].map((v) => colorLabel(v)).slice(0, 4).join(' · ') })
          : _('colors.keepHint');
  }

  const previewEl = h('div', { class: 'tag-preview' });
  let ops = [];
  function preview() {
    // With different values, an empty field keeps each song's own (as its placeholder says).
    const genreSet = genreTouched && (cleanTag(genre.value) !== '' || genreCommon != null || genreCleared);
    const commentSet = commentTouched && (cleanTag(comment.value) !== '' || commentCommon != null);
    ops = [
      ...(colorChoice !== undefined ? store.colorOps(songIds, colorChoice) : []),
      ...(genreSet ? store.tagOps(songIds, 'genre', genre.value) : []),
      ...(() => {
        const fn = commentEdit({ mode, text: comment.value, find: find.value, repl: repl.value, matchCase: matchCase.checked, touched: commentSet });
        return fn ? store.tagOps(songIds, 'comments', fn) : [];
      })(),
    ];
    const bySong = new Map();
    for (const op of ops) bySong.set(op.asset, { ...bySong.get(op.asset), [op.type === 'setColor' ? 'color' : op.field]: op.value });
    const rows = [...bySong].slice(0, 6).map(([id, change]) => {
      const t = store.base.tracks.get(id);
      const line = (field) =>
        field in change ? h('div', { class: 'tag-diff' }, h('span', { class: 'muted' }, _(field === 'genre' ? 'common.genre' : 'common.comment')), ' ', h('s', {}, tagText(store.tagOf(t, field))), ' → ', h('strong', {}, tagText(change[field]))) : null;
      const colorLine =
        'color' in change
          ? h('div', { class: 'tag-diff' }, h('span', { class: 'muted' }, _('common.color')), ' ', swatch(colorOf(store.eff, t)), ' ', h('s', {}, colorLabel(colorOf(store.eff, t))), ' → ', swatch(change.color), ' ', h('strong', {}, colorLabel(change.color)))
          : null;
      return h('li', {}, h('div', { class: 'ellipsis' }, store.trackLabel(id)), line('genre'), line('comments'), colorLine);
    });
    clear(
      previewEl,
      bySong.size
        ? [h('div', { class: 'small' }, _n(bySong.size, 'tags.willChange')), h('ul', {}, rows), bySong.size > rows.length ? h('div', { class: 'muted small' }, _n(bySong.size - rows.length, 'tags.andMore')) : null]
        : h('div', { class: 'muted small' }, _('tags.noChangeYet')),
    );
    saveBtn.disabled = !bySong.size;
  }

  let saveBtn;
  const save = (close) => {
    if (!ops.length) return;
    close(commitTags(ops));
  };
  const title = n === 1 ? _('tags.editOne', { song: store.trackLabel(songIds[0]) }) : _n(n, 'tags.editMany');
  const done = modal({
    title,
    wide: true,
    className: 'tag-dialog',
    body: [
      h(
        'div',
        { class: 'tag-section' },
        h('div', { class: 'row-between' }, h('label', { class: 'section-label' }, _('common.genre')), h('button', { class: 'btn btn-ghost btn-xs', onclick: () => ((genre.value = ''), (genreTouched = true), (genreCleared = true), preview(), genre.focus()) }, _('tags.clear'))),
        h('div', { class: 'picker' }, genre, suggest.el),
        n > 1 ? h('div', { class: 'muted small tag-now' }, _('tags.now', { values: valueSummary(tracks, 'genre') })) : null,
      ),
      h(
        'div',
        { class: 'tag-section' },
        h('div', { class: 'row-between' }, h('label', { class: 'section-label' }, _('common.comment')), modeSelect),
        commentFields,
        n > 1 ? h('div', { class: 'muted small tag-now' }, _('tags.now', { values: valueSummary(tracks, 'comments') })) : null,
      ),
      h('div', { class: 'tag-section' }, h('label', { class: 'section-label' }, _('common.color')), h('div', { class: 'palette-grid palette-inline' }, colorCells), colorNow),
      previewEl,
      h('p', { class: 'muted small' }, _('tags.dialogNote')),
    ],
    actions: (close) => [
      h('button', { class: 'btn', onclick: () => close(null) }, _('common.cancel')),
      (saveBtn = h('button', { class: 'btn btn-primary', disabled: true, onclick: () => save(close) }, _('tags.addToPlan'))),
    ],
    onKey: (e, close) => {
      if (e.key === 'Enter' && !e.isComposing && !suggest.hasChoice()) {
        e.preventDefault();
        save(close);
      }
    },
  });
  paintColors();
  preview();
  requestAnimationFrame(() => {
    const el = focus === 'comments' ? comment : genre;
    el.focus();
    el.select();
  });
  return done;
}

/** Context-menu item that opens the dialog for these songs. */
export function tagMenuItem(ids, { hint } = {}) {
  const n = ids.filter((id) => store.canTag(store.base.tracks.get(id))).length;
  return { label: n > 1 ? _n(n, 'tags.editMenuMany') : _('tags.editMenu'), hint, disabled: !n, action: () => editTagsDialog(ids) };
}

// ---------- one value everywhere ----------
/**
 * Change every song with `from` (in `field`) to a new value: rename a genre, merge it into another, or
 * clear a comment. ids: the songs that have it (in the view's scope).
 */
export function renameValueDialog(field, from, ids) {
  const input = h('input', { class: 'input', value: from, spellcheck: false, autocomplete: 'off', maxLength: TAG_MAX });
  const suggest = field === 'genre' ? createSuggest(input) : null;
  input.addEventListener('keydown', (e) => {
    if (suggest?.handleKey(e)) {
      e.preventDefault();
      e.stopPropagation();
    }
  });
  const note = h('div', { class: 'muted small tag-now' });
  const showNote = () => {
    const to = cleanTag(input.value);
    const into = to !== from && store.tagValues(field).byKey.get(to);
    note.textContent = into ? _n(into, 'tags.mergesInto', { value: to }) : '';
  };
  input.addEventListener('input', showNote);
  const save = (close) => close(commitTags(store.tagOps(ids, field, input.value)));
  const done = modal({
    title: _n(ids.length, field === 'genre' ? 'tags.renameGenreTitle' : 'tags.renameCommentTitle', { value: from }),
    body: [h('div', { class: 'picker' }, input, suggest?.el), note, h('p', { class: 'muted small' }, _('tags.renameHint'))],
    actions: (close) => [
      h('button', { class: 'btn', onclick: () => close(null) }, _('common.cancel')),
      h('button', { class: 'btn btn-primary', onclick: () => save(close) }, _('tags.addToPlan')),
    ],
    onKey: (e, close) => {
      if (e.key === 'Enter' && !e.isComposing && !suggest?.hasChoice()) {
        e.preventDefault();
        save(close);
      }
    },
  });
  requestAnimationFrame(() => input.select());
  return done;
}

// ---------- spellings of the same genre ----------
/** Genres that differ only in letter case, spaces or punctuation: "Hip-Hop" / "hip hop", "K-Pop" / "k-pop". */
export function spellingGroups(values) {
  const groups = new Map();
  for (const v of values) {
    const key = v.value.normalize('NFKC').toLowerCase().replace(/[^\p{L}\p{N}]+/gu, '');
    if (!key) continue;
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(v);
  }
  return [...groups.values()]
    .filter((g) => g.length > 1)
    .map((g) => g.sort((a, b) => preference(b) - preference(a) || b.n - a.n))
    .sort((a, b) => total(b) - total(a));
}
const total = (g) => g.reduce((n, v) => n + v.n, 0);
/**
 * Which spelling to suggest keeping: the most used, but a spelling in Title Case ("Hip-Hop", "Rap") counts
 * half as much again, and one in capitals only ("HARDHOUSE") half: "Rap" 22 beats "rap" 32.
 */
function preference({ value, n }) {
  const words = value.split(/[^\p{L}\p{N}]+/u).filter((w) => /\p{L}/u.test(w));
  const caps = value === value.toUpperCase() && value !== value.toLowerCase() && value.replace(/[^\p{L}]/gu, '').length > 3;
  const title = !caps && words.length > 0 && words.every((w) => w[0] === w[0].toUpperCase() && w[0] !== w[0].toLowerCase());
  return n * (title ? 1.5 : 1) * (caps ? 0.5 : 1);
}

/** Pick one spelling per group (the most used by default); the songs with the others get it. */
export function unifySpellingsDialog() {
  const groups = spellingGroups(store.tagValues('genre').values);
  if (!groups.length) {
    toast(_('tags.noSpellings'));
    return Promise.resolve(null);
  }
  const choice = groups.map((g) => ({ on: true, keep: g[0].value }));
  const count = h('span', { class: 'muted small' });
  let applyBtn;
  const songsToChange = () => groups.reduce((n, g, i) => n + (choice[i].on ? g.filter((v) => v.value !== choice[i].keep).reduce((k, v) => k + v.n, 0) : 0), 0);
  const refresh = () => {
    const k = songsToChange();
    count.textContent = _n(k, 'tags.willChange');
    applyBtn.disabled = !k;
  };
  const list = h(
    'div',
    { class: 'spelling-groups' },
    groups.map((g, i) =>
      h(
        'div',
        { class: 'spelling-group' },
        h('label', { class: 'check' }, h('input', { type: 'checkbox', checked: true, onchange: (e) => ((choice[i].on = e.target.checked), refresh()) })),
        h(
          'div',
          { class: 'spelling-options' },
          g.map((v) =>
            h(
              'label',
              { class: 'spelling-option' },
              h('input', { type: 'radio', name: `spelling-${i}`, checked: v.value === choice[i].keep, onchange: () => ((choice[i].keep = v.value), refresh()) }),
              h('span', {}, v.value),
              h('span', { class: 'count' }, v.n),
            ),
          ),
        ),
      ),
    ),
  );
  const save = (close) => {
    const ops = [];
    for (const [i, g] of groups.entries()) {
      if (!choice[i].on) continue;
      const others = new Set(g.map((v) => v.value).filter((v) => v !== choice[i].keep));
      const ids = [...store.eff.base.tracks.values()].filter((t) => others.has(store.tagOf(t, 'genre'))).map((t) => t.id);
      ops.push(...store.tagOps(ids, 'genre', choice[i].keep));
    }
    if (!ops.length) return close(null);
    close(store.commit({ key: 'tags.unifiedTitle', n: new Set(ops.map((o) => o.asset)).size }, ops));
  };
  const done = modal({
    title: _n(groups.length, 'tags.spellingsTitle'),
    wide: true,
    body: [h('p', { class: 'muted small' }, _('tags.spellingsHint')), list],
    actions: (close) => [
      count,
      h('button', { class: 'btn', onclick: () => close(null) }, _('common.cancel')),
      (applyBtn = h('button', { class: 'btn btn-primary', onclick: () => save(close) }, _('tags.addToPlan'))),
    ],
  });
  refresh();
  return done;
}

// ---------- comments that are only a web address ----------
const WEB = /(https?:\/\/|www\.|\b[\p{L}\p{N}-]+\.(com|net|org|cn|io|co|ru|de|fm|me|tv|info|biz|us|uk|jp|kr|tw|to|cc|xyz|app)\b)/iu;
/** Download sites and links that ended up in the comment ("www.mediahuman.com", "https://…"). */
export const looksLikeWebAddress = (text) => !!text && WEB.test(text);
