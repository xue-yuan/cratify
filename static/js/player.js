// One shared audio element + the bottom player bar.
import { clear, h, prefs } from './ui.js';
import { _, _n } from './i18n.js';

const audio = new Audio();
audio.preload = 'auto';
let current = null; // { key, title, artist, trackId (a Serato song's id, else null) }
const listeners = new Set();
const tickers = new Set(); // called as the song moves on or jumps (the waveform when paused)
let bar;
// Where a newly started preview begins (fraction of the song): DJ edits have long intros.
const START_CHOICES = [0, 0.2, 0.3, 0.4, 0.5];
let startAt = prefs.get('player.startAt', 0.3);
let pendingSeek = null; // { key, fraction } or { key, seconds }, applied once the new file's duration is known
// A gesture's short pause (dragging or scrolling through the waveform): the song is paused only so it can be moved
// silently, and plays on when the gesture ends. To the user it is still playing, so Space or ▶ meanwhile means
// "stop": that ends the hold and the song stays paused.
let held = null; // { key } of the song held

audio.addEventListener('loadedmetadata', () => {
  if (pendingSeek && pendingSeek.key === current?.key && Number.isFinite(audio.duration)) {
    audio.currentTime = pendingSeek.seconds ?? pendingSeek.fraction * audio.duration;
  }
  pendingSeek = null;
  notify(); // the duration is known: hot cue marks can be placed
});

function notify() {
  for (const fn of listeners) fn();
  renderBar();
}

export const player = {
  get current() {
    return current;
  },
  get playing() {
    return !audio.paused && !!current;
  },
  isCurrent(key) {
    return current?.key === key;
  },
  onChange(fn) {
    listeners.add(fn);
    return () => listeners.delete(fn);
  },
  /** fn() when the song's position changes by playing or a seek (often: keep it cheap). */
  onTick(fn) {
    tickers.add(fn);
    return () => tickers.delete(fn);
  },
  /** Identity of a playable item. Not `track.key`: library tracks have `key` = musical key (e.g. "8A"). */
  playId(track) {
    return track.playKey ?? `t${track.id}`;
  },
  /**
   * track: a library track; or { playKey, src, title, artist } for arbitrary files.
   * at: fraction to start from; a new song otherwise starts at the player's start point (30% by default).
   */
  play(track, { at } = {}) {
    held = null;
    const key = this.playId(track);
    if (current?.key !== key) {
      const src = track.src ?? `/api/audio/${track.id}`;
      current = { key, src, title: track.title || track.fileName, artist: track.artist || '', trackId: track.src == null && track.playKey == null ? track.id : null, error: null };
      const fraction = at ?? startAt;
      pendingSeek = fraction ? { key, fraction } : null;
      audio.src = src;
    } else if (at != null && audio.duration) {
      audio.currentTime = at * audio.duration;
    }
    audio.play().catch(() => {});
    notify();
  },
  toggle(track) {
    if (track && !this.isCurrent(this.playId(track))) return this.play(track);
    if (!current) return;
    if (held) {
      held = null; // it only looked like playing: stopping it means not playing on
      notify();
      return;
    }
    if (audio.paused) audio.play().catch(() => {});
    else audio.pause();
  },
  pause() {
    held = null;
    audio.pause();
  },
  /** Pause a playing song for a gesture (see `held`). False if it was not playing. */
  hold() {
    if (held) return true;
    if (!this.playing) return false;
    held = { key: current.key };
    audio.pause();
    return true;
  },
  /** The gesture is over: a held song plays on, unless the user stopped it or another song came meanwhile. */
  release() {
    if (!held) return;
    const { key } = held;
    held = null;
    if (current?.key === key && audio.paused) audio.play().catch(() => {});
    else notify();
  },
  /** Playing, or held by a gesture (what the play button shows). */
  get sounding() {
    return this.playing || (!!held && held.key === current?.key);
  },
  seekBy(sec) {
    if (current && audio.duration) audio.currentTime = Math.min(audio.duration, Math.max(0, audio.currentTime + sec));
  },
  seekTo(fraction) {
    if (current && audio.duration) audio.currentTime = fraction * audio.duration;
  },
  /** Where the song is, in seconds, and how long it is (0 until known). */
  get time() {
    return current ? audio.currentTime : 0;
  },
  get duration() {
    return current && Number.isFinite(audio.duration) ? audio.duration : 0;
  },
  /** Move the current song to `sec` seconds, playing or not. */
  setTime(sec) {
    if (current && Number.isFinite(audio.duration)) audio.currentTime = Math.min(audio.duration, Math.max(0, sec));
  },
  /** Play the current song from `sec` seconds (a hot cue). */
  playFrom(sec) {
    if (!current) return;
    held = null;
    if (Number.isFinite(audio.duration)) audio.currentTime = Math.min(sec, audio.duration);
    else pendingSeek = { key: current.key, seconds: sec };
    audio.play().catch(() => {});
  },
};

