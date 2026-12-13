import { mountPlayerBar, player } from './player.js';
import { mountCuePads, pressCue } from './cuePads.js';
import { gridKey, mountWaveform } from './waveform.js';
import { store } from './store.js';
import { clear, fmt, h, isTyping, modal, prefs, toast } from './ui.js';
import { createCleanupView } from './views/cleanup.js';
import { createFoldersView } from './views/folders.js';
import { createInboxView } from './views/inbox.js';
import { createOverviewView } from './views/overview.js';
import { createPlanView } from './views/plan.js';
import { createQualityView } from './views/quality.js';
import { createStructureView } from './views/structure.js';
import { createGuideView } from './views/guide.js';
import { createNotesView } from './views/notes.js';
import { createTagsView } from './views/tags.js';
import { shortcutTable } from './shortcuts.js';
import { startWatch } from './watch.js';
import { _, _n, adoptServerLanguage, lang, setLang, switchTo, syncServerLang } from './i18n.js';
import { askMusicFoldersOnce } from './musicFolders.js';
import { openSettings } from './settings.js';

// Tab order = ⌘1–9, then ⌘0 (the Mac app's View menu lists the same ids in src-tauri/src/main.rs).
const VIEWS = {
  home: { label: _('tab.overview'), create: createOverviewView },
  folders: { label: _('tab.folders'), create: createFoldersView },
  inbox: { label: _('tab.sort'), create: createInboxView },
  cleanup: { label: _('tab.cleanup'), create: createCleanupView },
  quality: { label: _('tab.quality'), create: createQualityView },
  structure: { label: _('tab.crates'), create: createStructureView },
  plan: { label: _('tab.plan'), create: createPlanView },
  notes: { label: _('tab.notes'), create: createNotesView },
  tags: { label: _('tab.songInfo'), create: createTagsView },
  guide: { label: _('tab.guide'), create: createGuideView },
};

const app = document.getElementById('app');
const tabsEl = h('nav', { class: 'tabs' });
const snapEl = h('div', { class: 'snapshot' });
const mainEl = h('main', { class: 'main' });
const playerEl = h('footer', { class: 'player' });
const waveEl = h('section', { class: 'wave', hidden: true });
let current = null;
let currentName = null;

function navigate(name) {
  if (!VIEWS[name]) name = 'home';
  current?.destroy?.();
  currentName = name;
  prefs.set('view', name);
  if (location.hash !== `#${name}`) history.replaceState(null, '', `#${name}`);
  current = VIEWS[name].create({ navigate });
  clear(mainEl, current.el);
  renderHeader();
}

function renderHeader() {
  const n = store.plan.changes.length;
  clear(
    tabsEl,
    Object.entries(VIEWS).map(([key, v], i) =>
      h(
        'button',
        { class: `tab ${key === currentName ? 'is-active' : ''}`, title: `⌘${(i + 1) % 10}`, onclick: () => navigate(key) },
        v.label,
        key === 'plan' && n ? h('span', { class: 'count count-accent' }, n) : null,
      ),
    ),
  );
  const snap = store.base?.snapshot;
  clear(
    snapEl,
    // On narrow windows only the dot stays (app.css); the full text is in the tooltip.
    h(
      'span',
      { class: 'readonly-pill', title: _('app.readonlyTooltip') },
      '●',
      h('span', { class: 'readonly-text' }, ` ${_('app.readonlyPill').replace(/^●\s*/, '')}`),
    ),
    snap ? h('span', { class: 'muted small snap-time', title: _('app.source', { path: snap.source }) }, _('common.snapshot', { time: fmt.time(new Date(snap.takenAt).getTime()) })) : null,
    h('button', { class: 'btn btn-ghost btn-sm', onclick: refreshSnapshot, title: `${_('app.reloadTooltip')} ⌘R` }, _('app.reload')),
    h('button', { class: 'btn btn-ghost btn-sm', onclick: showHelp, title: _('app.shortcutsButton') }, '?'),
    h('button', { class: 'btn btn-ghost btn-sm', onclick: () => setLang(switchTo.lang), title: switchTo.title }, switchTo.label),
    h('button', { class: 'btn btn-ghost btn-sm btn-icon', onclick: () => command('settings'), title: _('settings.button'), 'aria-label': _('settings.title') }, h('span', { class: 'icon-gear' })),
  );
}

async function refreshSnapshot() {
  try {
    toast(_('app.reloading'));
    await store.refreshSnapshot();
    toast(store.eff.issues.length ? _n(store.eff.issues.length, 'common.snapshotUpdatedIssues') : _('app.snapshotUpdated'), {
      tone: store.eff.issues.length ? 'danger' : 'info',
    });
  } catch (e) {
    toast(_('app.readFailed', { error: e.message }), { tone: 'danger', timeout: 8000 });
  }
}

function showHelp() {
  modal({
    title: _('common.keyboardShortcuts'),
    wide: true,
    className: 'modal-scroll',
    body: (close) => [
      shortcutTable(),
      h('p', { class: 'muted small' }, h('a', { href: '#guide', onclick: () => close(null) }, _('app.seeGuide'))),
    ],
  });
}

