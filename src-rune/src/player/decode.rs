//! Decoding a song with macOS's own decoder (AudioToolbox `ExtAudioFile`), the one WebKit uses too,
//! so positions match the Cratify app and the Serato timing shift measured against it still holds.
//! (Rune's `AudioClip` tries its own Rust MP3 decoder first, which trims the encoder delay
//! differently.)
//!
//! The samples land in `Pcm` a chunk at a time, so a song can start playing as soon as its first
//! chunk is in. A song of up to `LONG_SECONDS` is decoded whole, from the start, and kept. A longer
//! one (a mix) is kept only around where it plays (`Ring`): the decoder fills what lies ahead of
//! the playhead, and starts again from where the song jumps to; the oldest chunks make room.

use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering, fence};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// Frames per chunk (0.37 s at 44.1 kHz): the first one is ready a few ms after decoding starts.
pub const CHUNK_SHIFT: u32 = 14;
pub const CHUNK: u64 = 1 << CHUNK_SHIFT;
const CHUNK_MASK: u64 = CHUNK - 1;
/// Songs longer than this (by their header), or of no known length, are kept only around the
/// playhead.
pub const LONG_SECONDS: u64 = 20 * 60;
/// Room for a whole song (its header can be a little short).
const WHOLE_MAX_SECONDS: u64 = 30 * 60;
/// A long song's ring: 256 chunks, 16 MB (95 s at 44.1 kHz). Kept decoded: `AHEAD` chunks past the
/// playhead (59 s at 44.1 kHz); behind it, what was played, until the ring wraps (35 s and more).
const RING: u64 = 256;
const AHEAD: u64 = 160;
/// How often the long song's decoder looks at the playhead when nothing wakes it.
const IDLE_LOOK: Duration = Duration::from_millis(500);
/// Samples are kept as `i16` at this scale: 15 bits below full scale (90 dB), and room for decoded
/// peaks up to +6 dBFS.
const TO_I16: f32 = 16_384.0;
const FROM_I16: f32 = 1.0 / TO_I16;

#[inline]
fn to_i16(v: f32) -> i16 {
    (v * TO_I16).round().clamp(-32_768.0, 32_767.0) as i16
}

/// A long song's chunks around the playhead. Chunk `c` lives in slot `c % RING`; the audio thread
/// reads a slot while the decoder may be refilling it, so a read is checked against the slot's tag
/// before and after (a seqlock) and counts as silence when the slot changed in between.
struct Ring {
    /// Per slot: the chunk in it plus one; 0 while it is empty or being rewritten.
    tags: Box<[AtomicU64]>,
    /// Per slot: frames in it (the last chunk is shorter).
    lens: Box<[AtomicU32]>,
    /// `RING` × `CHUNK` frames, each left in the low and right in the high 16 bits.
    data: Box<[AtomicU32]>,
}

impl Ring {
    fn new() -> Ring {
        let n = RING as usize;
        Ring {
            tags: (0..n).map(|_| AtomicU64::new(0)).collect(),
            lens: (0..n).map(|_| AtomicU32::new(0)).collect(),
            data: std::iter::repeat_with(|| AtomicU32::new(0)).take(n * CHUNK as usize).collect(),
        }
    }

    fn has_chunk(&self, chunk: u64) -> bool {
        self.tags[(chunk % RING) as usize].load(Ordering::Acquire) == chunk + 1
    }

    /// Puts `frames` (stereo interleaved) in as chunk `chunk`, in place of what its slot held.
    fn write(&self, chunk: u64, frames: &[i16]) {
        let slot = (chunk % RING) as usize;
        self.tags[slot].store(0, Ordering::Relaxed);
        fence(Ordering::Release);
        let base = slot * CHUNK as usize;
        let n = (frames.len() / 2).min(CHUNK as usize);
        for (i, fr) in frames.as_chunks::<2>().0.iter().take(n).enumerate() {
            let packed = u32::from(fr[0] as u16) | (u32::from(fr[1] as u16) << 16);
            self.data[base + i].store(packed, Ordering::Relaxed);
        }
        self.lens[slot].store(n as u32, Ordering::Relaxed);
        self.tags[slot].store(chunk + 1, Ordering::Release);
    }