audio.addEventListener('play', notify);
audio.addEventListener('pause', notify);
audio.addEventListener('ended', notify);
audio.addEventListener('timeupdate', () => {
  updateProgress();
  for (const fn of tickers) fn();
});
audio.addEventListener('seeked', () => {
  for (const fn of tickers) fn();
});
audio.addEventListener('error', () => {
  if (current) current.error = _('player.cannotPlay');
  notify();
});

let els = {};
/**
 * Builds the bottom bar. Returns { progress, cues, wave }: the progress bar (hot cue marks go in it), the cue
 * pads' place and the waveform button's.
 */
export function mountPlayerBar(host) {
  bar = host;
  els.btn = h('button', { class: 'player-btn', title: _('common.playPauseSpace'), onclick: () => player.toggle() });
  els.title = h('div', { class: 'player-title' });
  els.time = h('div', { class: 'player-time' });
  els.fill = h('div', { class: 'player-fill' });
  els.track = h(
    'div',
    {
      class: 'player-progress',
      onclick: (e) => {
        const r = els.track.getBoundingClientRect();
        player.seekTo((e.clientX - r.left) / r.width);
      },
    },
    els.fill,
  );
  const vol = h('input', {
    type: 'range',
    min: 0,
    max: 1,
    step: 0.01,
    class: 'player-volume',
    title: _('player.volume'),
    oninput: (e) => (audio.volume = Number(e.target.value)),
  });
  vol.value = String(audio.volume);
  const start = h(
    'select',
    {
      class: 'input input-sm player-start',
      title: _('player.startPoint'),
      onchange: (e) => {
        prefs.set('player.startAt', (startAt = Number(e.target.value)));
        e.target.blur(); // give the keyboard shortcuts back
      },
    },
    START_CHOICES.map((f) => h('option', { value: String(f) }, f ? _('player.startAt', { pct: Math.round(f * 100) }) : _('player.startAtBeginning'))),
  );
  start.value = String(START_CHOICES.includes(startAt) ? startAt : 0.3);
  els.cues = h('div', { class: 'player-cues' });
  els.wave = h('div', { class: 'player-wave' });
  host.append(els.btn, els.title, els.track, els.time, els.cues, els.wave, start, vol);
  renderBar();
  return { progress: els.track, cues: els.cues, wave: els.wave };
}

function renderBar() {
  if (!bar) return;
  els.btn.textContent = player.sounding ? '❚❚' : '▶';
  els.btn.disabled = !current;
  if (!current) {
    clear(els.title, h('span', { class: 'muted' }, _('player.idleHint')));
  } else {
    // clear() skips null children; the native replaceChildren() would render them as "null".
    clear(
      els.title,
      h('strong', {}, current.title),
      current.artist ? h('span', { class: 'muted' }, ` · ${current.artist}`) : null,
      current.error ? h('span', { class: 'player-error' }, ` ${current.error}`) : null,
    );
  }
  updateProgress();
}

function clock(sec) {
  const s = Math.floor(sec || 0);
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
}

function updateProgress() {
  if (!bar) return;
  const d = audio.duration || 0;
  els.fill.style.width = d ? `${(audio.currentTime / d) * 100}%` : '0%';
  els.time.textContent = current ? `${clock(audio.currentTime)} / ${d ? clock(d) : '–'}` : '';
}
