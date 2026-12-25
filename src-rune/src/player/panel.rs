//! The waveform above the player bar (waveform.js): the whole song (overview) and the zoomed view
//! with the playhead in the middle, and the player bar itself.
//!
//! The zoomed view is drawn in tiles of 512 device pixels, painted once per zoom level and anchored
//! to the song's time grid; playing only slides them (a `Live` offset the GPU applies, snapped to
//! whole device pixels so they stay sharp). The position follows the frame clock, pulled gently
//! toward the audio clock, so uneven frame times don't show as uneven steps.

use super::wave::{self, Wave};
use super::{Mark, overlay, play_from, press_cue, toggle};
use crate::app::State;
use crate::i18n::{t, tr};
use crate::model::grid::{Marker, beat_at, beat_label, grid_beats};
use crate::theme::{self, Theme};
use rune::{Color, Cursor, Drag, El, ImageFilter, Live, LiveText, MagnifyEvent, Phase, Pixels, TextStyle, Tx, WheelEvent, col, el, row, text};
use std::collections::HashMap;
use std::sync::Arc;

pub const ZOOMS: [f64; 6] = [2.0, 4.0, 8.0, 16.0, 32.0, 64.0]; // seconds across the zoomed view
const TILE: i64 = 512; // device px
pub const MAIN_H: f32 = 108.0;
const OV_H: f32 = 30.0;
const WHEEL_RESUME: f64 = 0.25;
const WAVE_BG: u32 = 0x0b0d11;

struct WaveDrag {
    /// Where the song was when pressed.
    from: f64,
    moved: bool,
    /// It was playing: plays on when let go.
    resume: bool,
    /// Pressed on this cue's flag.
    cue: Option<usize>,
}

struct Scrub {
    t: f64,
    moved: bool,
    resume: bool,
}

struct WheelHold {
    until: f64,
    resume: bool,
}

pub struct Panel {
    pub zoom: usize,
    main_w: f32,
    ov_w: f32,
    scale: f32,
    tiles: HashMap<i64, Pixels>,
    /// (zoom, width, scale, wave, wave generation, the beatgrid painted in): tiles stay while it
    /// holds (hot cues are elements of their own, so setting one paints nothing again).
    tiles_key: (usize, f32, f32, usize, usize, u64),
    range: (i64, i64),
    strip: Live<[f32; 2]>,
    played: Live<f32>,
    ov_head: Live<[f32; 2]>,
    ov_win: Live<[f32; 2]>,
    bar_fill: Live<f32>,
    clock: LiveText,
    /// Where the song is in the beatgrid's numbering ("12.5": unit 12, beat 5).
    beat_pos: LiveText,
    overview: Option<Pixels>,
    overview_key: (usize, f32, f32),
    drag: Option<WaveDrag>,
    scrub: Option<Scrub>,
    wheel: Option<WheelHold>,
    zoom_acc: f32,
    pinch_acc: f32,
    t: f64,
    shown: Option<(f64, f64)>,
    wave_gen: usize,
}

impl Panel {
    pub fn new() -> Panel {
        Panel {
            zoom: 2,
            main_w: 0.0,
            ov_w: 0.0,
            scale: 2.0,
            tiles: HashMap::new(),
            tiles_key: (usize::MAX, 0.0, 0.0, 0, 0, 0),
            range: (0, -1),
            strip: Live::new([0.0, 0.0]),
            played: Live::new(0.0),
            ov_head: Live::new([0.0, 0.0]),
            ov_win: Live::new([0.0, 0.0]),
            bar_fill: Live::new(0.0),
            clock: LiveText::new(""),
            beat_pos: LiveText::new(""),
            overview: None,
            overview_key: (0, 0.0, 0.0),
            drag: None,
            scrub: None,
            wheel: None,
            zoom_acc: 0.0,
            pinch_acc: 0.0,
            t: 0.0,
            shown: None,
            wave_gen: 0,
        }
    }

    pub fn song_changed(&mut self) {
        self.drag = None;
        self.scrub = None;
        self.wheel = None;
        self.shown = None;
        self.wave_changed();
    }

    pub fn wave_changed(&mut self) {
        self.wave_gen += 1;
    }

    /// A gesture held a playing song (it shows as playing): Space or ▶ now means "stop", so the hold
    /// ends without playing on. True when there was one.
    pub fn release_hold(&mut self) -> bool {
        let mut held = false;
        if let Some(d) = &mut self.drag
            && d.resume
        {
            d.resume = false;
            held = true;
        }
        if let Some(sc) = &mut self.scrub
            && sc.resume
        {
            sc.resume = false;
            held = true;
        }
        if let Some(w) = &mut self.wheel
            && w.resume
        {
            w.resume = false;
            held = true;
        }
        held
    }

