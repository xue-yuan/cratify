// Works out a waveform off the page's thread (a few hundred ms for a song): waveform.js hands over the samples, mixed
// into one channel.
import { analyzeWave } from './waveData.js';

self.onmessage = ({ data: { id, x, sampleRate } }) => {
  try {
    const wave = analyzeWave([x], sampleRate);
    self.postMessage({ id, wave }, [wave.peak.buffer, wave.rms.buffer, wave.low.buffer, wave.mid.buffer, wave.high.buffer]);
  } catch (err) {
    self.postMessage({ id, error: String(err?.message || err) });
  }
};
