//! Playback through Core Audio (`coreaudio::Output`, the default output AudioUnit): the output
//! asks for samples a buffer at a time, and we render them from the decoded song. Where the song
//! is comes from which frame the output says is heard now, so the waveform follows the sound.
//!
//! The UI sends commands (load, seek, play, pause); the render callback applies them at the start
//! of its next buffer and crossfades 4 ms from the old spot to the new one, so jumps don't click.

use super::decode::Pcm;
use super::coreaudio::{Output, Source};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const FADE_SECONDS: f64 = 0.004;
/// The output is stopped after this long paused (it draws a little power while open).
const IDLE: Duration = Duration::from_secs(60);

#[derive(Clone)]
struct Seg {
    pcm: Arc<Pcm>,
    /// At stream frame `stream` the song is at frame `frame`; playing, it moves on one for one.
    stream: u64,
    frame: u64,
    playing: bool,
}

impl Seg {
    fn frame_at(&self, stream: u64) -> u64 {
        if self.playing { self.frame + stream.saturating_sub(self.stream) } else { self.frame }
    }
}

enum Cmd {
    Load { pcm: Arc<Pcm>, frame: u64, play: bool },
    Seek(u64),
    Play,
    Pause(u64),
}

#[derive(Default)]
struct Inner {
    cur: Option<Seg>,
    /// What played before the last jump, fading out over the first ms of `cur`.
    prev: Option<Seg>,
    pending: Vec<Cmd>,
    /// Segments the render thread is done with, freed on the UI thread (a song's samples are
    /// large, and freeing them takes time the audio thread doesn't have).
    trash: Vec<Seg>,
}

struct Shared {
    rate: u32,
    fade: u64,
    inner: Mutex<Inner>,
}

impl Source for Shared {
    fn render(&self, buf: &mut [f32], f0: u64) {
        self.render_frames(buf, f0);
    }
}

impl Shared {
    fn render_frames(&self, buf: &mut [f32], f0: u64) -> usize {
        let frames = buf.len() / 2;
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let g = &mut *g;
        for cmd in g.pending.drain(..) {
            let old = g.cur.take();
            let (next, keep_old) = match cmd {
                Cmd::Load { pcm, frame, play } => (Seg { pcm, stream: f0, frame, playing: play }, true),
                Cmd::Seek(frame) => match &old {
                    Some(o) => (Seg { pcm: o.pcm.clone(), stream: f0, frame, playing: o.playing }, true),
                    None => continue,
                },
                Cmd::Play => match &old {
                    Some(o) if !o.playing => (Seg { pcm: o.pcm.clone(), stream: f0, frame: o.frame, playing: true }, false),
                    Some(o) => (o.clone(), false),
                    None => continue,
                },
                Cmd::Pause(frame) => match &old {
                    Some(o) => (Seg { pcm: o.pcm.clone(), stream: f0, frame, playing: false }, o.playing),
                    None => continue,
                },
            };
            if let Some(o) = old {
                if keep_old && o.playing && o.stream <= f0 {
                    if let Some(p) = g.prev.replace(Seg { stream: f0, frame: o.frame_at(f0), ..o }) {
                        g.trash.push(p);
                    }
                } else {
                    g.trash.push(o);
                }
            }
            g.cur = Some(next);
        }

        if let Some(c) = &mut g.cur
            && c.playing
        {
            let at = c.frame_at(f0);
            match c.pcm.end() {
                // the end: stop there
                Some(end) if at >= end => {
                    c.frame = end;
                    c.stream = f0;
                    c.playing = false;
                }
                // Not decoded that far yet (a song just picked, or a jump past what is in): wait there.
                _ if !c.pcm.available(at) => {
                    c.frame = at;
                    c.stream = f0 + frames as u64;
                }
                _ => {}
            }
        }
        // A long song's decoder keeps what lies ahead of this decoded.
        if let Some(c) = &g.cur {
            c.pcm.set_head(c.frame_at(f0));
        }

        let fade = self.fade;
        for (i, out) in buf.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let f = f0 + i as u64;
            let (mut l, mut r) = (0.0f32, 0.0f32);
            if let Some(c) = &g.cur
                && c.playing
                && f >= c.stream
            {
                let since = f - c.stream;
                let (a, b) = c.pcm.frame(c.frame + since);
                let k = if since < fade { (since + 1) as f32 / fade as f32 } else { 1.0 };
                l += a * k;
                r += b * k;
            }
            if let Some(p) = &g.prev
                && f >= p.stream
            {
                let since = f - p.stream;
                if since < fade {
                    let (a, b) = p.pcm.frame(p.frame + since);
                    let k = 1.0 - (since + 1) as f32 / fade as f32;
                    l += a * k;
                    r += b * k;
                }
            }
            out[0] = l;
            out[1] = r;
        }
        if g.prev.as_ref().is_some_and(|p| f0 + frames as u64 >= p.stream + fade) {
            let p = g.prev.take().unwrap();
            g.trash.push(p);
        }
        frames
    }
}