    /// Held by a gesture: to the user it is still playing.
    pub fn holding(&self) -> bool {
        self.drag.as_ref().is_some_and(|d| d.resume) || self.scrub.as_ref().is_some_and(|s| s.resume) || self.wheel.as_ref().is_some_and(|w| w.resume)
    }
}

fn wave_of(s: &State) -> Option<&Arc<Wave>> {
    s.player.current.as_ref().and_then(|c| c.wave.as_ref())
}

fn duration(s: &State) -> f64 {
    s.player.duration()
}

fn now(s: &State) -> f64 {
    match &s.player.panel.scrub {
        Some(sc) => sc.t,
        None => s.player.engine.position(),
    }
}

/// Seconds per point in the zoomed view.
fn spp(s: &State) -> f64 {
    ZOOMS[s.player.panel.zoom] / f64::from(s.player.panel.main_w.max(1.0))
}

/// Seconds per point in the zoomed view.
pub fn seconds_per_point(s: &State) -> f64 {
    spp(s)
}

/// A unit's number with a real minus sign before it when negative.
fn signed(n: i64) -> String {
    if n < 0 { format!("−{}", -n) } else { n.to_string() }
}

fn clock_text(t: f64) -> String {
    let s = t.max(0.0).floor() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// Every frame: slides the views to where the song is, paints tiles that came into view, and plays
/// on a song held by sideways scrolling. True when the view must be built again.
pub fn poll(s: &mut State, clock: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    let scale = tx.scale();
    if scale != s.player.panel.scale {
        s.player.panel.scale = scale;
        changed = true;
    }
    if let Some(w) = &s.player.panel.wheel
        && clock >= w.until
    {
        if w.resume {
            s.player.engine.play();
        }
        s.player.panel.wheel = None;
    }
    s.player.engine.tick();
    changed |= sync(s, clock);
    let p = &s.player;
    if p.engine.playing() || p.panel.drag.is_some() || p.panel.scrub.is_some() || p.panel.wheel.is_some() {
        tx.wake_at(clock); // the next frame
    }
    let playing = p.engine.playing() || p.panel.holding();
    if playing != s.player.playing {
        s.player.playing = playing;
        changed = true;
    }
    changed
}

fn sync(s: &mut State, clock: f64) -> bool {
    let audio = now(s);
    let p = &s.player;
    let steady = p.engine.advancing() && p.panel.drag.is_none() && p.panel.scrub.is_none() && p.panel.wheel.is_none();
    let t = match (steady, p.panel.shown) {
        (true, Some((c0, p0))) if clock > c0 => {
            let predicted = p0 + (clock - c0);
            let err = audio - predicted;
            if err.abs() > 0.03 { audio } else { predicted + err * 0.15 }
        }
        (true, Some((_, p0))) => p0,
        _ => audio,
    };
    let d = duration(s);
    let has_song = s.player.current.is_some();
    let ov = overlay(s);
    let wave = s.player.current.as_ref().and_then(|c| c.wave.clone());
    let unit = s.player.grid_unit;
    let p = &mut s.player.panel;
    p.shown = Some((clock, t));
    p.t = t;
    let scale = f64::from(p.scale);
    let w = f64::from(p.main_w.max(1.0));
    let spp_pt = ZOOMS[p.zoom] / w;
    let off = w / 2.0 - t / spp_pt;
    p.strip.set([((off * scale).round() / scale) as f32, 0.0]);
    if d > 0.0 {
        let ovw = f64::from(p.ov_w);
        p.played.set((t / d).clamp(0.0, 1.0) as f32);
        p.bar_fill.set((t / d).clamp(0.0, 1.0) as f32);
        p.ov_head.set([((t / d) * ovw - 0.75) as f32, 0.0]);
        p.ov_win.set([((t - ZOOMS[p.zoom] / 2.0) / d * ovw) as f32, 0.0]);
    }
    p.clock.set(if has_song { format!("{} / {}", clock_text(t), clock_text(d)) } else { String::new() });

    let mut changed = false;
    let grid: &[Marker] = ov.as_ref().map_or(&[], |o| o.grid.as_slice());
    p.beat_pos.set(match beat_at(grid, t) {
        Some(n) if has_song => {
            let (u, b) = beat_label(n, unit);
            format!("{}.{b}", signed(u))
        }
        _ => String::new(),
    });
    let wave_id = wave.as_ref().map_or(0, |w| Arc::as_ptr(w) as usize);
    let key = (p.zoom, p.main_w, p.scale, wave_id, p.wave_gen, grid_hash(grid, unit));
    if key != p.tiles_key {
        p.tiles.clear();
        p.tiles_key = key;
        changed = true;
    }
    let spp_dev = spp_pt / scale;
    let center = t / spp_dev;
    let half = w * scale / 2.0;
    let k0 = ((center - half) / TILE as f64).floor() as i64 - 1;
    let k1 = ((center + half) / TILE as f64).floor() as i64 + 1;
    if (k0, k1) != p.range {
        p.range = (k0, k1);
        changed = true;
    }
    if let Some(wv) = &wave {
        let h = (f64::from(MAIN_H) * scale).round() as usize;
        for k in k0..=k1 {
            if let std::collections::hash_map::Entry::Vacant(e) = p.tiles.entry(k) {
                e.insert(paint_tile(wv, grid, unit, k, h, spp_dev, scale as f32));
                changed = true;
            }
        }
        p.tiles.retain(|&k, _| k >= k0 - 4 && k <= k1 + 4);
        let okey = (wave_id, p.ov_w, p.scale);
        if p.ov_w > 0.0 && okey != p.overview_key {
            p.overview = Some(paint_overview(wv, p.ov_w, p.scale));
            p.overview_key = okey;
            changed = true;
        }
    } else if p.overview.is_some() {
        p.overview = None;
        p.overview_key = (0, 0.0, 0.0);
        changed = true;
    }
    changed
}

fn grid_hash(grid: &[Marker], unit: i64) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    unit.hash(&mut h);
    for m in grid {
        (m.pos.to_bits(), m.beats, m.bpm.map(f64::to_bits)).hash(&mut h);
    }
    h.finish()
}

