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
import { _, _n, adoptServerLanguage, lang, syncServerLang } from './i18n.js';
import { askMusicFoldersOnce } from './musicFolders.js';
import { openSettings } from './settings.js';

// Every view, by the id in the address (#folders). short: its name inside its tab.
const VIEWS = {
  home: { label: _('tab.overview'), create: createOverviewView },
  folders: { label: _('tab.folders'), short: _('tab.foldersShort'), create: createFoldersView },
  inbox: { label: _('tab.sort'), short: _('tab.sortShort'), create: createInboxView },
  cleanup: { label: _('tab.cleanup'), short: _('tab.library'), create: createCleanupView },
  quality: { label: _('tab.quality'), short: _('tab.qualityShort'), create: createQualityView },
  structure: { label: _('tab.crates'), create: createStructureView },
  plan: { label: _('tab.plan'), create: createPlanView },
  notes: { label: _('tab.notes'), create: createNotesView },
  tags: { label: _('tab.songInfo'), create: createTagsView },
  guide: { label: _('tab.guide'), create: createGuideView },
};
// The tab bar. A tab can hold more than one view: while it is open they show in it as a switch, and the tab opens
// the one used last. Notes and the Guide are icons at the right. ⌘1–8 follow NAV (the Mac app's View menu lists the
// same ids in src-tauri/src/main.rs); pressing a tab's ⌘ number again switches to its next view.
const TABS = [
  { id: 'home', views: ['home'] },
  { id: 'new', label: _('tab.newMusic'), views: ['folders', 'inbox'] },
  { id: 'structure', views: ['structure'] },
  { id: 'tags', views: ['tags'] },
  { id: 'cleanup', label: _('tab.cleanup'), views: ['cleanup', 'quality'] },
  { id: 'plan', views: ['plan'] },
];
const NAV = [...TABS.map((t) => t.id), 'notes', 'guide'];
const tabOf = (view) => TABS.find((t) => t.views.includes(view)) ?? null;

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
  const tab = tabOf(name);
  if (tab?.views.length > 1) prefs.set(`tab.${tab.id}`, name); // the view this tab opens next time
  if (location.hash !== `#${name}`) history.replaceState(null, '', `#${name}`);
  current = VIEWS[name].create({ navigate });
  clear(mainEl, current.el);
  renderHeader();
}

/** Open a tab (an id of TABS), a view, or Notes / the Guide. A tab with several views opens the one used last; when
 * it is already open, the next one. */
function goTab(id) {
  const tab = TABS.find((t) => t.id === id);
  if (!tab) return navigate(id);
  if (tab.views.length === 1) return navigate(tab.views[0]);
  const at = tab.views.indexOf(currentName);
  if (at >= 0) return navigate(tab.views[(at + 1) % tab.views.length]);
  const last = prefs.get(`tab.${tab.id}`, tab.views[0]);
  navigate(tab.views.includes(last) ? last : tab.views[0]);
}

function renderHeader() {
  const n = store.plan.changes.length;
  clear(
    tabsEl,
    TABS.map((t, i) => {
      const active = t.views.includes(currentName);
      const label = t.label ?? VIEWS[t.views[0]].label;
      const keys = `⌘${i + 1}`;
      if (t.views.length === 1 || !active)
        return h(
          'button',
          { class: `tab ${active ? 'is-active' : ''}`, title: keys, onclick: () => goTab(t.id) },
          label,
          t.id === 'plan' && n ? h('span', { class: 'count count-accent' }, n) : null,
        );
      // the open tab with several views: its name, then a switch between them
      return h(
        'div',
        { class: 'tab tab-group is-active', role: 'group', 'aria-label': label },
        h('span', { class: 'tab-group-label' }, label),
        h(
          'span',
          { class: 'tab-switch' },
          t.views.map((v) =>
            h('button', { class: `tab-sub ${v === currentName ? 'is-active' : ''}`, title: _('app.tabSwitchHint', { keys }), onclick: () => navigate(v) }, VIEWS[v].short),
          ),
        ),
      );
    }),
  );
  const snap = store.base?.snapshot;
  const snapTime = snap ? _('common.snapshot', { time: fmt.time(new Date(snap.takenAt).getTime()) }) : '';
  const iconTab = (view, icon, key) =>
    h(
      'button',
      { class: `btn btn-ghost btn-sm btn-icon ${currentName === view ? 'is-active' : ''}`, onclick: () => navigate(view), title: `${VIEWS[view].label} ${key}`, 'aria-label': VIEWS[view].label },
      icon,
    );
  clear(
    snapEl,
    // Cratify only reads Serato until Apply: a dot, the sentence in its tooltip.
    h('span', { class: 'readonly-pill', title: `${_('app.readonlyPill').replace(/^●\s*/, '')}\n${_('app.readonlyTooltip')}` }, '●'),
    h(
      'button',
      { class: 'btn btn-ghost btn-sm', onclick: refreshSnapshot, title: [_('app.reloadTooltip'), snapTime, snap ? _('app.source', { path: snap.source }) : null, '⌘R'].filter(Boolean).join('\n') },
      _('app.reload'),
    ),
    iconTab('notes', h('span', { class: 'icon-note' }), '⌘7'),
    iconTab('guide', '?', '⌘8'),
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

// App commands, from the keyboard (⌘R, ⌘1–8, ⌘⇧] ⌘⇧[, ⌘,) and from the Mac app's menu bar. In the Mac app a key
// can reach both the page and the menu, so the same command twice in a row within a moment runs once.
let lastCommand = { name: null, at: 0 };
function command(name) {
  if (!store.base || document.querySelector('.modal-backdrop')) return false;
  const now = Date.now();
  if (lastCommand.name === name && now - lastCommand.at < 400) return true;
  lastCommand = { name, at: now };
  if (name === 'reload') refreshSnapshot();
  else if (name === 'settings') openSettings();
  else if (name === 'tab:next' || name === 'tab:prev') {
    const step = name === 'tab:next' ? 1 : NAV.length - 1; // past the last tab comes the first, and back
    const at = NAV.indexOf(tabOf(currentName)?.id ?? currentName);
    const next = NAV[(at + step) % NAV.length];
    const tab = TABS.find((t) => t.id === next);
    navigate(tab ? (tab.views.includes(prefs.get(`tab.${tab.id}`)) ? prefs.get(`tab.${tab.id}`) : tab.views[0]) : next);
  }
  else if (name.startsWith('view:') && (NAV.includes(name.slice(5)) || VIEWS[name.slice(5)])) goTab(name.slice(5));
  else return false;
  return true;
}

document.addEventListener('keydown', (e) => {
  if (document.querySelector('.modal-backdrop')) return;
  if (e.metaKey && !e.ctrlKey && !e.altKey && !e.shiftKey) {
    const digit = /^Digit([0-9])$/.exec(e.code);
    const index = digit ? (Number(digit[1]) + 9) % 10 : -1; // ⌘1 → first tab …
    const name = e.code === 'KeyR' ? 'reload' : e.code === 'Comma' ? 'settings' : digit && NAV[index] ? `view:${NAV[index]}` : null;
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

window.addEventListener('pagehide', () => store.flushSaves()); // a reload or language switch right after an edit keeps it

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