    /// The frame, or None when it is not in the ring (or was being replaced while read).
    #[inline]
    fn read(&self, frame: u64) -> Option<(i16, i16)> {
        let chunk = frame >> CHUNK_SHIFT;
        let slot = (chunk % RING) as usize;
        let tag = self.tags[slot].load(Ordering::Acquire);
        let i = (frame & CHUNK_MASK) as usize;
        if tag != chunk + 1 || i >= self.lens[slot].load(Ordering::Relaxed) as usize {
            return None;
        }
        let v = self.data[slot * CHUNK as usize + i].load(Ordering::Relaxed);
        fence(Ordering::Acquire);
        (self.tags[slot].load(Ordering::Relaxed) == tag).then_some((v as u16 as i16, (v >> 16) as u16 as i16))
    }

    fn available(&self, frame: u64) -> bool {
        let chunk = frame >> CHUNK_SHIFT;
        let slot = (chunk % RING) as usize;
        self.tags[slot].load(Ordering::Acquire) == chunk + 1 && ((frame & CHUNK_MASK) as u32) < self.lens[slot].load(Ordering::Relaxed)
    }
}

enum Store {
    /// The whole song, filled in from the start: every chunk below `ready` is set.
    Whole { chunks: Box<[OnceLock<Box<[i16]>>]>, ready: AtomicU64 },
    /// A long song: the chunks around the playhead.
    Window(Ring),
}

/// A song's samples as stereo interleaved `i16` (full scale at half the range, so peaks above 0 dBFS from the
/// decoder are kept), filled in by the decoder while it plays: half the memory of `f32`.
pub struct Pcm {
    pub rate: u32,
    store: Store,
    /// The song's length in frames, once the decoder has reached its end (u64::MAX until then).
    end: AtomicU64,
    failed: OnceLock<String>,
    /// The decoder stops when this is set (another song was picked).
    cancel: AtomicBool,
    /// Where the song plays (a frame): what a long song's decoder keeps decoded ahead of.
    head: AtomicU64,
    /// The decoder's thread, woken when the song jumps or is let go.
    decoder: OnceLock<std::thread::Thread>,
    /// The file's length in frames as its header says (before decoding), 0 when unknown.
    pub length_estimate: u64,
}

impl Pcm {
    fn new(rate: u32, length_estimate: u64) -> Pcm {
        let long = length_estimate == 0 || length_estimate > LONG_SECONDS * u64::from(rate);
        let store = if long {
            Store::Window(Ring::new())
        } else {
            let n = (WHOLE_MAX_SECONDS * u64::from(rate)).div_ceil(CHUNK) as usize;
            Store::Whole { chunks: (0..n).map(|_| OnceLock::new()).collect(), ready: AtomicU64::new(0) }
        };
        Pcm {
            rate,
            store,
            end: AtomicU64::new(u64::MAX),
            failed: OnceLock::new(),
            cancel: AtomicBool::new(false),
            head: AtomicU64::new(0),
            decoder: OnceLock::new(),
            length_estimate,
        }
    }

    /// Kept only around the playhead (a long song).
    pub fn is_window(&self) -> bool {
        matches!(self.store, Store::Window(_))
    }

    /// The song's length in seconds: once known, else estimated from the header.
    pub fn seconds(&self) -> f64 {
        let frames = match (self.end(), &self.store) {
            (Some(e), _) => e,
            (None, Store::Whole { ready, .. }) => self.length_estimate.max(ready.load(Ordering::Acquire)),
            (None, Store::Window(_)) => self.length_estimate,
        };
        frames as f64 / f64::from(self.rate)
    }

    /// The song's length in frames, once the decoder has reached its end (or stopped on an error).
    pub fn end(&self) -> Option<u64> {
        let e = self.end.load(Ordering::Acquire);
        (e != u64::MAX).then_some(e)
    }

