//! A song's waveform: the same analysis and look as Cratify's (static/js/waveData.js and
//! waveform.js), ported so the two can be compared side by side. Per slice of time: the peak,
//! the loudness, and how much of it is bass, mids and highs (drawn as colour).
//!
//! Worked out as the samples come (`Builder`), so a song is never copied whole: from the decoded
//! song, or for a long one (kept only around the playhead) from a second pass over the file.

use super::decode::{self, Pcm};
use std::path::Path;

pub const WAVE_RATE: f64 = 600.0; // slices per second
const RELEASE_MS: f64 = 20.0;
const LOW_HZ: f64 = 200.0;
const HIGH_HZ: f64 = 2500.0;
/// Longer songs get no waveform (as in Cratify).
pub const MAX_SECONDS: f64 = 90.0 * 60.0;

/// Parts of the song's loudest sample, as 0–255 (plenty for a 140 pt tall picture, a fifth of
/// the memory of `f32`).
pub struct Wave {
    pub rate: f64,
    pub duration: f64,
    pub len: usize,
    peak: Vec<u8>,
    rms: Vec<u8>,
    low: Vec<u8>,
    mid: Vec<u8>,
    high: Vec<u8>,
}

#[derive(Clone, Copy, Default)]
pub struct Column {
    pub peak: f32,
    pub rms: f32,
    pub low: f32,
    pub mid: f32,
    pub high: f32,
}

/// One band: two filters in a row, then its energy, the largest in each slice.
struct Band {
    filters: [[f64; 5]; 2],
    /// Per filter: x1, x2, y1, y2.
    state: [[f64; 4]; 2],
    e: f64,
    m: f64,
    out: Vec<f32>,
}

impl Band {
    fn new(filters: [[f64; 5]; 2]) -> Band {
        Band { filters, state: [[0.0; 4]; 2], e: 0.0, m: 0.0, out: Vec::new() }
    }

    #[inline]
    fn push(&mut self, v: f32, k: f64) {
        let mut y = v;
        for (f, s) in self.filters.iter().zip(self.state.iter_mut()) {
            let x0 = f64::from(y);
            let r = f[0] * x0 + f[1] * s[0] + f[2] * s[1] - f[3] * s[2] - f[4] * s[3];
            *s = [x0, s[0], r, s[2]];
            y = r as f32; // each filter's output as f32, as the batch version kept it
        }
        let y = f64::from(y);
        self.e += (y * y - self.e) * k;
        if self.e > self.m {
            self.m = self.e;
        }
    }

    fn close(&mut self) {
        self.out.push(self.m.sqrt() as f32);
        self.m = 0.0;
    }
}

/// The waveform, worked out a block of samples at a time: mixed to mono at about 22 kHz, then per
/// slice the peak envelope, the loudness and three bands.
pub struct Builder {
    step: usize,
    k: f32,
    acc: f32,
    cnt: usize,
    sr: f64,
    per: f64,
    /// Mono samples so far.
    n: usize,
    slice: usize,
    slice_end: usize,
    fall: f32,
    pe: f32,
    pm: f32,
    peak: Vec<f32>,
    ek: f64,
    re: f64,
    rm: f64,
    rms: Vec<f32>,
    bands: [Band; 3],
}

impl Builder {
    pub fn new(rate: u32) -> Builder {
        let rate = f64::from(rate);
        let step = ((rate / 22_050.0).floor() as usize).max(1);
        let sr = rate / step as f64;
        let per = sr / WAVE_RATE;
        let lp = |hz| biquad(true, hz, sr);
        let hp = |hz| biquad(false, hz, sr);
        Builder {
            step,
            k: 1.0 / (2.0 * step as f32),
            acc: 0.0,
            cnt: 0,
            sr,
            per,
            n: 0,
            slice: 0,
            slice_end: per.floor() as usize,
            fall: (-1000.0 / (RELEASE_MS * sr)).exp() as f32,
            pe: 0.0,
            pm: 0.0,
            peak: Vec::new(),
            ek: 1.0 - (-1000.0 / (RELEASE_MS * sr)).exp(),
            re: 0.0,
            rm: 0.0,
            rms: Vec::new(),
            bands: [Band::new([lp(LOW_HZ), lp(LOW_HZ)]), Band::new([hp(LOW_HZ), lp(HIGH_HZ)]), Band::new([hp(HIGH_HZ), hp(HIGH_HZ)])],
        }
    }