fn paint_tile(wv: &Wave, grid: &[Marker], unit: i64, k: i64, h: usize, spp_dev: f64, dpr: f32) -> Pixels {
    let w = TILE as usize;
    let cols: Vec<Option<wave::Column>> = (0..w)
        .map(|i| {
            let from = (k * TILE + i as i64) as f64 * spp_dev;
            if from < 0.0 || from >= wv.duration { None } else { wv.column(from, from + spp_dev) }
        })
        .collect();
    let mut rgba = vec![0u8; w * h * 4];
    wave::paint_columns(&mut rgba, w, h, &cols);
    // Serato's beatgrid: a tick each beat, a line each unit of the numbering (8 beats, or a bar), a
    // fainter one each bar inside a unit, a stronger one every 32 beats, the strongest at the first beat.
    let t0 = (k * TILE) as f64 * spp_dev;
    let t1 = t0 + TILE as f64 * spp_dev;
    let beats = grid_beats(grid, t0 - 8.0 * spp_dev, t1 + 8.0 * spp_dev, 4000);
    if !beats.is_empty() {
        let interval = if beats.len() > 1 { beats[1].0 - beats[0].0 } else { 0.5 };
        let beat_px = interval / spp_dev / f64::from(dpr);
        let d = f64::from(dpr);
        for &(bt, n) in &beats {
            let x = (bt / spp_dev).round() as i64 - k * TILE;
            let first = n == 0;
            let unit_start = n.rem_euclid(unit) == 0;
            let bar = n.rem_euclid(4) == 0;
            let phrase = n.rem_euclid(32) == 0;
            if unit_start || bar || beat_px >= 8.0 {
                let a = if first { 0.9 } else if phrase { 0.55 } else if unit_start { 0.33 } else if bar { 0.2 } else { 0.13 };
                let lw = ((d * if first { 2.0 } else if phrase { 1.5 } else { 1.0 }).round() as i64).max(1);
                wave::blend_white(&mut rgba, w, h, x - if first { lw / 2 } else { 0 }, 0, lw, h as i64, a);
            }
            let tick = ((if unit_start { 9.0 } else if bar { 7.0 } else { 5.0 }) * d) as i64;
            let a = if unit_start || bar { 0.9 } else { 0.55 };
            let lw = (d.round() as i64).max(1);
            wave::blend_white(&mut rgba, w, h, x, 0, lw, tick, a);
            wave::blend_white(&mut rgba, w, h, x, h as i64 - tick, lw, tick, a);
        }
    }
    Pixels::from_rgba(w as u32, h as u32, rgba)
}

fn paint_overview(wv: &Wave, ov_w: f32, scale: f32) -> Pixels {
    let w = (ov_w * scale).round().max(1.0) as usize;
    let h = (OV_H * scale).round() as usize;
    let d = wv.duration;
    let cols: Vec<Option<wave::Column>> = (0..w).map(|x| wv.column(x as f64 / w as f64 * d, (x + 1) as f64 / w as f64 * d)).collect();
    let mut rgba = vec![0u8; w * h * 4];
    wave::paint_columns(&mut rgba, w, h, &cols);
    Pixels::from_rgba(w as u32, h as u32, rgba)
}

// ---------- actions ----------