pub struct Engine {
    shared: Option<Arc<Shared>>,
    out: Option<Output>,
    volume: f32,
    paused_since: Option<Instant>,
    suspended: bool,
    pub error: Option<String>,
}

impl Engine {
    pub fn new() -> Engine {
        Engine { shared: None, out: None, volume: 1.0, paused_since: None, suspended: false, error: None }
    }

    fn rate(&self) -> f64 {
        self.shared.as_ref().map_or(44_100.0, |s| f64::from(s.rate))
    }

    fn open(&mut self, rate: u32) {
        let shared = Arc::new(Shared {
            rate,
            fade: ((f64::from(rate) * FADE_SECONDS) as u64).max(1),
            inner: Mutex::new(Inner { trash: Vec::with_capacity(64), ..Inner::default() }),
        });
        // The old output (another sample rate) stops with its own state, not this one.
        self.out = None;
        match Output::open(rate, shared.clone()) {
            Ok(out) => {
                out.set_gain(self.gain());
                if std::env::var("CRATIFY_DEBUG").is_ok() {
                    eprintln!("output open: {rate} Hz, gain {}, latency {:.1} ms", self.gain(), out.latency_ms());
                }
                self.out = Some(out);
                self.shared = Some(shared);
                self.suspended = false;
                self.error = None;
            }
            Err(e) => {
                self.shared = None;
                self.error = Some(e.to_string());
            }
        }
    }

    fn send(&mut self, cmd: Cmd) {
        if self.suspended
            && let Some(out) = &mut self.out
        {
            out.start();
            self.suspended = false;
        }
        if let Some(s) = &self.shared {
            s.inner.lock().unwrap_or_else(|e| e.into_inner()).pending.push(cmd);
        }
    }

    /// Opens the output ahead of the first song (opening Core Audio takes about 80 ms), at the
    /// rate most songs have.
    pub fn warm_up(&mut self) {
        if self.shared.is_none() {
            self.open(44_100);
        }
    }

    /// Plays (or shows, paused) `pcm` from `at` seconds.
    pub fn load(&mut self, pcm: Arc<Pcm>, at: f64, play: bool) {
        if self.shared.as_ref().map(|s| s.rate) != Some(pcm.rate) {
            self.open(pcm.rate);
        }
        let frame = (at.max(0.0) * f64::from(pcm.rate)) as u64;
        pcm.jump(frame);
        self.send(Cmd::Load { pcm, frame, play });
    }

    pub fn seek(&mut self, sec: f64) {
        let frame = (sec.max(0.0) * self.rate()) as u64;
        if let Some(pcm) = self.song() {
            pcm.jump(frame);
        }
        self.send(Cmd::Seek(frame));
    }

    pub fn play(&mut self) {
        // From the start again when it ended.
        if let Some(d) = self.duration()
            && self.position() >= d - 0.01
        {
            self.seek(0.0);
        }
        self.send(Cmd::Play);
    }

    pub fn pause(&mut self) {
        let frame = (self.position() * self.rate()) as u64;
        self.send(Cmd::Pause(frame));
    }

    pub fn set_volume(&mut self, v: f32) {
        self.volume = v.clamp(0.0, 1.0);
        if let Some(out) = &self.out {
            out.set_gain(self.gain());
        }
    }

