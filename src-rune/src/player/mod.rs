//! The player at the bottom of the window (player.js, cuePads.js): a song decoded with macOS's own
//! decoder, played straight through Core Audio, and the waveform above it. Songs in Serato show
//! their hot cues and beatgrid (read from the file); pads set cues, which go into the plan.

pub mod coreaudio;
pub mod decode;
pub mod engine;
pub mod panel;
pub mod tools;
pub mod wave;

use crate::app::{Msg, State};
use crate::i18n::t;
use crate::model::analysis::cues_of;
use crate::model::grid::{self, Marker};
use crate::model::{CUE_DEFAULT_COLORS, Cue, Track};
use decode::Pcm;
use engine::Engine;
use std::path::Path;
use std::sync::Arc;
use wave::Wave;

const WAVE_CACHE: usize = 8;
pub const START_CHOICES: [f64; 5] = [0.0, 0.2, 0.3, 0.4, 0.5];
pub const GRID_UNITS: [i64; 2] = [8, 4];

pub enum PlayerMsg {
    /// The song can start: only wakes the UI to draw again.
    Playable,
    Decoded(u64),
    Wave(u64, Arc<Wave>),
    /// No waveform for this song: why (too long, unreadable).
    NoWave(u64, String),
}

/// Something to play: a library song, or any file (a folder's song not in Serato).
#[derive(Clone)]
pub struct Item {
    pub key: String,
    pub path: String,
    pub title: String,
    pub artist: String,
    pub track_id: Option<i64>,
}

impl Item {
    pub fn track(t: &Track) -> Item {
        Item { key: format!("t{}", t.id), path: t.path.clone(), title: t.name().to_string(), artist: t.artist.clone(), track_id: Some(t.id) }
    }

    pub fn file(path: &str, title: &str, artist: &str) -> Item {
        Item { key: format!("f{path}"), path: path.to_string(), title: title.to_string(), artist: artist.to_string(), track_id: None }
    }
}

pub struct Current {
    pub item: Item,
    pub ticket: u64,
    pub pcm: Option<Arc<Pcm>>,
    pub wave: Option<Arc<Wave>>,
    pub error: Option<String>,
    /// Why there is no waveform (shown where it would be).
    pub wave_error: Option<String>,
}

pub struct Player {
    pub engine: Engine,
    pub current: Option<Current>,
    ticket: u64,
    waves: Vec<(String, Arc<Wave>)>,
    pub panel: panel::Panel,
    /// Where new songs start, as a part of the song (Settings).
    pub start_at: f64,
    pub snap: bool,
    /// Beats per unit of the beatgrid's numbering (8, or 4 for bars), counted from the first beat.
    pub grid_unit: i64,
    pub playing: bool,
    pub show_wave: bool,
    loading_cues: Option<i64>,
    /// The beatgrid toolbar is open.
    pub grid_mode: bool,
    /// The bar marker GRID's tools move: (song, index, markers then).
    pub picked: Option<(i64, usize, usize)>,
    /// The tempo box: (text, where in Serato's time, the tempo there).
    pub tempo_edit: Option<(rune::TextEdit, f64, f64)>,
    /// How far a bar marker is being dragged (points).
    pub marker_drag: Option<f64>,
}

impl Player {
    pub fn new(prefs: &crate::prefs::Prefs) -> Player {
        let start = prefs.get_f64("player.startAt").filter(|f| START_CHOICES.contains(f)).unwrap_or(0.3);
        let mut panel = panel::Panel::new();
        panel.zoom = prefs.get_f64("wave.zoom").map_or(2, |z| (z as usize).min(panel::ZOOMS.len() - 1));
        Player {
            engine: Engine::new(),
            current: None,
            ticket: 0,
            waves: Vec::new(),
            panel,
            start_at: start,
            snap: prefs.get_bool("cues.snap").unwrap_or(true),
            grid_unit: prefs.get_f64("grid.unit").map_or(8, |u| if u == 4.0 { 4 } else { 8 }),
            playing: false,
            show_wave: prefs.get_bool("player.waveform").unwrap_or(true),
            loading_cues: None,
            grid_mode: false,
            picked: None,
            tempo_edit: None,
            marker_drag: None,
        }
    }

    pub fn track_id(&self) -> Option<i64> {
        self.current.as_ref().and_then(|c| c.item.track_id)
    }

    pub fn is_current(&self, key: &str) -> bool {
        self.current.as_ref().is_some_and(|c| c.item.key == key)
    }

    pub fn duration(&self) -> f64 {
        if let Some(d) = self.engine.duration() {
            return d;
        }
        let Some(c) = &self.current else { return 0.0 };
        c.pcm.as_ref().map(|p| p.seconds()).filter(|s| *s > 0.0).or(c.wave.as_ref().map(|w| w.duration)).unwrap_or(0.0)
    }
}

