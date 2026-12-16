// The player (one song at a time) + the bottom player bar.
//
// A song starts on an <audio> element, at once (it streams), and meanwhile it is decoded whole. From the next break in
// the sound (a jump, or starting again after a pause) it plays through Web Audio instead, as DJ software does: a jump
// is instant and the position comes from the audio clock, so the waveform moves smoothly. On the element, WebKit (the
// Mac app) holds currentTime still for about 0.3 s soon after every jump while the sound goes on, so the waveform
// stopped (or, run on with the clock, jumped back). Long mixes stay on the element: decoded, they take too much memory.
import { clear, h, prefs } from './ui.js';
import { _, _n } from './i18n.js';

const audio = new Audio();
audio.preload = 'auto';
let current = null; // { key, src, title, artist, trackId (a Serato song's id, else null), error }
const listeners = new Set();
const tickers = new Set(); // called as the song moves on or jumps (the waveform when paused)
let bar;
// Where a newly started preview begins (fraction of the song): DJ edits have long intros.
export const START_CHOICES = [0, 0.2, 0.3, 0.4, 0.5];
let startAt = prefs.get('player.startAt', 0.3);
if (!START_CHOICES.includes(startAt)) startAt = 0.3;
/** Where new previews start (a fraction of the song); set in Settings. */
export const previewStart = {
  get: () => startAt,
  set(f) {
    prefs.set('player.startAt', (startAt = f));
  },
};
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
  decodeCurrent();
  notify(); // the duration is known: hot cue marks can be placed
});

/**
 * fn() once the element's seek just asked for has finished. play() right after setting currentTime made WebKit start
 * the song twice: a moment from where it was, then again from the new spot once the seek was done. So a song is
 * started only after its seek ('seeked'; at most SEEK_WAIT_MS, in case that never comes).
 */
const SEEK_WAIT_MS = 1000;
function afterSeek(fn) {
  if (!audio.seeking) return fn();
  let done = false;
  const go = () => {
    if (done) return;
    done = true;
    clearTimeout(timer);
    audio.removeEventListener('seeked', go);
    fn();
  };
  const timer = setTimeout(go, SEEK_WAIT_MS);
  audio.addEventListener('seeked', go);
}

function notify() {
  for (const fn of listeners) fn();
  renderBar();
  // what the system shows (and so what its play/pause key does): the element is paused while Web Audio plays
  if (navigator.mediaSession && current) navigator.mediaSession.playbackState = player.sounding ? 'playing' : 'paused';
}

/** The song moved on or jumped: the time in the bar, the waveform. */
function tick() {
  updateProgress();
  for (const fn of tickers) fn();
}

// ---------- Web Audio: the song decoded ----------
/** Longer songs are not decoded for playing: 15 minutes of 44.1 kHz stereo takes about 320 MB. */
export const DECODE_MAX = 15 * 60;
const IDLE_MS = 60_000; // the audio output stops after this long without Web Audio sound (it keeps the Mac awake)
const WAKE_MS = 3000; // waking the output can take a moment (Bluetooth headphones); longer: the element plays instead
const FADE = 0.004; // s: Web Audio sound fades in and out this fast, so a jump does not click
let ctx = null; // the AudioContext, made on the first play (a click or a key, so it may make sound)
let out = null; // its volume
let webAudioFailed = false; // no Web Audio, or it would not start: the element only from then on
let wakeStuck = false; // the output did not wake in time: the element until it does (else each jump waited again)
let shared = null; // { key, src, promise }: the current song being decoded (an AudioBuffer, or null if it failed)
let decoded = null; // { key, buffer }: the current song decoded
let onPcm = false; // the current song plays through Web Audio now
// pos: where the song is (s) while stopped, or where the node started; at: the context time the node started
const pcm = { node: null, gain: null, unplug: null, pos: 0, at: 0, ticker: 0 };
let idleTimer = 0;