pub fn zoom_by(s: &mut State, dir: i64) {
    let z = (s.player.panel.zoom as i64 + dir).clamp(0, ZOOMS.len() as i64 - 1) as usize;
    s.player.panel.zoom = z;
    s.prefs.set("wave.zoom", serde_json::json!(z));
}

fn cue_label(m: &Mark) -> String {
    if m.name.is_empty() {
        (m.slot + 1).to_string()
    } else {
        let name: String = if m.name.chars().count() > 18 { m.name.chars().take(17).chain(['…']).collect() } else { m.name.clone() };
        format!("{} {name}", m.slot + 1)
    }
}

fn flag_w(m: &Mark) -> f32 {
    cue_label(m).chars().map(|ch| if ch.is_ascii() { 6.2 } else { 10.5 }).sum::<f32>() + 8.0
}

/// The hot cue whose flag is at (x, y) in the zoomed view.
fn flag_at(s: &State, x: f32, y: f32) -> Option<usize> {
    if y > 14.0 {
        return None;
    }
    let spp = spp(s);
    let w = s.player.panel.main_w;
    let ov = overlay(s)?;
    ov.marks.iter().rev().find_map(|m| {
        let fx = w / 2.0 + ((m.sec - s.player.panel.t) / spp) as f32;
        (x >= fx - 1.0 && x <= fx - 1.0 + flag_w(m)).then_some(m.slot)
    })
}

fn wave_drag(s: &mut State, d: &mut Drag, tx: &mut Tx) {
    if s.player.current.is_none() {
        return;
    }
    match d.phase {
        Phase::Down => {
            // As in Serato: a hand on the record. Pressing the waveform holds the song where it is
            // (a cue's flag excepted: a click there plays from the cue), dragging moves it, and
            // letting go plays on if it was playing (Space while holding: it stays stopped).
            let cue = flag_at(s, d.x, d.y);
            let playing = cue.is_none() && s.player.engine.playing();
            if playing {
                s.player.engine.pause();
            }
            let from = s.player.engine.position();
            s.player.panel.drag = Some(WaveDrag { from, moved: false, resume: playing, cue });
        }
        Phase::Move => {
            let spp = spp(s);
            let dur = duration(s);
            let Some(g) = &mut s.player.panel.drag else { return };
            if !g.moved && d.dx.abs() < 3.0 {
                return;
            }
            g.moved = true;
            let to = (g.from - f64::from(d.dx) * spp).clamp(0.0, dur.max(0.0));
            s.player.engine.seek(to);
            tx.live_only();
            tx.request_poll();
        }
        Phase::Up => {
            let Some(g) = s.player.panel.drag.take() else { return };
            if let Some(slot) = g.cue.filter(|_| !g.moved && !d.cancelled()) {
                press_cue(s, slot, false);
            } else if g.resume {
                s.player.engine.play();
            }
        }
    }
}

fn overview_drag(s: &mut State, d: &mut Drag, tx: &mut Tx) {
    let dur = duration(s);
    if s.player.current.is_none() || dur <= 0.0 {
        return;
    }
    let t = (f64::from(d.x / d.w.max(1.0))).clamp(0.0, 1.0) * dur;
    match d.phase {
        Phase::Down => s.player.panel.scrub = Some(Scrub { t, moved: false, resume: false }),
        Phase::Move => {
            let playing = s.player.engine.playing();
            let Some(sc) = &mut s.player.panel.scrub else { return };
            if !sc.moved && d.dx.abs() < 3.0 {
                return;
            }
            if !sc.moved {
                sc.moved = true;
                sc.resume = playing;
                if playing {
                    s.player.engine.pause();
                }
            }
            sc.t = t;
            tx.live_only();
            tx.request_poll();
        }
        Phase::Up => {
            let Some(sc) = s.player.panel.scrub.take() else { return };
            if !d.cancelled() {
                s.player.engine.seek(sc.t);
            }
            if sc.moved && sc.resume {
                s.player.engine.play();
            }
        }
    }
}

fn wheel(s: &mut State, e: WheelEvent, tx: &mut Tx) -> bool {
    if s.player.current.is_none() {
        return false;
    }
    if !e.mods.cmd && e.dx.abs() > e.dy.abs() {
        // Sideways: move through the song, held while scrolling, playing on a moment after.
        let until = tx.clock() + WHEEL_RESUME;
        match &mut s.player.panel.wheel {
            Some(w) => w.until = until,
            None => {
                let resume = s.player.engine.playing();
                if resume {
                    s.player.engine.pause();
                }
                s.player.panel.wheel = Some(WheelHold { until, resume });
            }
        }
        let to = (now(s) - f64::from(e.dx) * spp(s)).clamp(0.0, duration(s).max(0.0));
        s.player.engine.seek(to);
        tx.wake_after(std::time::Duration::from_secs_f64(WHEEL_RESUME + 0.01));
    } else if e.notch || !e.precise {
        zoom_by(s, if e.dy > 0.0 { -1 } else { 1 });
    } else {
        s.player.panel.zoom_acc -= e.dy;
        if s.player.panel.zoom_acc.abs() >= 60.0 {
            let dir = if s.player.panel.zoom_acc > 0.0 { 1 } else { -1 };
            zoom_by(s, dir);
            s.player.panel.zoom_acc = 0.0;
        }
    }
    tx.request_poll();
    true
}