    pub fn volume(&self) -> f32 {
        self.volume
    }

    /// Silent in headless runs (snapshots and scripted tests) and with CRATIFY_MUTE=1.
    fn gain(&self) -> f32 {
        let muted = rune::media::audio::is_headless_audio() || std::env::var("CRATIFY_MUTE").is_ok_and(|v| v == "1");
        if muted { 0.0 } else { self.volume }
    }

    /// Whether the song plays (or will, once a command sent is applied).
    pub fn playing(&self) -> bool {
        let Some(s) = &self.shared else { return false };
        let g = s.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut playing = g.cur.as_ref().is_some_and(|c| c.playing);
        for cmd in &g.pending {
            match cmd {
                Cmd::Load { play, .. } => playing = *play,
                Cmd::Play => playing = true,
                Cmd::Pause(_) => playing = false,
                Cmd::Seek(_) => {}
            }
        }
        playing
    }

    /// Whether the song is moving on now: playing, and the sound from the last command is heard
    /// (not waiting for the first samples of a song or a jump).
    pub fn advancing(&self) -> bool {
        let (Some(s), Some(out)) = (&self.shared, &self.out) else { return false };
        let heard = out.heard_frame().unwrap_or(0);
        let g = s.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.pending.is_empty() && g.cur.as_ref().is_some_and(|c| c.playing && heard > c.stream)
    }

    /// Where the song is, in seconds: what is heard now.
    pub fn position(&self) -> f64 {
        let (Some(s), Some(out)) = (&self.shared, &self.out) else { return 0.0 };
        let heard = out.heard_frame().unwrap_or(0);
        let rate = f64::from(s.rate);
        let g = s.inner.lock().unwrap_or_else(|e| e.into_inner());
        // A command not applied yet: where it puts the song.
        for cmd in g.pending.iter().rev() {
            match cmd {
                Cmd::Load { frame, .. } | Cmd::Seek(frame) | Cmd::Pause(frame) => return *frame as f64 / rate,
                Cmd::Play => {}
            }
        }
        let Some(c) = &g.cur else { return 0.0 };
        let frame = if heard < c.stream { c.frame } else { c.frame_at(heard) };
        let frame = c.pcm.end().map_or(frame, |e| frame.min(e));
        frame as f64 / rate
    }

    /// The song in the player (or about to be).
    fn song(&self) -> Option<Arc<Pcm>> {
        let s = self.shared.as_ref()?;
        let g = s.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.pending
            .iter()
            .rev()
            .find_map(|c| if let Cmd::Load { pcm, .. } = c { Some(pcm.clone()) } else { None })
            .or_else(|| g.cur.as_ref().map(|c| c.pcm.clone()))
    }

    /// The song's length once known (decoded to its end).
    pub fn duration(&self) -> Option<f64> {
        let pcm = self.song()?;
        pcm.end().map(|e| e as f64 / f64::from(pcm.rate))
    }

    /// Housekeeping, from the UI thread now and then: frees what the render thread let go of, and
    /// stops the output after a while paused.
    pub fn tick(&mut self) {
        let trash = match &self.shared {
            Some(s) => std::mem::take(&mut s.inner.lock().unwrap_or_else(|e| e.into_inner()).trash),
            None => Vec::new(),
        };
        drop(trash);
        if let Some(s) = &self.shared {
            s.inner.lock().unwrap_or_else(|e| e.into_inner()).trash.reserve(64);
        }
        if self.playing() {
            self.paused_since = None;
        } else {
            let since = *self.paused_since.get_or_insert_with(Instant::now);
            if !self.suspended
                && since.elapsed() >= IDLE
                && let Some(out) = &mut self.out
            {
                out.stop();
                self.suspended = true;
            }
        }
    }

    /// Lets the current song go (its samples are freed).
    pub fn unload(&mut self) {
        self.out = None;
        self.shared = None;
        self.suspended = false;
    }
}

impl Engine {
    /// The output's latency (audio rendered but not heard yet), for the timing test.
    pub fn latency_ms(&self) -> f64 {
        self.out.as_ref().map_or(0.0, Output::latency_ms)
    }
}
