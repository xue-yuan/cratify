// Works out a waveform off the page's thread (a few hundred ms for a song): waveform.js posts the decoded samples.
import { analyzeWave } from './waveData.js';

self.onmessage = ({ data: { id, channels, sampleRate } }) => {
  try {
    const wave = analyzeWave(channels, sampleRate);
    self.postMessage({ id, wave }, [wave.peak.buffer, wave.rms.buffer, wave.low.buffer, wave.mid.buffer, wave.high.buffer]);
  } catch (err) {
    self.postMessage({ id, error: String(err?.message || err) });
  }
};