fn magnify(s: &mut State, e: MagnifyEvent, _: &mut Tx) -> bool {
    s.player.panel.pinch_acc += e.delta;
    if s.player.panel.pinch_acc.abs() >= 0.25 {
        zoom_by(s, if s.player.panel.pinch_acc > 0.0 { -1 } else { 1 });
        s.player.panel.pinch_acc = 0.0;
    }
    true
}

// ---------- view ----------

fn css(rgb: u32) -> Color {
    Color::srgb(rgb & 0xff_ffff)
}

fn main_view(s: &State) -> El {
    let p = &s.player.panel;
    let scale = p.scale.max(1.0);
    let tw = TILE as f32 / scale;
    let spp = spp(s);
    let ov = overlay(s);
    let mut strip = el().key("strip").absolute(0.0, 0.0).size(1.0, MAIN_H).live_offset(&p.strip);
    for k in p.range.0..=p.range.1 {
        if let Some(px) = p.tiles.get(&k) {
            strip = strip.child(el().key(format!("tile{k}")).absolute(k as f32 * tw, 0.0).size(tw, MAIN_H).pixels(px).image_filter(ImageFilter::Nearest));
        }
    }
    if let Some(ov) = &ov {
        // the numbering, in units of 8 beats (or bars) from the first beat (1; before it −1, −2, …):
        // every unit, or every 2nd, 4th, … when they would crowd
        let t0 = (p.range.0 * TILE) as f64 * spp / f64::from(scale);
        let t1 = ((p.range.1 + 1) * TILE) as f64 * spp / f64::from(scale);
        let beats = grid_beats(&ov.grid, t0, t1, 4000);
        if beats.len() > 1 {
            let unit = s.player.grid_unit;
            let unit_pt = (beats[1].0 - beats[0].0) / spp * unit as f64;
            let every = [1i64, 2, 4, 8, 16, 32].into_iter().find(|&k| k as f64 * unit_pt >= 34.0).unwrap_or(64);
            for &(bt, n) in &beats {
                if n.rem_euclid(unit) != 0 || n.div_euclid(unit).rem_euclid(every) != 0 {
                    continue;
                }
                let x = (bt / spp) as f32;
                strip = strip.child(if n == 0 {
                    // the first beat: a white tag
                    el().key("bar0")
                        .absolute(x + 2.0, MAIN_H - 15.0)
                        .h(13.0)
                        .px(3.0)
                        .radius(3.0)
                        .items_center()
                        .fill(Color::WHITE)
                        .child(text("1").font(theme::nums(TextStyle::new(10.0, 700.0))).color(css(WAVE_BG)))
                } else {
                    text(signed(beat_label(n, unit).0))
                        .key(format!("bar{n}"))
                        .font(theme::nums(TextStyle::new(10.0, 400.0)))
                        .color(Color::WHITE.alpha(0.75))
                        .absolute(x + 3.0, MAIN_H - 14.0)
                });
            }
        }
        // hot cues: a line in the cue's colour and a flag with its number (and name)
        for m in &ov.marks {
            let x = (m.sec / spp) as f32;
            let slot = m.slot;
            strip = strip.child(el().key(format!("cl{}", m.slot)).absolute(x - 1.0, 14.0).size(2.0, MAIN_H - 14.0).fill(css(m.color)).opacity(if m.pending { 0.8 } else { 1.0 })).child(
                el().key(format!("cf{}", m.slot))
                    .on_secondary_press(move |s: &mut State, at: rune::PointerPress, tx: &mut Tx| super::tools::cue_menu(s, slot, at, tx))
                    .absolute(x - 1.0, 0.0)
                    .size(flag_w(m), 14.0)
                    .fill(css(m.color))
                    .border(if m.pending { 1.0 } else { 0.0 }, Color::WHITE)
                    .items_center()
                    .px(3.0)
                    .child(text(cue_label(m)).font(TextStyle::new(10.0, 600.0)).color(Color::WHITE)),
            );
        }
    }
    if let Some(ov) = &ov {
        for h in super::tools::marker_handles(s, ov, spp) {
            strip = strip.child(h);
        }
    }
    let mut main = el()
        .key("wave-main")
        .w_full()
        .h(MAIN_H)
        .radius(6.0)
        .clip_rounded(6.0)
        .fill(css(WAVE_BG))
        .cursor(if p.drag.as_ref().is_some_and(|g| g.moved) { Cursor::Grabbing } else { Cursor::Grab })
        .help(t("wave.holdHint"))
        .on_layout(|s: &mut State, r: [f32; 4]| s.player.panel.main_w = r[2])
        .on_drag(wave_drag)
        .on_wheel(wheel)
        .on_magnify(magnify)
        .on_secondary_press_local(|s: &mut State, p: rune::PointerEvent, tx: &mut Tx| {
            let sec = super::tools::sec_at(s, &p);
            super::tools::wave_menu(s, sec, p.window(), tx);
        })
        .child(strip)
        .child(el().key("playhead").absolute(p.main_w / 2.0 - 1.0, 0.0).size(2.0, MAIN_H).fill(Color::WHITE))
        .child(el().key("ph-top").absolute(p.main_w / 2.0 - 5.0, 0.0).size(10.0, 3.0).radius(1.0).fill(Color::WHITE))
        .child(el().key("ph-bottom").absolute(p.main_w / 2.0 - 5.0, MAIN_H - 3.0).size(10.0, 3.0).radius(1.0).fill(Color::WHITE));
    if s.player.current.is_some() {
        main = main.child(super::tools::modes(s, p.main_w)).child(zoom_buttons(p.main_w, p.zoom));
    }
    if let Some(c) = &s.player.current {
        let status = c.error.clone().or_else(|| c.wave_error.clone()).or_else(|| c.wave.is_none().then(|| t("wave.loading")));
        if let Some(msg) = status {
            main = main.child(
                el().key("wave-status")
                    .absolute(p.main_w / 2.0 - 60.0, MAIN_H / 2.0 - 13.0)
                    .w(120.0)
                    .py(5.0)
                    .radius(999.0)
                    .center()
                    .fill(Color::BLACK.alpha(0.7))
                    .child(text(msg).font(TextStyle::new(12.0, 500.0)).color(Color::srgb(0x8a93a3))),
            );
        }
    }
    main
}