/** Make the AudioContext (in a click or key press: it may then make sound) and wake it up. */
function wakeAudio() {
  if (webAudioFailed) return;
  if (!ctx) {
    try {
      ctx = new AudioContext();
    } catch {
      webAudioFailed = true;
      return;
    }
    out = ctx.createGain();
    out.gain.value = audio.volume;
    out.connect(ctx.destination);
    ctx.onstatechange = () => {
      if (ctx.state === 'running') wakeStuck = false;
    };
  }
  if (ctx.state !== 'running') ctx.resume().catch(() => {});
  if (!pcm.node) sleepSoon();
}

function sleepSoon() {
  clearTimeout(idleTimer);
  idleTimer = setTimeout(() => {
    idleTimer = 0;
    if (!pcm.node && ctx?.state === 'running') ctx.suspend().catch(() => {});
  }, IDLE_MS);
}

/**
 * Decode the current song whole, once its length is known: for Web Audio, and for the waveform. One song at a time,
 * and only once it has played for SETTLE_MS: a song skipped meanwhile is not decoded (null). Holding ↓ through a list
 * while playing started a decode for every song passed, over 1 GB at once, and the one stopped on waited behind them.
 */
const SETTLE_MS = 300;
let songAt = 0; // when the current song started (performance.now())
let decodeQueue = Promise.resolve();
function decodeCurrent() {
  const cur = current;
  if (!cur || !ctx || webAudioFailed || shared?.key === cur.key || !(audio.duration <= DECODE_MAX)) return;
  const at = songAt;
  const promise = decodeQueue
    .then(async () => {
      const wait = at + SETTLE_MS - performance.now();
      if (wait > 0) await new Promise((r) => setTimeout(r, wait));
      if (current?.key !== cur.key) return null;
      return fetch(cur.src)
        .then((res) => {
          if (!res.ok) throw new Error(String(res.status));
          return res.arrayBuffer();
        })
        .then((bytes) => ctx.decodeAudioData(bytes));
    })
    .catch(() => null);
  decodeQueue = promise;
  shared = { key: cur.key, src: cur.src, promise };
  promise.then((buffer) => {
    if (buffer && current?.key === cur.key) decoded = { key: cur.key, buffer };
  });
}

/** Where the song is on Web Audio: from the audio clock, as it is heard. */
function pcmTime() {
  const node = pcm.node;
  if (!node || ctx.state !== 'running') return pcm.pos; // stopped, or still waking up
  const ts = ctx.getOutputTimestamp?.();
  const heard = ts?.performanceTime > 0 ? ts.contextTime + (performance.now() - ts.performanceTime) / 1000 : ctx.currentTime - (ctx.outputLatency || 0);
  return Math.min(node.buffer.duration, pcm.pos + Math.max(0, Math.min(heard, ctx.currentTime) - pcm.at));
}

/** Play from pcm.pos. */
function pcmRun() {
  if (pcm.node) return;
  clearTimeout(idleTimer);
  idleTimer = 0;
  const node = ctx.createBufferSource();
  node.buffer = decoded.buffer;
  const gain = ctx.createGain();
  node.connect(gain).connect(out);
  // once it has stopped, out of the graph: a node left connected kept its song's samples (100 MB or more) alive
  const unplug = () => {
    node.disconnect();
    gain.disconnect();
  };
  if (pcm.pos >= node.buffer.duration - 0.01) pcm.pos = 0; // at the end: again from the start, as <audio> does
  const now = ctx.currentTime;
  gain.gain.setValueAtTime(0, now);
  gain.gain.linearRampToValueAtTime(1, now + FADE);
  node.start(now, pcm.pos);
  node.onended = () => {
    // played to the end
    if (pcm.node !== node) return;
    pcm.node = null;
    pcm.pos = node.buffer.duration;
    unplug();
    clearInterval(pcm.ticker);
    sleepSoon();
    notify();
  };
  Object.assign(pcm, { node, gain, unplug, at: now, ticker: setInterval(tick, 250) });
  if (ctx.state !== 'running') {
    // not allowed to make sound: the element from then on; only slow to wake up: the element this time
    ctx.resume().catch(() => {
      webAudioFailed = true;
      if (pcm.node === node) toElement();
    });
    setTimeout(() => {
      if (pcm.node === node && ctx.state !== 'running') {
        wakeStuck = true;
        toElement();
      }
    }, WAKE_MS);
  }
}