    pub fn error(&self) -> Option<&str> {
        self.failed.get().map(String::as_str)
    }

    /// Whether `frame` is decoded (and kept): playing waits there until it is.
    #[inline]
    pub fn available(&self, frame: u64) -> bool {
        match &self.store {
            Store::Whole { ready, .. } => frame < ready.load(Ordering::Acquire),
            Store::Window(r) => r.available(frame),
        }
    }

    /// Left and right at `frame`, or silence when it is not decoded (yet).
    #[inline]
    pub fn frame(&self, frame: u64) -> (f32, f32) {
        let s = match &self.store {
            Store::Whole { chunks, ready } => {
                if frame >= ready.load(Ordering::Acquire) {
                    return (0.0, 0.0);
                }
                chunks[(frame >> CHUNK_SHIFT) as usize].get().map(|c| {
                    let i = ((frame & CHUNK_MASK) as usize) * 2;
                    (c[i], c[i + 1])
                })
            }
            Store::Window(r) => r.read(frame),
        };
        s.map_or((0.0, 0.0), |(l, r)| (f32::from(l) * FROM_I16, f32::from(r) * FROM_I16))
    }

    /// Where the song plays now, from the audio thread (a store, nothing else).
    #[inline]
    pub fn set_head(&self, frame: u64) {
        self.head.store(frame, Ordering::Relaxed);
    }

    /// The song jumps to `frame` (from the UI): a long song's decoder starts there at once.
    pub fn jump(&self, frame: u64) {
        self.set_head(frame);
        if self.is_window()
            && let Some(t) = self.decoder.get()
        {
            t.unpark();
        }
    }

    /// Another song was picked: the decoder (and a waveform worked out from the file) stops.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(t) = self.decoder.get() {
            t.unpark();
        }
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// Calls `f` with each decoded chunk in order (stereo interleaved): a whole song only.
    pub fn for_each_chunk(&self, mut f: impl FnMut(&[i16])) {
        let Store::Whole { chunks, ready } = &self.store else { return };
        let ready = ready.load(Ordering::Acquire);
        let mut at = 0;
        for c in chunks.iter() {
            if at >= ready {
                break;
            }
            let Some(c) = c.get() else { break };
            let frames = (c.len() as u64 / 2).min(ready - at);
            f(&c[..frames as usize * 2]);
            at += frames;
        }
    }
}

/// Opens `path` and starts decoding it on a new thread, from `at` (a part of the song) for a long
/// one. Returns at once with the `Pcm` it fills; `on_progress` runs once the first chunk is in,
/// `on_done` once the decoder stops (a whole song decoded, an error, or cancelled).
pub fn start(
    path: &Path,
    at: f64,
    on_progress: impl Fn() + Send + 'static,
    on_done: impl FnOnce(&Arc<Pcm>) + Send + 'static,
) -> Result<Arc<Pcm>, String> {
    let file = ExtFile::open(path)?;
    let pcm = Arc::new(Pcm::new(file.rate as u32, file.length_frames()));
    pcm.set_head((at.clamp(0.0, 1.0) * pcm.length_estimate as f64) as u64);
    let out = pcm.clone();
    let thread = std::thread::Builder::new()
        .name("decode".into())
        .spawn(move || {
            let result = match &out.store {
                Store::Whole { .. } => file.read_whole(&out, &on_progress),
                Store::Window(ring) => file.read_window(&out, ring, &on_progress),
            };
            if let Err(e) = result {
                let _ = out.failed.set(e);
            }
            if out.end().is_none() {
                // stopped early (cancelled, or an error): what is in is all there is
                let frames = match &out.store {
                    Store::Whole { ready, .. } => ready.load(Ordering::Acquire),
                    Store::Window(_) => out.length_estimate,
                };
                if !out.cancelled() {
                    out.end.store(frames, Ordering::Release);
                }
            }
            on_done(&out);
        })
        .map_err(|e| e.to_string())?;
    let _ = pcm.decoder.set(thread.thread().clone());
    Ok(pcm)
}