    /// Seconds taken in so far.
    pub fn seconds(&self) -> f64 {
        self.n as f64 / self.sr
    }

    pub fn push_i16(&mut self, stereo: &[i16]) {
        for fr in stereo.as_chunks::<2>().0 {
            self.frame(f32::from(fr[0]) + f32::from(fr[1]));
        }
    }

    pub fn push_f32(&mut self, stereo: &[f32]) {
        for fr in stereo.as_chunks::<2>().0 {
            self.frame(fr[0] + fr[1]);
        }
    }

    #[inline]
    fn frame(&mut self, lr: f32) {
        self.acc += lr;
        self.cnt += 1;
        if self.cnt == self.step {
            let v = self.acc * self.k;
            self.acc = 0.0;
            self.cnt = 0;
            self.sample(v);
        }
    }

    #[inline]
    fn sample(&mut self, v: f32) {
        while self.n >= self.slice_end {
            self.close();
        }
        let a = v.abs();
        self.pe = if a > self.pe { a } else { self.pe * self.fall };
        if self.pe > self.pm {
            self.pm = self.pe;
        }
        let x = f64::from(v);
        self.re += (x * x - self.re) * self.ek;
        if self.re > self.rm {
            self.rm = self.re;
        }
        for b in &mut self.bands {
            b.push(v, self.ek);
        }
        self.n += 1;
    }

    fn close(&mut self) {
        self.peak.push(self.pm);
        self.pm = 0.0;
        self.rms.push(self.rm.sqrt() as f32);
        self.rm = 0.0;
        for b in &mut self.bands {
            b.close();
        }
        self.slice += 1;
        self.slice_end = ((self.slice + 1) as f64 * self.per).floor() as usize;
    }

    /// The waveform (None for no samples).
    pub fn finish(mut self) -> Option<Wave> {
        if self.n == 0 {
            return None;
        }
        let len = (self.n as f64 / self.per).ceil() as usize;
        if self.peak.len() < len {
            self.close(); // the last slice, cut short by the song's end
        }
        let loudest = self.peak.iter().copied().fold(0f32, f32::max);
        let q = |a: Vec<f32>| -> Vec<u8> {
            let s = if loudest > 0.0 { 255.0 / loudest } else { 0.0 };
            let mut v: Vec<u8> = a.into_iter().map(|v| (v * s).round().clamp(0.0, 255.0) as u8).collect();
            v.resize(len, 0);
            v
        };
        let [low, mid, high] = self.bands;
        Some(Wave {
            rate: WAVE_RATE,
            duration: self.n as f64 / self.sr,
            len,
            peak: q(self.peak),
            rms: q(self.rms),
            low: q(low.out),
            mid: q(mid.out),
            high: q(high.out),
        })
    }
}

/// The waveform of a song decoded whole (None when cancelled or empty).
pub fn analyze(pcm: &Pcm) -> Option<Wave> {
    let mut b = Builder::new(pcm.rate);
    pcm.for_each_chunk(|c| {
        if !pcm.cancelled() {
            b.push_i16(c);
        }
    });
    if pcm.cancelled() { None } else { b.finish() }
}

/// Why a song has no waveform.
pub enum NoWave {
    Cancelled,
    TooLong,
    Failed(String),
}

/// The waveform of a long song, from a pass of its own over the file (the song is kept only around
/// the playhead).
pub fn analyze_file(path: &Path, pcm: &Pcm) -> Result<Wave, NoWave> {
    if pcm.seconds() > MAX_SECONDS {
        return Err(NoWave::TooLong);
    }
    let mut b = Builder::new(pcm.rate);
    let mut too_long = false;
    decode::read_file(path, &|| pcm.cancelled(), |block| {
        if b.seconds() > MAX_SECONDS {
            too_long = true; // a header without a length: found out on the way
        } else {
            b.push_f32(block);
        }
    })
    .map_err(NoWave::Failed)?;
    if pcm.cancelled() {
        return Err(NoWave::Cancelled);
    }
    if too_long {
        return Err(NoWave::TooLong);
    }
    b.finish().ok_or(NoWave::Failed("no samples".into()))
}