/// + and − at the zoomed view's right edge, under the cue flags (waveform.js `wave-tools`).
fn zoom_buttons(main_w: f32, zoom: usize) -> El {
    let button = |key: &'static str, label: &'static str, tip: &'static str, dir: i64, enabled: bool| {
        let b = el()
            .key(key)
            .size(20.0, 20.0)
            .radius(4.0)
            .center()
            .fill(Color::srgb(0x15181e).alpha(0.85))
            .border(1.0, Color::WHITE.alpha(0.16))
            .help(t(tip))
            .child(text(label).font(TextStyle::new(13.0, 400.0)).color(Color::srgb(0xcfd5df)));
        if enabled { b.cursor(Cursor::Pointer).on_press(move |s: &mut State| zoom_by(s, dir)) } else { b.opacity(0.45) }
    };
    col()
        .key("wave-zoom")
        .absolute(main_w - 26.0, 20.0)
        .gap(3.0)
        .child(button("zoom-in", "+", "wave.zoomIn", -1, zoom > 0))
        .child(button("zoom-out", "−", "wave.zoomOut", 1, zoom + 1 < ZOOMS.len()))
}

fn overview_view(s: &State) -> El {
    let p = &s.player.panel;
    let mut ov = el()
        .key("wave-overview")
        .w_full()
        .h(OV_H)
        .radius(6.0)
        .clip_rounded(6.0)
        .fill(css(WAVE_BG))
        .cursor(Cursor::Pointer)
        .help(t("wave.overviewHint"))
        .on_layout(|s: &mut State, r: [f32; 4]| s.player.panel.ov_w = r[2])
        .on_drag(overview_drag);
    if let Some(px) = &p.overview {
        ov = ov.child(el().key("ov-img").absolute(0.0, 0.0).size(p.ov_w, OV_H).pixels(px).image_filter(ImageFilter::Nearest));
    }
    let d = duration(s);
    if s.player.current.is_some() && d > 0.0 {
        let win_w = ((ZOOMS[p.zoom] / d) as f32 * p.ov_w).max(2.0);
        ov = ov
            .child(el().key("ov-played").absolute(0.0, 0.0).size(p.ov_w, OV_H).fill(css(WAVE_BG).alpha(0.55)).origin(0.0, 0.5).live_w_frac(&p.played))
            .child(el().key("ov-win").absolute(0.0, 0.0).size(win_w, OV_H).border(1.0, Color::WHITE.alpha(0.45)).live_offset(&p.ov_win));
        if let Some(o) = overlay(s) {
            for m in &o.marks {
                let x = (m.sec / d) as f32 * p.ov_w;
                ov = ov
                    .child(el().key(format!("oc{}", m.slot)).absolute(x - 0.5, 0.0).size(1.0, OV_H).fill(css(m.color)))
                    .child(el().key(format!("ot{}", m.slot)).absolute(x - 0.5, 0.0).size(7.0, 7.0).fill(css(m.color)));
            }
        }
        ov = ov.child(el().key("ov-head").absolute(0.0, 0.0).size(1.5, OV_H).fill(Color::WHITE).live_offset(&p.ov_head));
    }
    ov
}