/** Stop the sound; the place is kept. */
function pcmHalt() {
  const { node, gain, unplug } = pcm;
  if (!node) return;
  pcm.pos = pcmTime();
  pcm.node = null;
  const now = ctx.currentTime;
  gain.gain.cancelScheduledValues(now);
  gain.gain.setValueAtTime(gain.gain.value, now);
  gain.gain.linearRampToValueAtTime(0, now + FADE);
  node.onended = unplug;
  node.stop(now + FADE);
  clearInterval(pcm.ticker);
  sleepSoon();
}

function pcmSeek(sec) {
  const playing = !!pcm.node;
  pcmHalt();
  pcm.pos = Math.min(Math.max(0, sec), decoded.buffer.duration);
  if (playing) pcmRun();
  tick();
}

/** At a break in the sound (a jump, or a start): move the song onto Web Audio, once it is decoded. */
function toPcm() {
  if (onPcm || webAudioFailed || (wakeStuck && ctx.state !== 'running') || !ctx || !current || decoded?.key !== current.key) return;
  const playing = !audio.paused;
  // where the element is (while it seeks, where it is going); played to its end: the start, as <audio> plays on from
  // there (its length and the decoded one can differ by a few ms)
  pcm.pos = audio.ended ? 0 : audio.currentTime;
  audio.pause();
  onPcm = true;
  if (playing) pcmRun();
}

/** Web Audio would not start: back onto the element, where the song is. */
function toElement() {
  if (!onPcm) return;
  const playing = !!pcm.node;
  pcmHalt();
  onPcm = false;
  audio.currentTime = pcm.pos;
  if (playing) afterSeek(() => !onPcm && current && audio.play().catch(() => {}));
  notify();
}

// ---------- either way ----------
const paused = () => (onPcm ? !pcm.node : audio.paused);
const position = () => (onPcm ? Math.min(pcmTime(), player.duration || Infinity) : audio.currentTime);

function seek(sec) {
  toPcm(); // a jump: a good moment to move onto Web Audio
  if (onPcm) pcmSeek(sec);
  else audio.currentTime = sec;
}

/** Make sound from where the song is: on Web Audio at once; on the element once its seek is done and if still(). */
function start(still = () => true) {
  toPcm();
  if (onPcm) {
    pcmRun();
    notify();
    return;
  }
  afterSeek(() => {
    if (!onPcm && still() && audio.paused) audio.play().catch(() => {});
  });
}

function stop() {
  if (onPcm) {
    pcmHalt();
    notify();
  } else audio.pause();
}

function setVolume(v) {
  audio.volume = v;
  if (out) out.gain.value = v;
}

