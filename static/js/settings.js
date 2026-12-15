// Settings (gear button, ⌘, and the Mac app's Cratify › Settings…): which ffmpeg is used, the music
// folders, where previews start and the language. Each change is saved as soon as it is made; there is no Save button.
import { _, lang, setLang } from './i18n.js';
import { editMusicFolders, getMusicFolders } from './musicFolders.js';
import { previewStart, START_CHOICES } from './player.js';
import { api, store } from './store.js';
import { clear, fmt, h, modal, toast } from './ui.js';

const BREW_INSTALL = 'brew install ffmpeg';

/** Choose ffmpeg with the macOS file dialog and use it at once. Resolves the new status, or null (cancelled or failed). */
export async function chooseFfmpeg() {
  let status;
  try {
    status = await api.chooseFfmpeg();
  } catch (e) {
    toast(e.message, { tone: 'danger', timeout: 8000 });
    return null;
  }
  if (status.cancelled) return null;
  toast(_('settings.ffmpegSet', { version: status.version ?? '' }));
  await store.refreshSpectrum(); // the Quality tab, the Suspect marks and the Spectrum buttons follow
  return status;
}

/** `brew install ffmpeg` with a Copy button. */
export function installCommand() {
  const code = h('code', { class: 'cmd' }, BREW_INSTALL);
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(BREW_INSTALL);
    } catch {
      // no clipboard access (older WebKit): copy the selected text instead
      getSelection().selectAllChildren(code);
      document.execCommand('copy');
    }
    toast(_('common.copied'));
  };
  return h('div', { class: 'cmd-row' }, code, h('button', { class: 'btn btn-sm', onclick: copy }, _('common.copy')));
}

export async function openSettings() {
  const ffmpegEl = h('div', { class: 'settings-body' }, h('div', { class: 'muted small' }, _('settings.ffmpegLooking')));
  const foldersEl = h('div', { class: 'settings-body' });
  let busy = false; // the file dialog is open or a change is being saved
  let last = null; // the last ffmpeg status shown

  // ---------- ffmpeg ----------
  function renderFfmpeg(s = last, error = '') {
    last = s;
    const where = s.path
      ? h(
          'div',
          { class: 'set-row' },
          h('span', { class: 'set-path', title: s.path }, s.path),
          s.version ? h('span', { class: 'tag tag-ok' }, _('settings.ffmpegVersion', { version: s.version })) : null,
          h('span', { class: 'muted small' }, s.source === 'chosen' ? _('settings.ffmpegChosen') : _('settings.ffmpegFound')),
        )
      : null;
    clear(
      ffmpegEl,
      s.chosenMissing
        ? h('div', { class: 'notice notice-warn' }, _('settings.ffmpegChosenMissing', { path: s.chosen }), s.path ? ` ${_('settings.ffmpegUsingFound')}` : '')
        : null,
      where,
      s.path ? null : h('div', { class: 'notice notice-warn' }, _('settings.ffmpegNone')),
      s.path ? null : h('div', { class: 'set-install' }, h('span', { class: 'muted small' }, _('settings.installInTerminal')), installCommand()),
      h(
        'div',
        { class: 'set-actions' },
        h('button', { class: 'btn btn-sm', disabled: busy, onclick: choose }, _('settings.ffmpegChoose')),
        s.chosen ? h('button', { class: 'btn btn-sm btn-ghost', disabled: busy, onclick: useFound }, _('settings.ffmpegUseFound')) : null,
      ),
      h('p', { class: 'muted small' }, _('settings.ffmpegHint')),
      error ? h('div', { class: 'field-error' }, error) : null,
    );
  }

  async function loadFfmpeg() {
    try {
      renderFfmpeg(await api.ffmpeg());
    } catch (e) {
      clear(ffmpegEl, h('div', { class: 'field-error' }, _('settings.ffmpegReadFailed', { error: e.message })));
    }
  }

  async function change(run) {
    if (busy) return;
    busy = true;
    if (last) renderFfmpeg(); // buttons off while the dialog is open
    try {
      const s = await run();
      busy = false;
      if (s) renderFfmpeg(s);
      else await loadFfmpeg();
    } catch (e) {
      busy = false;
      const s = await api.ffmpeg().catch(() => null);
      if (s) renderFfmpeg(s, e.message);
      else clear(ffmpegEl, h('div', { class: 'field-error' }, e.message));
    }
  }

  const choose = () => change(chooseFfmpeg);
  const useFound = () =>
    change(async () => {
      const s = await api.setFfmpeg(null);
      toast(_('settings.ffmpegReset'));
      await store.refreshSpectrum();
      return s;
    });

  // ---------- music folders ----------
  async function renderFolders() {
    let settings;
    try {
      settings = await getMusicFolders();
    } catch (e) {
      clear(foldersEl, h('div', { class: 'field-error' }, _('folderSettings.readFailed', { error: e.message })));
      return;
    }
    const missing = new Set(settings.missing);
    clear(
      foldersEl,
      h(
        'div',
        { class: 'mf-list' },
        settings.folders.length
          ? settings.folders.map((f) =>
              h('div', { class: 'mf-row' }, h('span', { class: 'mf-path', title: f }, fmt.shortPath(f)), missing.has(f) ? h('span', { class: 'mf-missing' }, _('folderSettings.notFound')) : null),
            )
          : h('div', { class: 'mf-empty muted small' }, _('folderSettings.empty')),
      ),
      h(
        'div',
        { class: 'set-actions' },
        h(
          'button',
          {
            class: 'btn btn-sm',
            onclick: async () => {
              await editMusicFolders();
              renderFolders();
            },
          },
          _('settings.foldersEdit'),
        ),
      ),
    );
  }

  // ---------- language ----------
  const langEl = h(
    'div',
    { class: 'segmented' },
    [
      ['en', _('settings.langEnglish')],
      ['zh', _('settings.langChinese')],
    ].map(([value, label]) =>
      h('button', { class: `seg ${lang === value ? 'is-active' : ''}`, 'aria-pressed': String(lang === value), onclick: () => lang !== value && setLang(value) }, label),
    ),
  );

  // ---------- previews: where a new song starts (it used to be a menu in the player bar) ----------
  const startEl = h(
    'div',
    { class: 'segmented' },
    START_CHOICES.map((f) => {
      const btn = h(
        'button',
        {
          class: `seg ${previewStart.get() === f ? 'is-active' : ''}`,
          onclick: () => {
            previewStart.set(f);
            for (const b of startEl.children) b.classList.toggle('is-active', b === btn);
          },
        },
        f ? `${Math.round(f * 100)}%` : _('player.startAtBeginning'),
      );
      return btn;
    }),
  );

  const section = (title, explanation, body) =>
    h('section', { class: 'settings-section' }, h('h3', {}, title), explanation ? h('p', { class: 'muted small' }, explanation) : null, body);

  loadFfmpeg();
  renderFolders();
  await modal({
    title: _('settings.title'),
    wide: true,
    className: 'modal-settings modal-scroll',
    body: [
      section('ffmpeg', _('settings.ffmpegExplanation'), ffmpegEl),
      section(_('folderSettings.title'), _('settings.foldersExplanation'), foldersEl),
      section(_('settings.previewTitle'), _('settings.previewExplanation'), startEl),
      section(_('settings.langTitle'), null, langEl),
    ],
    // Focus on Done, so Return closes the dialog instead of pressing the first button (a language).
    actions: (close) => [h('button', { class: 'btn btn-primary', 'data-autofocus': '', onclick: () => close(null) }, _('common.done'))],
  });
}