// App commands, from the keyboard (⌘R, ⌘1–9, ⌘⇧] ⌘⇧[, ⌘,) and from the Mac app's menu bar. In the Mac app a key
// can reach both the page and the menu, so the same command twice in a row within a moment runs once.
const VIEW_KEYS = Object.keys(VIEWS);
let lastCommand = { name: null, at: 0 };
function command(name) {
  if (!store.base || document.querySelector('.modal-backdrop')) return false;
  const now = Date.now();
  if (lastCommand.name === name && now - lastCommand.at < 400) return true;
  lastCommand = { name, at: now };
  if (name === 'reload') refreshSnapshot();
  else if (name === 'settings') openSettings();
  else if (name === 'tab:next' || name === 'tab:prev') {
    const step = name === 'tab:next' ? 1 : VIEW_KEYS.length - 1; // past the last tab comes the first, and back
    navigate(VIEW_KEYS[(VIEW_KEYS.indexOf(currentName) + step) % VIEW_KEYS.length]);
  }
  else if (name.startsWith('view:') && VIEWS[name.slice(5)]) navigate(name.slice(5));
  else return false;
  return true;
}

document.addEventListener('keydown', (e) => {
  if (document.querySelector('.modal-backdrop')) return;
  if (e.metaKey && !e.ctrlKey && !e.altKey && !e.shiftKey) {
    const digit = /^Digit([0-9])$/.exec(e.code);
    const index = digit ? (Number(digit[1]) + 9) % 10 : -1; // ⌘1 → first tab … ⌘0 → tenth
    const name = e.code === 'KeyR' ? 'reload' : e.code === 'Comma' ? 'settings' : digit && VIEW_KEYS[index] ? `view:${VIEW_KEYS[index]}` : null;
    if (name) {
      command(name);
      e.preventDefault();
      return;
    }
  }
  // ⌘⇧] / ⌘⇧[: next / previous tab, as in Safari (e.code: with Shift, e.key is } or {).
  if (e.metaKey && e.shiftKey && !e.ctrlKey && !e.altKey && (e.code === 'BracketRight' || e.code === 'BracketLeft')) {
    command(e.code === 'BracketRight' ? 'tab:next' : 'tab:prev');
    e.preventDefault();
    return;
  }
  if (isTyping(e)) return;
  // ⌥1–8: the hot cues of the song in the player (⌥⇧ removes one), in every tab: the plain numbers are taken.
  const cueKey = /^Digit([1-8])$/.exec(e.code);
  if (cueKey && e.altKey && !e.metaKey && !e.ctrlKey) {
    if (pressCue(Number(cueKey[1]) - 1, { remove: e.shiftKey })) e.preventDefault();
    return;
  }
  // ⌥← / ⌥→: move the beatgrid while the waveform's GRID tools are open.
  if (gridKey(e)) {
    e.preventDefault();
    return;
  }
  if ((e.metaKey || e.ctrlKey) && e.key === 'z' && !e.shiftKey) {
    const undone = store.undo();
    toast(undone ? _('common.undone', { label: store.changeTitle(undone) }) : _('app.nothingToUndo'));
    e.preventDefault();
    return;
  }
  if (e.key === '?') {
    showHelp();
    e.preventDefault();
    return;
  }
  if (current?.onKey?.(e)) e.preventDefault();
});

window.addEventListener('hashchange', () => {
  const name = location.hash.slice(1);
  if (name !== currentName && VIEWS[name]) navigate(name);
});

async function boot() {
  if (await adoptServerLanguage()) return; // first start: the page reloads in the Mac's language
  document.documentElement.lang = lang === 'zh' ? 'zh-Hant' : 'en';
  document.documentElement.style.setProperty('--kept-label', JSON.stringify(_('common.keep'))); // badge text in app.css
  syncServerLang(); // server messages and the Mac app's startup dialogs follow the page's language
  app.append(
    h('header', { class: 'header' }, h('div', { class: 'brand' }, h('img', { class: 'brand-mark', src: '/static/icon.svg', alt: '' }), 'Cratify'), tabsEl, snapEl),
    mainEl,
    waveEl,
    playerEl,
  );
  const playerParts = mountPlayerBar(playerEl);
  mountCuePads(playerParts);
  mountWaveform(waveEl, playerParts.wave);
  clear(mainEl, h('div', { class: 'loading' }, _('app.loading')));
  try {
    await store.load();
  } catch (e) {
    clear(mainEl, h('div', { class: 'loading' }, h('p', {}, _('app.readFailedTitle')), h('p', { class: 'muted' }, e.message), h('button', { class: 'btn', onclick: () => location.reload() }, _('app.retry'))));
    return;
  }
  store.subscribe(() => {
    renderHeader();
    current?.update?.();
  });
  store.loadAudioInfo(); // background: reads each file's real codec / bit rate
  navigate(location.hash.slice(1) || 'home'); // the app opens on the Overview
  askMusicFoldersOnce(); // first start: confirm which folders are scanned
  startWatch(); // reload after Serato changes its library; offer to apply when Serato closes
}

window.__cratify = { store, player, toast, command }; // the Mac app calls toast (download finished) and command (menu bar)
boot();