/// A 2nd-order Butterworth low- or high-pass filter (RBJ cookbook): [b0, b1, b2, a1, a2].
fn biquad(lowpass: bool, hz: f64, sr: f64) -> [f64; 5] {
    let w = 2.0 * std::f64::consts::PI * hz.min(sr * 0.45) / sr;
    let cos = w.cos();
    let alpha = w.sin() / (2.0 * std::f64::consts::FRAC_1_SQRT_2);
    let a0 = 1.0 + alpha;
    let b = if lowpass {
        [(1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0]
    } else {
        [(1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0]
    };
    [b[0] / a0, b[1] / a0, b[2] / a0, (-2.0 * cos) / a0, (1.0 - alpha) / a0]
}

impl Wave {
    fn at(&self, i: usize) -> Column {
        let f = |a: &Vec<u8>| f32::from(a[i]) / 255.0;
        Column { peak: f(&self.peak), rms: f(&self.rms), low: f(&self.low), mid: f(&self.mid), high: f(&self.high) }
    }

    /// The slices from `from` to `to` seconds as one column (the largest of each), or None
    /// outside the song.
    pub fn column(&self, from: f64, to: f64) -> Option<Column> {
        if self.len == 0 {
            return None;
        }
        // Closer than a slice per column (zoomed in): between the two nearest slices.
        if (to - from) * self.rate < 1.0 {
            let at = (from + to) / 2.0 * self.rate - 0.5;
            if at < -0.5 || at > self.len as f64 - 0.5 || self.len < 2 {
                return None;
            }
            let i = (at.floor().max(0.0) as usize).min(self.len - 2);
            let u = (at - i as f64).clamp(0.0, 1.0) as f32;
            let (a, b) = (self.at(i), self.at(i + 1));
            let l = |p: f32, q: f32| p + (q - p) * u;
            return Some(Column { peak: l(a.peak, b.peak), rms: l(a.rms, b.rms), low: l(a.low, b.low), mid: l(a.mid, b.mid), high: l(a.high, b.high) });
        }
        let a = (from * self.rate).floor();
        let b = (to * self.rate).floor().max(a + 1.0);
        if b <= 0.0 || a >= self.len as f64 {
            return None;
        }
        let (a, b) = (a.max(0.0) as usize, (b as usize).min(self.len));
        let mut m = [0u8; 5];
        for i in a..b {
            m[0] = m[0].max(self.peak[i]);
            m[1] = m[1].max(self.rms[i]);
            m[2] = m[2].max(self.low[i]);
            m[3] = m[3].max(self.mid[i]);
            m[4] = m[4].max(self.high[i]);
        }
        let f = |v: u8| f32::from(v) / 255.0;
        Some(Column { peak: f(m[0]), rms: f(m[1]), low: f(m[2]), mid: f(m[3]), high: f(m[4]) })
    }

    pub fn bytes(&self) -> usize {
        self.len * 5
    }
}

const MID_WEIGHT: f32 = 1.7;
const HIGH_WEIGHT: f32 = 2.8;

/// A column's colour: bass red, mids green, highs blue, the strongest (weighted) at full strength.
pub fn color(c: &Column) -> [f32; 3] {
    let (l, m, h) = (c.low, c.mid * MID_WEIGHT, c.high * HIGH_WEIGHT);
    let max = l.max(m).max(h);
    if max <= 0.0 {
        return [90.0, 90.0, 90.0];
    }
    let k = |v: f32| (30.0 + 225.0 * (v / max).powf(2.5)).round();
    [k(l), k(m), k(h)]
}

pub const BG: [u8; 3] = [0x0b, 0x0d, 0x11];
const OUTLINE: f32 = 0.7;
const COLOR_SPREAD: usize = 2;

/// Paints `cols` (one per pixel column) into `rgba` (`w` × `h`, sRGB): the outline is the peak,
/// the bright core the loudness, as Cratify's paintColumns.
pub fn paint_columns(rgba: &mut [u8], w: usize, h: usize, cols: &[Option<Column>]) {
    for px in rgba.as_chunks_mut::<4>().0 {
        px.copy_from_slice(&[BG[0], BG[1], BG[2], 255]);
    }
    let rgb: Vec<Option<[f32; 3]>> = cols.iter().map(|c| c.filter(|c| c.peak > 0.0).map(|c| color(&c))).collect();
    let mid = h as f32 / 2.0;
    let reach = mid - 1.0;
    for x in 0..w.min(cols.len()) {
        let (Some(_), Some(c)) = (rgb[x], cols[x]) else { continue };
        let (mut r, mut g, mut b, mut k) = (0f32, 0f32, 0f32, 0f32);
        for v in rgb[x.saturating_sub(COLOR_SPREAD)..=(x + COLOR_SPREAD).min(w - 1)].iter().flatten() {
            r += v[0];
            g += v[1];
            b += v[2];
            k += 1.0;
        }
        let (r, g, b) = (r / k, g / k, b / k);
        let outer = [(r * OUTLINE).round() as u8, (g * OUTLINE).round() as u8, (b * OUTLINE).round() as u8];
        let inner = [r.round() as u8, g.round() as u8, b.round() as u8];
        let hp = (c.peak * reach).round().max(1.0);
        let hr = hp.min(((c.rms * 1.6).min(1.0) * reach).round());
        let top = (mid - hp).round().max(0.0) as usize;
        let bottom = ((mid + hp).round() as usize).min(h - 1);
        for y in top..=bottom {
            let px = &mut rgba[(y * w + x) * 4..(y * w + x) * 4 + 3];
            px.copy_from_slice(if (y as f32 - mid).abs() <= hr { &inner } else { &outer });
        }
    }
}

/// Blends a white rectangle at `alpha` into `rgba` (sRGB, as a canvas does).
#[allow(clippy::too_many_arguments)]
pub fn blend_white(rgba: &mut [u8], w: usize, h: usize, x0: i64, y0: i64, rw: i64, rh: i64, alpha: f32) {
    let (xa, xb) = (x0.max(0) as usize, ((x0 + rw).max(0) as usize).min(w));
    let (ya, yb) = (y0.max(0) as usize, ((y0 + rh).max(0) as usize).min(h));
    for y in ya..yb {
        for x in xa..xb {
            let i = (y * w + x) * 4;
            for c in &mut rgba[i..i + 3] {
                *c = (f32::from(*c) * (1.0 - alpha) + 255.0 * alpha).round() as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The batch analysis this file had before, kept to check the streaming one against.
    fn slice_bounds(s: usize, per: f64, n: usize) -> (usize, usize) {
        let end = (((s + 1) as f64 * per).floor() as usize).min(n);
        (((s as f64 * per).floor() as usize).min(end), end)
    }
    fn peak_envelope(x: &[f32], per: f64, len: usize, sr: f64) -> Vec<f32> {
        let fall = (-1000.0 / (RELEASE_MS * sr)).exp() as f32;
        let mut out = vec![0f32; len];
        let mut e = 0f32;
        for (s, o) in out.iter_mut().enumerate() {
            let (a, b) = slice_bounds(s, per, x.len());
            let mut m = 0f32;
            for &v in &x[a..b] {
                let a = v.abs();
                e = if a > e { a } else { e * fall };
                if e > m {
                    m = e;
                }
            }
            *o = m;
        }
        out
    }
    fn energy_envelope(y: &[f32], per: f64, len: usize, sr: f64) -> Vec<f32> {
        let k = 1.0 - (-1000.0 / (RELEASE_MS * sr)).exp();
        let mut out = vec![0f32; len];
        let mut e = 0f64;
        for (s, o) in out.iter_mut().enumerate() {
            let (a, b) = slice_bounds(s, per, y.len());
            let mut m = 0f64;
            for &v in &y[a..b] {
                let v = f64::from(v);
                e += (v * v - e) * k;
                if e > m {
                    m = e;
                }
            }
            *o = m.sqrt() as f32;
        }
        out
    }
    fn filtered(x: &[f32], filters: &[[f64; 5]], y: &mut [f32]) {
        y.copy_from_slice(x);
        for &[b0, b1, b2, a1, a2] in filters {
            let (mut x1, mut x2, mut y1, mut y2) = (0f64, 0f64, 0f64, 0f64);
            for v in y.iter_mut() {
                let x0 = f64::from(*v);
                let r = b0 * x0 + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
                x2 = x1;
                x1 = x0;
                y2 = y1;
                y1 = r;
                *v = r as f32;
            }
        }
    }
    fn batch(stereo: &[i16], rate: f64) -> Wave {
        let step = ((rate / 22_050.0).floor() as usize).max(1);
        let mut x: Vec<f32> = Vec::new();
        let (mut acc, mut cnt) = (0f32, 0usize);
        let k = 1.0 / (2.0 * step as f32);
        for fr in stereo.as_chunks::<2>().0 {
            acc += f32::from(fr[0]) + f32::from(fr[1]);
            cnt += 1;
            if cnt == step {
                x.push(acc * k);
                acc = 0.0;
                cnt = 0;
            }
        }
        let sr = rate / step as f64;
        let per = sr / WAVE_RATE;
        let n = x.len();
        let len = (n as f64 / per).ceil() as usize;
        let peak = peak_envelope(&x, per, len, sr);
        let rms = energy_envelope(&x, per, len, sr);
        let loudest = peak.iter().copied().fold(0f32, f32::max);
        let mut scratch = vec![0f32; n];
        let lp = |hz| biquad(true, hz, sr);
        let hp = |hz| biquad(false, hz, sr);
        let mut band = |filters: &[[f64; 5]]| {
            filtered(&x, filters, &mut scratch);
            energy_envelope(&scratch, per, len, sr)
        };
        let low = band(&[lp(LOW_HZ), lp(LOW_HZ)]);
        let mid = band(&[hp(LOW_HZ), lp(HIGH_HZ)]);
        let high = band(&[hp(HIGH_HZ), hp(HIGH_HZ)]);
        let q = |a: Vec<f32>| -> Vec<u8> {
            let s = if loudest > 0.0 { 255.0 / loudest } else { 0.0 };
            a.into_iter().map(|v| (v * s).round().clamp(0.0, 255.0) as u8).collect()
        };
        Wave { rate: WAVE_RATE, duration: n as f64 / sr, len, peak: q(peak), rms: q(rms), low: q(low), mid: q(mid), high: q(high) }
    }

    #[test]
    fn streaming_matches_the_batch_analysis() {
        for (rate, frames) in [(44_100u32, 44_100 * 3 + 1234), (48_000, 48_000 * 2), (96_000, 96_000 + 77)] {
            // a kick, a mid tone and noise-like highs
            let mut seed = 12345u32;
            let stereo: Vec<i16> = (0..frames)
                .flat_map(|i| {
                    let t = i as f32 / rate as f32;
                    seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                    let noise = ((seed >> 16) as f32 / 32_768.0 - 1.0) * 0.1;
                    let v = (t * 60.0 * std::f32::consts::TAU).sin() * (1.0 - (t * 2.0).fract()) * 0.6 + (t * 880.0 * std::f32::consts::TAU).sin() * 0.2 + noise;
                    let s = (v * 16_384.0) as i16;
                    [s, s / 2]
                })
                .collect();
            let want = batch(&stereo, f64::from(rate));
            let mut b = Builder::new(rate);
            for block in stereo.chunks(2 * 1000 + 6) {
                b.push_i16(block);
            }
            let got = b.finish().unwrap();
            assert_eq!(got.len, want.len, "{rate}");
            assert_eq!(got.duration, want.duration);
            assert!(got.peak == want.peak && got.rms == want.rms, "{rate}: peak / loudness");
            assert!(got.low == want.low && got.mid == want.mid && got.high == want.high, "{rate}: bands");
        }
    }

    /// From tests/js/wave.test.mjs: the analysis on test tones, at 22,050 Hz as there (the rate it
    /// analyses at, so no samples are averaged first: that would also dull an 8 kHz tone by cos(π·8000/44100)).
    const RATE: u32 = 22_050;

    fn tone(hz: f32, sec: f32, gain: f32, rate: u32) -> Vec<f32> {
        (0..(sec * rate as f32).round() as usize).map(|i| gain * (std::f32::consts::TAU * hz * i as f32 / rate as f32).sin()).collect()
    }

    #[test]
    fn samples_are_mixed_to_mono_averaging_the_channels_and_every_step_frames() {
        // From mixDown in tests/js/wave.test.mjs: at 44.1 kHz every 2 frames make one sample at 22,050 Hz.
        let mut b = Builder::new(44_100);
        b.push_f32(&[1.0, 3.0, 3.0, 5.0, 5.0, 7.0, 7.0, 9.0, 9.0, 11.0]);
        assert_eq!((b.n, b.cnt), (2, 1)); // (1+3+3+5)/4 = 3 and (5+7+7+9)/4 = 7; the odd last frame waits
        assert_eq!(b.pm, 7.0); // the loudest sample so far
        let mut one = Builder::new(22_050); // at 22,050 Hz each frame is a sample: the mean of its channels
        one.push_f32(&[1.0, 3.0, 9.0, 11.0]);
        assert_eq!((one.n, one.cnt, one.pm), (2, 0, 10.0));
    }

    fn wave_of(left: &[f32], right: &[f32], rate: u32) -> Wave {
        let stereo: Vec<f32> = left.iter().zip(right).flat_map(|(l, r)| [*l, *r]).collect();
        let mut b = Builder::new(rate);
        b.push_f32(&stereo);
        b.finish().unwrap()
    }

    #[test]
    fn a_second_of_sound_makes_wave_rate_slices_the_loudest_one_at_1() {
        let rate = RATE;
        let mono: Vec<f32> = tone(1000.0, 0.5, 0.2, rate).into_iter().chain(tone(1000.0, 0.5, 0.8, rate)).collect();
        let wave = wave_of(&mono, &mono, rate);
        assert_eq!(wave.len, WAVE_RATE as usize);
        assert!((wave.duration - 1.0).abs() < 1e-9);
        let slice = |i: f64| wave.column(i / WAVE_RATE, (i + 1.0) / WAVE_RATE).unwrap();
        assert!((slice(450.0).peak - 1.0).abs() < 0.01);
        assert!((slice(150.0).peak - 0.25).abs() < 0.01); // quieter half: a quarter of the loudest
    }

    #[test]
    fn bass_mids_and_highs_land_in_their_own_band() {
        // 0–1 s a 60 Hz bass, 1–2 s a 1 kHz tone, 2–3 s an 8 kHz hat-like tone
        let rate = RATE;
        let mono: Vec<f32> = tone(60.0, 1.0, 1.0, rate).into_iter().chain(tone(1000.0, 1.0, 1.0, rate)).chain(tone(8000.0, 1.0, 1.0, rate)).collect();
        let wave = wave_of(&mono, &mono, rate);
        let at = |sec: f64| wave.column(sec, sec + 0.3).unwrap();
        let (bass, mids, highs) = (at(0.4), at(1.4), at(2.4));
        let show = |c: &Column| format!("low {} mid {} high {} rms {}", c.low, c.mid, c.high, c.rms);
        // one scale for all bands: a full-scale sine has an RMS of 0.71 in its own band and little in the others
        assert!(bass.low > 0.6 && bass.mid < 0.15 && bass.high < 0.01, "{}", show(&bass));
        assert!(mids.mid > 0.6 && mids.low < 0.05 && mids.high < 0.2, "{}", show(&mids));
        assert!(highs.high > 0.6 && highs.low < 0.01, "{}", show(&highs));
        assert!((mids.rms - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.02, "{}", show(&mids));
        // and the colors follow: red for bass, blue for highs, green for mids
        let (c1, c2, c3) = (color(&bass), color(&mids), color(&highs));
        assert!(c1[0] > c1[2] && c3[2] > c3[0] && c2[1] > c2[0]);
    }

    #[test]
    fn stereo_is_mixed_to_one_and_a_column_outside_the_song_is_none() {
        let rate = RATE;
        let l = tone(1000.0, 0.2, 1.0, rate);
        let r: Vec<f32> = l.iter().map(|v| -v).collect(); // opposite phase: mixes to silence
        let wave = wave_of(&l, &r, rate);
        assert!(wave.column(-1.0, -0.5).is_none());
        assert!(wave.column(5.0, 6.0).is_none());
        assert!(wave.column(0.0, 0.2).is_some_and(|c| c.peak == 0.0));
    }
}