/// Decodes `path` from start to end on this thread, calling `f` with blocks of stereo interleaved
/// samples (for the waveform of a long song, which is not kept). Stops when `cancel` says so.
pub fn read_file(path: &Path, cancel: &dyn Fn() -> bool, mut f: impl FnMut(&[f32])) -> Result<u32, String> {
    let file = ExtFile::open(path)?;
    let ch = file.channels as usize;
    let mut buf = vec![0f32; CHUNK as usize * ch];
    let mut stereo = vec![0f32; CHUNK as usize * 2];
    loop {
        if cancel() {
            return Ok(file.rate as u32);
        }
        let got = file.read(&mut buf)?;
        if got == 0 {
            return Ok(file.rate as u32);
        }
        if ch == 1 {
            for (i, &v) in buf[..got].iter().enumerate() {
                stereo[i * 2] = v;
                stereo[i * 2 + 1] = v;
            }
            f(&stereo[..got * 2]);
        } else {
            f(&buf[..got * 2]);
        }
    }
}

// ---------- AudioToolbox ----------

type OSStatus = i32;
type ExtAudioFileRef = *mut c_void;
type CFURLRef = *const c_void;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct AudioStreamBasicDescription {
    sample_rate: f64,
    format_id: u32,
    format_flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels_per_frame: u32,
    bits_per_channel: u32,
    reserved: u32,
}

#[repr(C)]
struct AudioBuffer {
    number_channels: u32,
    data_byte_size: u32,
    data: *mut c_void,
}

#[repr(C)]
struct AudioBufferList {
    number_buffers: u32,
    buffers: [AudioBuffer; 1],
}

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn ExtAudioFileOpenURL(url: CFURLRef, out: *mut ExtAudioFileRef) -> OSStatus;
    fn ExtAudioFileDispose(file: ExtAudioFileRef) -> OSStatus;
    fn ExtAudioFileGetProperty(file: ExtAudioFileRef, id: u32, size: *mut u32, data: *mut c_void) -> OSStatus;
    fn ExtAudioFileSetProperty(file: ExtAudioFileRef, id: u32, size: u32, data: *const c_void) -> OSStatus;
    fn ExtAudioFileRead(file: ExtAudioFileRef, frames: *mut u32, data: *mut AudioBufferList) -> OSStatus;
    fn ExtAudioFileSeek(file: ExtAudioFileRef, frame: i64) -> OSStatus;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFURLCreateFromFileSystemRepresentation(alloc: *const c_void, buf: *const u8, len: isize, is_dir: u8) -> CFURLRef;
    fn CFRelease(cf: *const c_void);
}

const fn fourcc(s: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*s)
}

const PROP_FILE_FORMAT: u32 = fourcc(b"ffmt");
const PROP_CLIENT_FORMAT: u32 = fourcc(b"cfmt");
const PROP_LENGTH_FRAMES: u32 = fourcc(b"#frm");
const FORMAT_LPCM: u32 = fourcc(b"lpcm");
const FLAG_FLOAT: u32 = 1;
const FLAG_PACKED: u32 = 1 << 3;

struct ExtFile {
    file: ExtAudioFileRef,
    rate: f64,
    channels: u32,
}

// The handle is used by one thread at a time (opened here, read on the decode thread).
unsafe impl Send for ExtFile {}

impl Drop for ExtFile {
    fn drop(&mut self) {
        unsafe { ExtAudioFileDispose(self.file) };
    }
}