/// The waveform section (overview + zoomed view), above the player bar.
pub fn wave_view(s: &State, th: &Theme) -> El {
    col().key("wave").w_full().px(16.0).pt(10.0).pb(8.0).gap(5.0).fill(th.panel).child(overview_view(s)).child(main_view(s)).children(super::tools::grid_toolbar(s, th))
}

fn pads(s: &State, th: &Theme) -> El {
    let ov = overlay(s);
    let mut r = row().key("pads").gap(3.0).items_center();
    if ov.is_none() {
        return r;
    }
    let ov = ov.unwrap();
    for slot in 0..8usize {
        let m = ov.marks.iter().find(|m| m.slot == slot);
        let tip = match m {
            Some(m) => tr("cues.padSet", &[("slot", &(slot + 1)), ("cue", &crate::model::cue_time(((m.sec + ov.shift) * 1000.0).round() as i64))]) + &if m.pending { format!("\n{}", t("cues.notApplied")) } else { String::new() },
            None => ov.why.clone().unwrap_or_else(|| tr("cues.padEmpty", &[("slot", &(slot + 1))])),
        };
        let mut pad = el()
            .key(format!("pad{slot}"))
            .size(24.0, 24.0)
            .radius(6.0)
            .center()
            .help(tip)
            .on_press(move |s: &mut State| {
                press_cue(s, slot, false);
            })
            .on_secondary_press(move |s: &mut State, at: rune::PointerPress, tx: &mut Tx| super::tools::cue_menu(s, slot, at, tx));
        pad = match m {
            Some(m) => pad.fill(css(m.color)).cursor(Cursor::Pointer).border(if m.pending { 2.0 } else { 0.0 }, th.accent),
            None => pad.border(1.0, th.border).cursor(if ov.can_edit { Cursor::Pointer } else { Cursor::Default }).opacity(if ov.can_edit { 1.0 } else { 0.45 }),
        };
        r = r.child(pad.child(text((slot + 1).to_string()).font(theme::nums(TextStyle::new(11.0, 600.0))).color(if m.is_some() { Color::WHITE } else { th.muted })));
    }
    r
}

