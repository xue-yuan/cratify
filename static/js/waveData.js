// A song's waveform for the player, from its decoded samples: per slice of time, how loud it gets and how much of
// that is bass, mids and highs (drawn as color, as DJ software does: bass red, mids green, highs blue).
// No DOM here, so the tests can run it.

export const WAVE_RATE = 200; // slices per second (5 ms each)
const LOW_HZ = 200; // below: bass (kick, bass line)
const HIGH_HZ = 2500; // above: highs (hats, cymbals); between: mids (vocals, synths, snare)

/**
 * channels: the decoded samples, a Float32Array per channel; sampleRate: their rate.
 * Returns { rate, duration, length, peak, rms, low, mid, high }: Float32Arrays of `length` slices of 1/rate s.
 * peak is the loudest sample of the slice, rms its loudness, and low / mid / high the strength (RMS) of each band,
 * all as parts of the song's loudest sample, so a quiet master still fills the height. The bands share that one
 * scale: music has far more energy in the bass than in the highs, and waveColor weighs them for that.
 */
export function analyzeWave(channels, sampleRate, rate = WAVE_RATE) {
  const x = mono(channels);
  const n = x.length;
  const per = sampleRate / rate;
  const length = Math.ceil(n / per);
  const peak = new Float32Array(length);
  const rms = new Float32Array(length);
  let loudest = 0;
  for (let s = 0; s < length; s++) {
    let pk = 0;
    let sum = 0;
    const start = Math.floor(s * per);
    const end = Math.min(n, Math.floor((s + 1) * per));
    for (let i = start; i < end; i++) {
      const a = x[i] < 0 ? -x[i] : x[i];
      if (a > pk) pk = a;
      sum += a * a;
    }
    peak[s] = pk;
    rms[s] = end > start ? Math.sqrt(sum / (end - start)) : 0;
    if (pk > loudest) loudest = pk;
  }
  const lp = (hz) => biquad('lp', hz, sampleRate);
  const hp = (hz) => biquad('hp', hz, sampleRate);
  const low = bandRms(x, [lp(LOW_HZ), lp(LOW_HZ)], per, length);
  const mid = bandRms(x, [hp(LOW_HZ), lp(HIGH_HZ)], per, length);
  const high = bandRms(x, [hp(HIGH_HZ), hp(HIGH_HZ)], per, length);
  if (loudest > 0) for (const a of [peak, rms, low, mid, high]) for (let s = 0; s < length; s++) a[s] /= loudest;
  return { rate, duration: n / sampleRate, length, peak, rms, low, mid, high };
}

function mono(channels) {
  if (channels.length === 1) return channels[0];
  const n = channels[0]?.length ?? 0;
  const out = new Float32Array(n);
  for (const c of channels) for (let i = 0; i < n; i++) out[i] += c[i];
  for (let i = 0; i < n; i++) out[i] /= channels.length;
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
function bandRms(x, filters, per, length) {
  const y = new Float32Array(x); // filtered in place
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
  const rms = new Float32Array(length);
  for (let s = 0; s < length; s++) {
    const start = Math.floor(s * per);
    const end = Math.min(y.length, Math.floor((s + 1) * per));
    let sum = 0;
    for (let i = start; i < end; i++) sum += y[i] * y[i];
    rms[s] = end > start ? Math.sqrt(sum / (end - start)) : 0;
  }
  return rms;
}

/**
 * The slices from `from` to `to` seconds as one column: { peak, rms, low, mid, high } (the largest of each), or null
 * outside the song.
 */
export function waveColumn(wave, from, to) {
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