impl ExtFile {
    fn open(path: &Path) -> Result<ExtFile, String> {
        use std::os::unix::ffi::OsStrExt;
        let bytes = path.as_os_str().as_bytes();
        let url = unsafe { CFURLCreateFromFileSystemRepresentation(std::ptr::null(), bytes.as_ptr(), bytes.len() as isize, 0) };
        if url.is_null() {
            return Err("bad path".into());
        }
        let mut file: ExtAudioFileRef = std::ptr::null_mut();
        let status = unsafe { ExtAudioFileOpenURL(url, &mut file) };
        unsafe { CFRelease(url) };
        if status != 0 || file.is_null() {
            return Err(format!("cannot open the file (OSStatus {status})"));
        }
        let mut f = ExtFile { file, rate: 0.0, channels: 0 };
        let mut fmt = AudioStreamBasicDescription::default();
        let mut size = std::mem::size_of::<AudioStreamBasicDescription>() as u32;
        let status = unsafe { ExtAudioFileGetProperty(f.file, PROP_FILE_FORMAT, &mut size, (&raw mut fmt).cast()) };
        if status != 0 || fmt.sample_rate <= 0.0 || fmt.channels_per_frame == 0 {
            return Err(format!("unreadable audio format (OSStatus {status})"));
        }
        f.rate = fmt.sample_rate;
        // One or two channels out: a mono file is doubled below, more channels are mixed to two.
        f.channels = fmt.channels_per_frame.min(2);
        let client = AudioStreamBasicDescription {
            sample_rate: f.rate,
            format_id: FORMAT_LPCM,
            format_flags: FLAG_FLOAT | FLAG_PACKED,
            bytes_per_packet: 4 * f.channels,
            frames_per_packet: 1,
            bytes_per_frame: 4 * f.channels,
            channels_per_frame: f.channels,
            bits_per_channel: 32,
            reserved: 0,
        };
        let status = unsafe {
            ExtAudioFileSetProperty(f.file, PROP_CLIENT_FORMAT, std::mem::size_of::<AudioStreamBasicDescription>() as u32, (&raw const client).cast())
        };
        if status != 0 {
            return Err(format!("cannot decode this format (OSStatus {status})"));
        }
        Ok(f)
    }

    fn length_frames(&self) -> u64 {
        let mut frames: i64 = 0;
        let mut size = 8u32;
        let status = unsafe { ExtAudioFileGetProperty(self.file, PROP_LENGTH_FRAMES, &mut size, (&raw mut frames).cast()) };
        if status == 0 && frames > 0 { frames as u64 } else { 0 }
    }

    fn seek(&self, frame: u64) -> Result<(), String> {
        let status = unsafe { ExtAudioFileSeek(self.file, frame as i64) };
        if status == 0 { Ok(()) } else { Err(format!("seeking failed (OSStatus {status})")) }
    }

    /// Fills `buf` (interleaved, `channels` a frame) as far as the file goes; the frames read, 0 at
    /// the end. (ExtAudioFileRead may return fewer frames than asked.)
    fn read(&self, buf: &mut [f32]) -> Result<usize, String> {
        let ch = self.channels as usize;
        let want = buf.len() / ch;
        let mut got = 0usize;
        while got < want {
            let mut frames = (want - got) as u32;
            let mut list = AudioBufferList {
                number_buffers: 1,
                buffers: [AudioBuffer { number_channels: self.channels, data_byte_size: frames * 4 * self.channels, data: buf[got * ch..].as_mut_ptr().cast() }],
            };
            let status = unsafe { ExtAudioFileRead(self.file, &mut frames, &mut list) };
            if status != 0 {
                return Err(format!("decoding failed (OSStatus {status})"));
            }
            if frames == 0 {
                break;
            }
            got += frames as usize;
        }
        Ok(got)
    }

    /// Reads one chunk as stereo `i16` into `out`; the frames read.
    fn read_chunk(&self, buf: &mut [f32], out: &mut Vec<i16>) -> Result<usize, String> {
        let got = self.read(buf)?;
        out.clear();
        if self.channels == 1 {
            for &v in &buf[..got] {
                let s = to_i16(v);
                out.push(s);
                out.push(s);
            }
        } else {
            out.extend(buf[..got * 2].iter().map(|&v| to_i16(v)));
        }
        Ok(got)
    }

