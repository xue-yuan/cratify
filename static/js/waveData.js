// A song's waveform for the player, from its decoded samples: per slice of time, how loud it gets and how much of
// that is bass, mids and highs (drawn as color, as DJ software does: bass red, mids green, highs blue).
// No DOM here, so the tests can run it.

export const WAVE_RATE = 600; // slices per second (1.7 ms each): sharp at the closest zoom too
const RELEASE_MS = 20; // the envelopes fall back over about this long after a hit
const LOW_HZ = 200; // below: bass (kick, bass line)
const HIGH_HZ = 2500; // above: highs (hats, cymbals); between: mids (vocals, synths, snare)

/**
 * channels: the decoded samples, a Float32Array per channel; sampleRate: their rate.
 * Returns { rate, duration, length, peak, rms, low, mid, high }: Float32Arrays of `length` slices of 1/rate s.
 * peak is the samples' envelope (it rises at once with a hit and falls back over RELEASE_MS), its highest point in
 * the slice; rms the loudness and low / mid / high each band's, smoothed over RELEASE_MS. All are parts of the song's
 * loudest sample, so a quiet master still fills the height; the bands share that one scale (music has far more
 * energy in the bass than in the highs, and waveColor weighs them for that). Envelopes rather than each slice's own
 * peak: slices shorter than a bass note's cycle caught its peaks in some and not in others, a frayed outline.
 */
export function analyzeWave(channels, sampleRate, rate = WAVE_RATE) {
  const x = mono(channels);
  const n = x.length;
  const per = sampleRate / rate;
  const length = Math.ceil(n / per);
  const peak = peakEnvelope(x, per, length, sampleRate);
  const rms = energyEnvelope(x, per, length, sampleRate);
  let loudest = 0;
  for (let s = 0; s < length; s++) if (peak[s] > loudest) loudest = peak[s];
  const lp = (hz) => biquad('lp', hz, sampleRate);
  const hp = (hz) => biquad('hp', hz, sampleRate);
  const scratch = new Float32Array(n); // one for the three bands: a song's samples are large
  const band = (filters) => energyEnvelope(filtered(x, filters, scratch), per, length, sampleRate);
  const low = band([lp(LOW_HZ), lp(LOW_HZ)]);
  const mid = band([hp(LOW_HZ), lp(HIGH_HZ)]);
  const high = band([hp(HIGH_HZ), hp(HIGH_HZ)]);
  if (loudest > 0) for (const a of [peak, rms, low, mid, high]) for (let s = 0; s < length; s++) a[s] /= loudest;
  return { rate, duration: n / sampleRate, length, peak, rms, low, mid, high };
}

/** Per slice, the highest point of the envelope of x: up at once to each louder sample, then down exponentially. */
function peakEnvelope(x, per, length, sampleRate) {
  const fall = Math.exp(-1000 / (RELEASE_MS * sampleRate));
  const out = new Float32Array(length);
  let e = 0;
  for (let s = 0; s < length; s++) {
    const end = Math.min(x.length, Math.floor((s + 1) * per));
    let m = 0;
    for (let i = Math.floor(s * per); i < end; i++) {
      const a = x[i] < 0 ? -x[i] : x[i];
      e = a > e ? a : e * fall;
      if (e > m) m = e;
    }
    out[s] = m;
  }
  return out;
}

/** Per slice, the highest loudness (root of the mean square, smoothed over RELEASE_MS) of y. */
function energyEnvelope(y, per, length, sampleRate) {
  const k = 1 - Math.exp(-1000 / (RELEASE_MS * sampleRate));
  const out = new Float32Array(length);
  let e = 0;
  for (let s = 0; s < length; s++) {
    const end = Math.min(y.length, Math.floor((s + 1) * per));
    let m = 0;
    for (let i = Math.floor(s * per); i < end; i++) {
      e += (y[i] * y[i] - e) * k;
      if (e > m) m = e;
    }
    out[s] = Math.sqrt(m);
  }
  return out;
}

/** The channels mixed into one (the channel itself when there is only one). */
function mono(channels) {
  if (channels.length === 1) return channels[0];
  const n = channels[0]?.length ?? 0;
  const out = new Float32Array(n);
  for (const c of channels) for (let i = 0; i < n; i++) out[i] += c[i];
  for (let i = 0; i < n; i++) out[i] /= channels.length;
  return out;
}

/**
 * The channels mixed into one new array, every `step` samples averaged into one: a rate of sampleRate / step. The
 * waveform needs no more than about 22 kHz; a song decoded at 44.1 or 48 kHz to play from takes half the memory and
 * time this way.
 */