export const player = {
  get current() {
    return current;
  },
  get playing() {
    return !paused() && !!current;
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
   * The song at `src` decoded whole (a promise of an AudioBuffer, or of null if that failed), when the player
   * decodes it (the current song, not too long), else null. The waveform is drawn from it.
   */
  samples(src) {
    return shared?.src === src ? shared.promise : null;
  },
  /**
   * track: a library track; or { playKey, src, title, artist } for arbitrary files.
   * at: fraction to start from; a new song otherwise starts at the player's start point (30% by default).
   */
  play(track, { at } = {}) {
    held = null;
    wakeAudio();
    const key = this.playId(track);
    if (current?.key !== key) {
      if (onPcm) {
        pcmHalt();
        onPcm = false;
      }
      decoded = shared = null;
      songAt = performance.now();
      const src = track.src ?? `/api/audio/${track.id}`;
      current = { key, src, title: track.title || track.fileName, artist: track.artist || '', trackId: track.src == null && track.playKey == null ? track.id : null, error: null };
      const fraction = at ?? startAt;
      pendingSeek = fraction ? { key, fraction } : null;
      audio.src = src;
      audio.play().catch(() => {});
      notify();
      return;
    }
    if (at != null && this.duration) seek(at * this.duration);
    if (paused()) start(() => current?.key === key);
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
    wakeAudio();
    if (paused()) start();
    else stop();
  },
  pause() {
    held = null;
    stop();
  },
  /** Pause a playing song for a gesture (see `held`). False if it was not playing. */
  hold() {
    if (held) {
      held = { key: held.key }; // a new gesture: a release still waiting for its seek no longer plays (see release)
      return true;
    }
    if (!this.playing) return false;
    held = { key: current.key };
    stop();
    return true;
  },
  /**
   * The gesture is over: a held song plays on (on the element, once the song has got to where the gesture left it),
   * unless meanwhile the user stopped it, another song came or another gesture began.
   */
  release() {
    const h = held;
    if (!h) return;
    if (current?.key !== h.key || !paused()) {
      held = null;
      notify();
      return;
    }
    toPcm();
    if (onPcm) {
      held = null;
      start();
      return;
    }
    afterSeek(() => {
      if (held !== h) return;
      held = null;
      if (current?.key === h.key && paused()) start();
      else notify();
    });
  },
  /** Playing, or held by a gesture (what the play button shows). */
  get sounding() {
    return this.playing || (!!held && held.key === current?.key);
  },
  seekBy(sec) {
    if (current && this.duration) seek(Math.min(this.duration, Math.max(0, position() + sec)));
  },
  seekTo(fraction) {
    if (current && this.duration) seek(fraction * this.duration);
  },
  /** Where the song is, in seconds, and how long it is (0 until known). */
  get time() {
    return current ? position() : 0;
  },
  get duration() {
    return current && Number.isFinite(audio.duration) ? audio.duration : 0;
  },
  /** Move the current song to `sec` seconds, playing or not. */
  setTime(sec) {
    if (current && this.duration) seek(Math.min(this.duration, Math.max(0, sec)));
  },
  /** Play the current song from `sec` seconds (a hot cue). */
  playFrom(sec) {
    if (!current) return;
    held = null;
    wakeAudio();
    if (this.duration) {
      seek(Math.min(sec, this.duration));
      const key = current.key;
      if (paused()) start(() => current?.key === key); // already playing: it just goes there
      return;
    }
    pendingSeek = { key: current.key, seconds: sec };
    audio.play().catch(() => {});
  },
};

audio.addEventListener('play', () => {
  // On Web Audio, the element is paused but the system still sees it: the play/pause key, AirPods or Control Center
  // starting it would play the song twice. Taken as ▶ on Web Audio instead.
  if (onPcm) {
    audio.pause();
    if (!pcm.node) {
      held = null;
      pcmRun();
    }
  }
  notify();
});
// The same keys, as the system sends them to the page: they work the player, wherever the song plays.
for (const [action, fn] of [
  ['play', () => player.sounding || player.toggle()],
  ['pause', () => player.pause()],
]) {
  try {
    navigator.mediaSession?.setActionHandler(action, fn);
  } catch {
    // not supported here
  }
}
audio.addEventListener('pause', notify);
audio.addEventListener('ended', notify);
audio.addEventListener('timeupdate', () => {
  if (!onPcm) tick();
});
audio.addEventListener('seeked', () => {
  for (const fn of tickers) fn();
});
audio.addEventListener('error', () => {
  if (current && !onPcm) current.error = _('player.cannotPlay');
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
    oninput: (e) => {
      setVolume(Number(e.target.value));
      e.target.style.setProperty('--vol', `${e.target.value * 100}%`); // the filled part of the track (app.css)
    },
  });
  vol.value = String(audio.volume);
  vol.style.setProperty('--vol', `${audio.volume * 100}%`);
  els.cues = h('div', { class: 'player-cues' });
  els.wave = h('div', { class: 'player-wave' });
  host.append(els.btn, els.title, els.track, els.time, els.cues, els.wave, vol);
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
  const d = player.duration;
  const t = player.time;
  els.fill.style.width = d ? `${(t / d) * 100}%` : '0%';
  els.time.textContent = current ? `${clock(t)} / ${d ? clock(d) : '–'}` : '';
}