/// The player bar at the bottom.
pub fn bar_view(s: &State, th: &Theme) -> El {
    let cur = s.player.current.as_ref();
    let btn = el()
        .key("play")
        .size(34.0, 34.0)
        .radius(17.0)
        .fill(if cur.is_some() { th.accent } else { th.panel2 })
        .center()
        .cursor(if cur.is_some() { Cursor::Pointer } else { Cursor::Default })
        .help(t("common.playPauseSpace"))
        .on_press(toggle)
        .child(text(if s.player.playing { "❚❚" } else { "▶" }).font(TextStyle::new(11.0, 700.0)).color(if cur.is_some() { th.accent_ink } else { th.muted }));
    let title = match cur {
        None => row().child(text(t("player.idleHint")).font(theme::body()).color(th.muted).truncate()),
        Some(c) => {
            let mut r = row().gap(0.0).items_center().child(text(c.item.title.as_str()).font(theme::strong()).color(th.text).shrink().truncate());
            if !c.item.artist.is_empty() {
                r = r.child(text(format!(" · {}", c.item.artist)).font(theme::body()).color(th.muted).shrink().truncate());
            }
            if let Some(e) = &c.error {
                r = r.child(text(format!(" {e}")).font(theme::small()).color(th.danger));
            }
            r
        }
    };
    let d = duration(s);
    let mut progress = el()
        .key("progress")
        .h(22.0)
        .grow(1.0)
        .min_w(90.0)
        .cursor(Cursor::Pointer)
        .on_drag(|s: &mut State, p: &mut Drag, _tx: &mut Tx| {
            let d = s.player.duration();
            if matches!(p.phase, Phase::Down) && d > 0.0 && p.w > 0.0 {
                s.player.engine.seek((f64::from(p.x / p.w)).clamp(0.0, 1.0) * d);
            }
        })
        .child(el().absolute(0.0, 9.0).w_full().h(4.0).radius(2.0).fill(th.panel2))
        .child(el().absolute(0.0, 9.0).w_full().h(4.0).radius(2.0).fill(th.accent).origin(0.0, 0.5).live_w_frac(&s.player.panel.bar_fill));
    if d > 0.0
        && let Some(o) = overlay(s)
    {
        for m in &o.marks {
            let f = (m.sec / d).clamp(0.0, 1.0) as f32;
            progress = progress.child(
                el().key(format!("pm{}", m.slot))
                    .absolute(0.0, 0.0)
                    .w_full()
                    .h(11.0)
                    .child(el().absolute_frac(f, 0.0).size(11.0, 11.0).radius(2.0).fill(css(m.color)).child(text((m.slot + 1).to_string()).font(TextStyle::new(8.0, 700.0)).color(Color::WHITE))),
            );
        }
    }
    let wave_toggle = el()
        .key("wave-toggle")
        .px(8.0)
        .h(24.0)
        .radius(6.0)
        .center()
        .border(1.0, th.border)
        .fill(if s.player.show_wave { th.accent_soft } else { Color::TRANSPARENT })
        .cursor(Cursor::Pointer)
        .help(t(if s.player.show_wave { "wave.hide" } else { "wave.show" }))
        .on_press(|s: &mut State| {
            s.player.show_wave = !s.player.show_wave;
            let v = s.player.show_wave;
            s.prefs.set("player.waveform", serde_json::json!(v));
        })
        .child(text(t("wave.label")).font(TextStyle::new(11.0, 600.0)).color(if s.player.show_wave { th.accent } else { th.muted }));
    row()
        .key("player")
        .w_full()
        .h(56.0)
        .px(16.0)
        .gap(14.0)
        .items_center()
        .fill(th.panel)
        .child(btn)
        .child(title.w(320.0).min_w(120.0).shrink())
        .child(if s.player.show_wave && cur.is_some() { el().grow(1.0) } else { progress })
        .child(
            text("")
                .key("beat-pos")
                .live_text(&s.player.panel.beat_pos)
                .font(theme::nums(TextStyle::new(12.0, 600.0)))
                .color(th.text)
                .w(52.0)
                .align(rune::Align::End)
                .help(t(if s.player.grid_unit == 4 { "player.beatPosBar" } else { "player.beatPos8" })),
        )
        .child(text("").live_text(&s.player.panel.clock).font(theme::nums(TextStyle::new(12.0, 400.0))).color(th.muted).w(90.0).align(rune::Align::End))
        .child(pads(s, th))
        .child(wave_toggle)
        .child(volume_view(s, th))
}

const VOL_W: f32 = 90.0;
const VOL_THUMB: f32 = 12.0;

/// The volume slider (player.js `player-volume`): the track filled up to the volume, a round thumb;
/// press or drag anywhere on it, or ←→ while it has focus.
fn volume_view(s: &State, th: &Theme) -> El {
    let v = s.player.engine.volume();
    let travel = VOL_W - VOL_THUMB;
    let set = |s: &mut State, v: f32| s.player.engine.set_volume((v * 100.0).round() / 100.0);
    el()
        .key("volume")
        .size(VOL_W, 16.0)
        .cursor(Cursor::Pointer)
        .help(t("player.volume"))
        .label(t("player.volume"))
        .range_value(f64::from(v), 0.0, 1.0)
        .focusable(true)
        .on_drag(move |s: &mut State, d: &mut Drag, _tx: &mut Tx| {
            if !matches!(d.phase, Phase::Up) {
                set(s, ((d.x - VOL_THUMB / 2.0) / travel).clamp(0.0, 1.0));
            }
        })
        .on_step(move |s: &mut State, step: i32, _tx: &mut Tx| {
            let v = s.player.engine.volume();
            set(s, (v + step as f32 * 0.05).clamp(0.0, 1.0));
        })
        .child(el().absolute(0.0, 6.0).size(VOL_W, 4.0).radius(2.0).fill(th.muted.alpha(0.3)))
        .child(el().absolute(0.0, 6.0).size(VOL_THUMB / 2.0 + v * travel, 4.0).radius(2.0).fill(th.accent))
        .child(el().absolute(v * travel, 2.0).size(VOL_THUMB, VOL_THUMB).radius(VOL_THUMB / 2.0).fill(Color::WHITE).shadow(1.0, 3.0, Color::BLACK.alpha(0.45)))
}

/// Plays from cue `slot` of the song in the player (keys 1–8 elsewhere).
#[allow(dead_code)]
pub fn jump(s: &mut State, slot: usize) {
    if let Some(m) = overlay(s).and_then(|o| o.marks.into_iter().find(|m| m.slot == slot)) {
        play_from(s, m.sec);
    }
}