fn wake(w: &Option<rune::Waker>) {
    if let Some(w) = w {
        w();
    }
}

/// Plays `item`: a new song starts at the player's start point (or `at`, a part of the song); the
/// current one goes on (or to `at`).
pub fn play(s: &mut State, item: Item, at: Option<f64>) {
    let p = &mut s.player;
    if p.is_current(&item.key) {
        if let Some(f) = at {
            let d = p.duration();
            if d > 0.0 {
                p.engine.seek(f * d);
            }
        }
        if !p.engine.playing() {
            p.engine.play();
        }
        return;
    }
    if let Some(pcm) = p.current.as_ref().and_then(|c| c.pcm.as_ref()) {
        pcm.cancel();
    }
    p.ticket += 1;
    let ticket = p.ticket;
    let cached = p.waves.iter().find(|(k, _)| *k == item.key).map(|(_, w)| w.clone());
    let need_wave = cached.is_none();
    let (tx1, w1, tx2, w2) = (s.tx.clone(), s.waker.clone(), s.tx.clone(), s.waker.clone());
    let fraction = at.unwrap_or(p.start_at);
    let started = decode::start(
        Path::new(&item.path),
        fraction,
        move || {
            let _ = tx1.send(Msg::Player(PlayerMsg::Playable));
            wake(&w1);
        },
        move |pcm| {
            let _ = tx2.send(Msg::Player(PlayerMsg::Decoded(ticket)));
            wake(&w2);
            // A long song's waveform comes from a pass of its own (long_wave).
            if need_wave
                && !pcm.is_window()
                && pcm.error().is_none()
                && let Some(w) = wave::analyze(pcm)
            {
                let _ = tx2.send(Msg::Player(PlayerMsg::Wave(ticket, Arc::new(w))));
                wake(&w2);
            }
        },
    );
    let mut cur = Current { item, ticket, pcm: None, wave: cached, error: None, wave_error: None };
    match started {
        Ok(pcm) => {
            if need_wave && pcm.is_window() {
                long_wave(s.tx.clone(), s.waker.clone(), ticket, cur.item.path.clone(), pcm.clone());
            }
            let p = &mut s.player;
            let from = fraction * pcm.seconds();
            p.engine.load(pcm.clone(), from, true);
            cur.pcm = Some(pcm);
        }
        Err(_) => {
            s.player.engine.unload();
            cur.error = Some(t("player.cannotPlay"));
        }
    }
    let p = &mut s.player;
    p.current = Some(cur);
    p.panel.song_changed();
    if let Some(id) = s.player.track_id()
        && let Some(st) = &mut s.store
    {
        // Read the file each time a song starts, so cues set in Serato meanwhile show.
        st.load_cues(id);
        s.player.loading_cues = Some(id);
    }
}

/// Works out a long song's waveform from a pass over the file (the song is kept only around the
/// playhead), on a thread of its own.
fn long_wave(tx: std::sync::mpsc::Sender<Msg>, waker: Option<rune::Waker>, ticket: u64, path: String, pcm: Arc<Pcm>) {
    let _ = std::thread::Builder::new().name("wave".into()).spawn(move || {
        let msg = match wave::analyze_file(Path::new(&path), &pcm) {
            Ok(w) => PlayerMsg::Wave(ticket, Arc::new(w)),
            Err(wave::NoWave::Cancelled) => return,
            Err(wave::NoWave::TooLong) => PlayerMsg::NoWave(ticket, t("wave.tooLong")),
            Err(wave::NoWave::Failed) => PlayerMsg::NoWave(ticket, t("wave.failed")),
        };
        let _ = tx.send(Msg::Player(msg));
        wake(&waker);
    });
}

pub fn on_msg(s: &mut State, m: PlayerMsg) {
    let p = &mut s.player;
    let current = |p: &Player, ticket: u64| p.current.as_ref().is_some_and(|c| c.ticket == ticket);
    match m {
        PlayerMsg::Playable => {}
        PlayerMsg::Decoded(ticket) => {
            if current(p, ticket)
                && let Some(c) = &mut p.current
                && c.pcm.as_ref().and_then(|x| x.error()).is_some()
            {
                c.error = Some(t("player.cannotPlay"));
            }
        }
        PlayerMsg::Wave(ticket, w) => {
            if !current(p, ticket) {
                return;
            }
            let c = p.current.as_mut().unwrap();
            c.wave = Some(w.clone());
            let key = c.item.key.clone();
            p.waves.retain(|(k, _)| *k != key);
            p.waves.push((key, w));
            if p.waves.len() > WAVE_CACHE {
                p.waves.remove(0);
            }
            p.panel.wave_changed();
        }
        PlayerMsg::NoWave(ticket, why) => {
            if current(p, ticket)
                && let Some(c) = &mut p.current
            {
                c.wave_error = Some(why);
            }
        }
    }
}