    fn read_whole(&self, pcm: &Pcm, on_progress: &dyn Fn()) -> Result<(), String> {
        let Store::Whole { chunks, ready } = &pcm.store else { return Ok(()) };
        let mut buf = vec![0f32; CHUNK as usize * self.channels as usize];
        let mut stereo = Vec::with_capacity(CHUNK as usize * 2);
        for (chunk, slot) in chunks.iter().enumerate() {
            if pcm.cancelled() {
                return Ok(());
            }
            let t_chunk = std::time::Instant::now();
            let got = self.read_chunk(&mut buf, &mut stereo)?;
            if got == 0 {
                break;
            }
            let _ = slot.set(stereo.as_slice().into());
            ready.store(chunk as u64 * CHUNK + got as u64, Ordering::Release);
            if chunk == 0 {
                if std::env::var("CRATIFY_DEBUG").is_ok() {
                    eprintln!("first chunk: {:.1} ms", t_chunk.elapsed().as_secs_f64() * 1000.0);
                }
                on_progress(); // the song can play now
            }
            if got < CHUNK as usize {
                break;
            }
        }
        pcm.end.store(ready.load(Ordering::Acquire), Ordering::Release);
        Ok(())
    }

    /// A long song: keeps the `AHEAD` chunks past the playhead decoded, seeking where it jumps,
    /// until the song is let go.
    fn read_window(&self, pcm: &Pcm, ring: &Ring, on_progress: &dyn Fn()) -> Result<(), String> {
        let mut buf = vec![0f32; CHUNK as usize * self.channels as usize];
        let mut stereo = Vec::with_capacity(CHUNK as usize * 2);
        // The chunk the next read gives without seeking.
        let mut at: Option<u64> = Some(0);
        let mut first = true;
        loop {
            if pcm.cancelled() {
                return Ok(());
            }
            let head = pcm.head.load(Ordering::Relaxed) >> CHUNK_SHIFT;
            let chunks = pcm.end().map(|e| e.div_ceil(CHUNK));
            let next = (head..=head + AHEAD).take_while(|c| chunks.is_none_or(|n| *c < n)).find(|c| !ring.has_chunk(*c));
            let Some(chunk) = next else {
                std::thread::park_timeout(IDLE_LOOK);
                continue;
            };
            if at != Some(chunk) {
                self.seek(chunk * CHUNK)?;
            }
            let got = self.read_chunk(&mut buf, &mut stereo)?;
            if got > 0 {
                ring.write(chunk, &stereo);
            }
            at = Some(chunk + 1);
            if got < CHUNK as usize {
                pcm.end.store(chunk * CHUNK + got as u64, Ordering::Release);
            }
            if first {
                first = false;
                on_progress();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_keeps_what_was_written_until_its_slot_is_reused() {
        let r = Ring::new();
        let frames: Vec<i16> = (0..CHUNK as i32 * 2).map(|i| (i % 3000 - 1500) as i16).collect();
        r.write(5, &frames);
        let f = 5 * CHUNK + 7;
        assert!(r.available(f));
        assert_eq!(r.read(f), Some((frames[14], frames[15])));
        assert!(!r.available(4 * CHUNK), "another chunk");
        r.write(5 + RING, &frames[..100]);
        assert!(!r.available(f), "its slot now holds a later chunk");
        assert!(r.available((5 + RING) * CHUNK + 49) && !r.available((5 + RING) * CHUNK + 50), "a short chunk");
        assert_eq!(r.read((5 + RING) * CHUNK), Some((frames[0], frames[1])));
    }

    /// A long song: decoded where it plays, again where it jumps, and to its end; its waveform
    /// from a pass of its own. A real file of over 20 minutes, so not run by default:
    /// `CRATIFY_LONG_FILE=x.m4a cargo test --release long_song -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn long_song_follows_the_playhead() {
        let Ok(path) = std::env::var("CRATIFY_LONG_FILE") else { return };
        let wait = |pcm: &Pcm, frame: u64| {
            let t = std::time::Instant::now();
            while !pcm.available(frame) {
                assert!(t.elapsed() < Duration::from_secs(5), "frame {frame} never came");
                std::thread::sleep(Duration::from_millis(1));
            }
            t.elapsed()
        };
        let reference = |frame: u64| {
            let f = ExtFile::open(Path::new(&path)).unwrap();
            let mut buf = vec![0f32; CHUNK as usize * f.channels as usize];
            let mut out = Vec::new();
            f.seek(frame >> CHUNK_SHIFT << CHUNK_SHIFT).unwrap();
            f.read_chunk(&mut buf, &mut out).unwrap();
            let i = ((frame & CHUNK_MASK) * 2) as usize;
            (f32::from(out[i]) * FROM_I16, f32::from(out[i + 1]) * FROM_I16)
        };
        let pcm = start(Path::new(&path), 0.3, || {}, |_| {}).unwrap();
        assert!(pcm.is_window(), "over 20 minutes: kept around the playhead");
        let rate = u64::from(pcm.rate);
        let est = pcm.length_estimate;
        let from = (0.3 * est as f64) as u64;
        println!("first sound at 30%: {:?}", wait(&pcm, from));
        assert_eq!(pcm.frame(from + 1000), reference(from + 1000));
        // what lies ahead fills in
        let ahead = from + 50 * rate;
        println!("50 s ahead: {:?}", wait(&pcm, ahead));
        assert!(!pcm.available(from + 2 * RING * CHUNK), "not the whole song");
        // a jump
        let to = (0.8 * est as f64) as u64;
        pcm.jump(to);
        println!("after a jump to 80%: {:?}", wait(&pcm, to));
        assert_eq!(pcm.frame(to + 777), reference(to + 777));
        // the end
        pcm.jump(est - rate);
        wait(&pcm, est - rate);
        let t = std::time::Instant::now();
        while pcm.end().is_none() {
            assert!(t.elapsed() < Duration::from_secs(5), "never reached the end");
            std::thread::sleep(Duration::from_millis(1));
        }
        println!("length: estimate {est}, decoded {}", pcm.end().unwrap());
        assert!(pcm.end().unwrap().abs_diff(est) < rate);
        // its waveform
        let t = std::time::Instant::now();
        let w = super::super::wave::analyze_file(Path::new(&path), &pcm).ok().expect("a waveform");
        println!("waveform: {:.0} s, {} slices, in {:?}", w.duration, w.len, t.elapsed());
        assert!((w.duration - est as f64 / rate as f64).abs() < 1.0);
        pcm.cancel();
    }

    /// Seeking gives the same samples as reading through: positions (and the Serato timing shift
    /// measured on a straight read) hold for long songs. Real files, so not run by default:
    /// `CRATIFY_SEEK_FILES="a.mp3:b.m4a" cargo test --release seek -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn seeking_matches_reading_through() {
        let files = std::env::var("CRATIFY_SEEK_FILES").unwrap_or_default();
        for path in files.split(':').filter(|p| !p.is_empty()) {
            let all = {
                let f = ExtFile::open(Path::new(path)).unwrap();
                let mut buf = vec![0f32; CHUNK as usize * f.channels as usize];
                let mut out = Vec::new();
                let mut all: Vec<i16> = Vec::new();
                while f.read_chunk(&mut buf, &mut out).unwrap() > 0 {
                    all.extend_from_slice(&out);
                }
                all
            };
            let n = all.len() as u64 / 2;
            let f = ExtFile::open(Path::new(path)).unwrap();
            let mut buf = vec![0f32; CHUNK as usize * f.channels as usize];
            let mut out = Vec::new();
            let mut worst = 0i32;
            for chunk in [n / CHUNK / 2, 3, n / CHUNK / 3, 1, n / CHUNK - 2] {
                f.seek(chunk * CHUNK).unwrap();
                let got = f.read_chunk(&mut buf, &mut out).unwrap();
                let from = (chunk * CHUNK * 2) as usize;
                let d = out.iter().zip(&all[from..from + got * 2]).map(|(a, b)| (i32::from(*a) - i32::from(*b)).abs()).max().unwrap_or(0);
                println!("{path}: chunk {chunk}: {got} frames, largest difference {d}");
                worst = worst.max(d);
            }
            assert!(worst <= 2, "{path}: seeking is off by up to {worst}");
        }
    }
}