export function mixDown(channels, step = 1) {
  const n = Math.floor((channels[0]?.length ?? 0) / step);
  const out = new Float32Array(n);
  const k = 1 / (step * channels.length);
  for (const c of channels) {
    for (let i = 0, j = 0; i < n; i++) {
      let sum = 0;
      for (const end = j + step; j < end; j++) sum += c[j];
      out[i] += sum * k;
    }
  }
  return out;
}

/** A 2nd-order Butterworth low- or high-pass filter (RBJ cookbook): [b0, b1, b2, a1, a2], a0 = 1. */
function biquad(type, hz, sampleRate) {
  const w = (2 * Math.PI * Math.min(hz, sampleRate * 0.45)) / sampleRate;
  const cos = Math.cos(w);
  const alpha = Math.sin(w) / (2 * Math.SQRT1_2);
  const a0 = 1 + alpha;
  const b = type === 'lp' ? [(1 - cos) / 2, 1 - cos, (1 - cos) / 2] : [(1 + cos) / 2, -(1 + cos), (1 + cos) / 2];
  return [b[0] / a0, b[1] / a0, b[2] / a0, (-2 * cos) / a0, (1 - alpha) / a0];
}

/** The RMS of `x` through the filters (one after another), per slice of `per` samples. */
/** x through the filters, into y (returned). */
function filtered(x, filters, y) {
  y.set(x); // filtered in place
  for (const [b0, b1, b2, a1, a2] of filters) {
    let x1 = 0;
    let x2 = 0;
    let y1 = 0;
    let y2 = 0;
    for (let i = 0; i < y.length; i++) {
      const v = y[i];
      const r = b0 * v + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
      x2 = x1;
      x1 = v;
      y2 = y1;
      y1 = r;
      y[i] = r;
    }
  }
  return y;
}

/**
 * The slices from `from` to `to` seconds as one column: { peak, rms, low, mid, high } (the largest of each), or null
 * outside the song.
 */
export function waveColumn(wave, from, to) {
  // closer than a slice per column (zoomed in): between the two nearest slices, so the outline is smooth, not steps
  if ((to - from) * wave.rate < 1) {
    const at = ((from + to) / 2) * wave.rate - 0.5;
    if (at < -0.5 || at > wave.length - 0.5) return null;
    const i = Math.min(wave.length - 2, Math.max(0, Math.floor(at)));
    const u = Math.min(1, Math.max(0, at - i));
    const lerp = (a) => a[i] + (a[i + 1] - a[i]) * u;
    return wave.length > 1 ? { peak: lerp(wave.peak), rms: lerp(wave.rms), low: lerp(wave.low), mid: lerp(wave.mid), high: lerp(wave.high) } : null;
  }
  let a = Math.floor(from * wave.rate);
  let b = Math.max(a + 1, Math.floor(to * wave.rate));
  if (b <= 0 || a >= wave.length) return null;
  a = Math.max(0, a);
  b = Math.min(wave.length, b);
  let peak = 0;
  let rms = 0;
  let low = 0;
  let mid = 0;
  let high = 0;
  for (let i = a; i < b; i++) {
    if (wave.peak[i] > peak) peak = wave.peak[i];
    if (wave.rms[i] > rms) rms = wave.rms[i];
    if (wave.low[i] > low) low = wave.low[i];
    if (wave.mid[i] > mid) mid = wave.mid[i];
    if (wave.high[i] > high) high = wave.high[i];
  }
  return { peak, rms, low, mid, high };
}

// How much each band counts for the color: in dance music the bass carries far more energy than the mids, and
// they more than the highs (measured on tech house: 90th percentiles about 0.45, 0.22 and 0.13).
const MID_WEIGHT = 1.7;
const HIGH_WEIGHT = 2.8;

/**
 * A column's color as [r, g, b] 0–255: bass red, mids green, highs blue, the strongest (weighted) band at full
 * strength, so a kick reads red to orange, hats between the kicks blue and vocals green.
 */
export function waveColor({ low, mid, high }) {
  const l = low;
  const m = mid * MID_WEIGHT;
  const hi = high * HIGH_WEIGHT;
  const max = Math.max(l, m, hi);
  if (!(max > 0)) return [90, 90, 90];
  // A little of each band is always there, so a strong band tints the column instead of hiding the others.
  const k = (v) => Math.round(30 + 225 * (v / max) ** 2.5);
  return [k(l), k(m), k(hi)];
}