pub fn toggle(s: &mut State) {
    let p = &mut s.player;
    if p.current.is_none() {
        return;
    }
    if p.panel.release_hold() {
        return; // it only looked like playing: stopping it means not playing on
    }
    if p.engine.playing() { p.engine.pause() } else { p.engine.play() }
}

/// Moves the current song by `delta` seconds (← / →).
pub fn seek_by(s: &mut State, delta: f64) {
    let p = &mut s.player;
    if p.current.is_none() {
        return;
    }
    let d = p.duration();
    let to = (p.engine.position() + delta).max(0.0);
    p.engine.seek(if d > 0.0 { to.min(d) } else { to });
}

/// Plays the current song from `sec` seconds (a hot cue).
pub fn play_from(s: &mut State, sec: f64) {
    let p = &mut s.player;
    if p.current.is_none() {
        return;
    }
    p.panel.release_hold();
    p.engine.seek(sec.max(0.0));
    if !p.engine.playing() {
        p.engine.play();
    }
}

// ---------- hot cues ----------

/// A cue drawn on the waveform, in the player's time.
pub struct Mark {
    pub slot: usize,
    pub sec: f64,
    pub color: u32,
    pub name: String,
    /// Not written into the file yet.
    pub pending: bool,
}

/// The hot cues and beatgrid of the Serato song in the player, in the player's time.
pub struct Overlay {
    pub id: i64,
    pub marks: Vec<Mark>,
    pub grid: Vec<Marker>,
    pub grid_pending: bool,
    pub shift: f64,
    pub can_edit: bool,
    pub why: Option<String>,
}

pub fn overlay(s: &State) -> Option<Overlay> {
    let id = s.player.track_id()?;
    let st = s.store.as_ref()?;
    let file = st.file_data(id);
    let shift = file.map_or(0.0, |f| f.shift_ms / 1000.0);
    let (can_edit, why) = match file {
        None => (false, Some(t("cues.reading"))),
        Some(f) if f.error.is_some() => (false, f.error.clone()),
        Some(_) => {
            let ok = st.can_tag(st.base.tracks.get(&id));
            (ok, (!ok).then(|| t("cues.notEditable")))
        }
    };
    let file_cues = file.filter(|f| f.error.is_none()).map_or(&[][..], |f| f.cues.as_slice());
    let cues = cues_of(&st.eff, id, file_cues);
    let marks = cues
        .iter()
        .map(|(slot, c)| {
            let in_file = file_cues.iter().find(|f| f.slot == *slot).map(|f| &f.cue);
            Mark { slot: *slot, sec: c.ms as f64 / 1000.0 - shift, color: c.color, name: c.name.clone(), pending: can_edit && in_file != Some(c) }
        })
        .collect();
    let grid_now = file.filter(|f| f.error.is_none()).and_then(|_| st.grid_of(id));
    let file_grid = file.and_then(|f| f.grid.clone());
    let grid_pending = grid_now.is_some() && !grid::same_grid(grid_now.as_deref(), file_grid.as_deref());
    let grid = grid_now.map(|g| grid::shift_grid(&g, -shift)).unwrap_or_default();
    Some(Overlay { id, marks, grid, grid_pending, shift, can_edit, why })
}

/// Where a cue set at `sec` (player's time) goes, in ms (Serato's time): on the nearest beat while
/// snapping.
fn cue_ms_at(s: &State, id: i64, sec: f64) -> i64 {
    let Some(st) = &s.store else { return 0 };
    let shift = st.file_data(id).map_or(0.0, |f| f.shift_ms);
    let g = st.grid_of(id);
    grid::cue_ms_at(sec, shift, g.as_deref(), s.player.snap)
}

/// A pad was pressed (slot 0–7): play from its cue, or set one where the song is; `remove`: take the
/// cue away. False when no Serato song is in the player.
pub fn press_cue(s: &mut State, slot: usize, remove: bool) -> bool {
    let Some(ov) = overlay(s) else { return false };
    let cue = ov.marks.iter().find(|m| m.slot == slot).map(|m| (m.sec, Cue { ms: 0, color: m.color, name: m.name.clone() }));
    if remove {
        if cue.is_some() && ov.can_edit {
            if let Some(st) = &mut s.store {
                st.set_cue(ov.id, slot, None);
            }
        } else if let (Some(_), Some(why)) = (&cue, ov.why) {
            crate::app::toast(s, why, true);
        }
        return true;
    }
    if let Some((sec, _)) = cue {
        play_from(s, sec);
    } else if ov.can_edit {
        let ms = cue_ms_at(s, ov.id, s.player.engine.position());
        let value = Cue { ms, color: CUE_DEFAULT_COLORS[slot], name: String::new() };
        if let Some(st) = &mut s.store {
            st.set_cue(ov.id, slot, Some(&value));
        }
    } else if let Some(why) = ov.why {
        crate::app::toast(s, why, true);
    }
    true
}
