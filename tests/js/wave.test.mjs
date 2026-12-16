// The player's waveform: slicing decoded samples into peaks and bands, and the beats of Serato's beatgrid it draws.
import './setup.mjs';
import assert from 'node:assert/strict';
import { test } from 'node:test';

const { analyzeWave, mixDown, waveColor, waveColumn } = await import('../../static/js/waveData.js');
const { gridBeats } = await import('../../static/js/model.js');

const RATE = 22050;
const tone = (hz, sec, gain = 1) => Float32Array.from({ length: Math.round(sec * RATE) }, (_, i) => gain * Math.sin((2 * Math.PI * hz * i) / RATE));
const concat = (...parts) => {
  const out = new Float32Array(parts.reduce((n, p) => n + p.length, 0));
  let at = 0;
  for (const p of parts) out.set(p, (at += p.length) - p.length);
  return out;
};

test('a second of sound makes WAVE_RATE slices, the loudest one at 1', () => {
  const wave = analyzeWave([concat(tone(1000, 0.5, 0.2), tone(1000, 0.5, 0.8))], RATE, 200);
  assert.equal(wave.length, 200);
  assert.ok(Math.abs(wave.duration - 1) < 1e-9);
  assert.ok(Math.abs(wave.peak[150] - 1) < 0.01);
  assert.ok(Math.abs(wave.peak[50] - 0.25) < 0.01); // quieter half: a quarter of the loudest
});

test('mixDown averages the channels and every step samples, into a new array', () => {
  const left = Float32Array.from([1, 3, 5, 7, 9]);
  const right = Float32Array.from([3, 5, 7, 9, 11]);
  assert.deepEqual([...mixDown([left, right], 2)], [3, 7]); // the odd last sample is left out
  const one = mixDown([left], 1);
  assert.deepEqual([...one], [...left]);
  assert.notEqual(one, left); // a copy: the player plays from the decoded samples, and the copy is handed away
});

test('bass, mids and highs land in their own band', () => {
  // 0–1 s a 60 Hz bass, 1–2 s a 1 kHz tone, 2–3 s an 8 kHz hat-like tone
  const wave = analyzeWave([concat(tone(60, 1), tone(1000, 1), tone(8000, 1))], RATE, 100);
  const at = (sec) => waveColumn(wave, sec, sec + 0.3);
  const bass = at(0.4);
  const mids = at(1.4);
  const highs = at(2.4);
  // one scale for all bands: a full-scale sine has an RMS of 0.71 in its own band and little in the others
  assert.ok(bass.low > 0.6 && bass.mid < 0.15 && bass.high < 0.01, JSON.stringify(bass));
  assert.ok(mids.mid > 0.6 && mids.low < 0.05 && mids.high < 0.2, JSON.stringify(mids));
  assert.ok(highs.high > 0.6 && highs.low < 0.01, JSON.stringify(highs));
  assert.ok(Math.abs(mids.rms - Math.SQRT1_2) < 0.02, String(mids.rms)); // whole periods in each slice
  // and the colors follow: red for bass, blue for highs
  const [r1, , b1] = waveColor(bass);
  const [r3, , b3] = waveColor(highs);
  const [r2, g2] = waveColor(mids);
  assert.ok(r1 > b1 && b3 > r3 && g2 > r2);
});

test('stereo is mixed to one, and a column outside the song is null', () => {
  const l = tone(1000, 0.2);
  const r = l.map((v) => -v); // opposite phase: mixes to silence
  const wave = analyzeWave([l, r], RATE, 100);
  assert.equal(waveColumn(wave, -1, -0.5), null);
  assert.equal(waveColumn(wave, 5, 6), null);
  assert.ok(Array.from(wave.peak).every((v) => v === 0));
});

test('the beats of a one-marker grid go back to 0 and on past the marker', () => {
  const grid = [{ pos: 1.0, bpm: 120 }]; // a beat every 0.5 s, first marker at 1 s
  assert.deepEqual(
    gridBeats(grid, 0, 2.2).map((b) => [b.t, b.n]),
    [
      [0, -2],
      [0.5, -1],
      [1, 0],
      [1.5, 1],
      [2, 2],
    ],
  );
  assert.deepEqual(gridBeats(null, 0, 10), []);
});

test('a grid with several markers counts beats across them (bars of 4 from the first marker)', () => {
  const grid = [
    { pos: 1, beats: 4 }, // 1 → 3: four beats of 0.5 s
    { pos: 3, bpm: 60 }, // then a beat a second
  ];
  const beats = gridBeats(grid, 2.6, 6.1);
  assert.deepEqual(
    beats.map((b) => [b.t, b.n]),
    [
      [3, 4],
      [4, 5],
      [5, 6],
      [6, 7],
    ],
  );
  assert.equal(beats.filter((b) => b.n % 4 === 0).length, 1); // the second marker starts bar 2
  assert.equal(gridBeats(grid, 0, 100, 10).length, 10); // capped
});

test('a cue set by ear goes into Serato’s time, which runs behind the player’s on most MP3s', async () => {
  const { cueMsAt, toPlayerTime, toSeratoTime } = await import('../../static/js/model.js');
  const mp3 = { grid: [{ pos: 0.5, bpm: 120 }], shiftMs: 38 }; // Serato hears a beat at 10.0 s where the player is at 9.962 s
  assert.equal(cueMsAt(9.962, mp3, false), 10000);
  assert.equal(cueMsAt(9.9, mp3, true), 10000); // snapped in Serato's time: 9.938 → beat 10.0
  assert.ok(Math.abs(toPlayerTime(10, mp3) - 9.962) < 1e-9);
  assert.ok(Math.abs(toSeratoTime(toPlayerTime(3.21, mp3), mp3) - 3.21) < 1e-9);
  const m4a = { grid: null, shiftMs: 0 };
  assert.equal(cueMsAt(12.3456, m4a, true), 12346); // no grid: where it was heard
  assert.equal(toPlayerTime(5, undefined), 5);
  assert.equal(cueMsAt(0.01, mp3, false), 48);
  assert.equal(cueMsAt(-1, { shiftMs: 0 }, false), 0);
});
