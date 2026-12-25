//! Serato's beatgrid (kept only in the file): markers that start a bar, `beats` to the next one,
//! the last with the tempo after it. Each marker is a bar start; more than one = tempo changes.
//! Also: Serato's time against the player's, and hot cues carried over between copies of a song.

use super::{CUE_MS_MAX, CUE_SLOTS, Cue, FileCue, clean_cue};
use serde_json::Value;
use std::collections::BTreeMap;

pub const GRID_MARKERS_MAX: usize = 64;
const GRID_BPM_MIN: f64 = 20.0;
const GRID_BPM_MAX: f64 = 400.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Marker {
    pub pos: f64,
    /// Beats to the next marker (0 for the last).
    pub beats: i64,
    /// The last marker's tempo.
    pub bpm: Option<f64>,
}

pub type Grid = Vec<Marker>;

pub fn grid_to_value(g: &[Marker]) -> Value {
    Value::Array(
        g.iter()
            .map(|m| match m.bpm {
                Some(bpm) => serde_json::json!({ "pos": m.pos, "bpm": bpm }),
                None => serde_json::json!({ "pos": m.pos, "beats": m.beats }),
            })
            .collect(),
    )
}

/// A grid as read (any JSON): markers as given, without checks.
pub fn grid_from_value(v: &Value) -> Option<Grid> {
    let a = v.as_array()?;
    let mut out = Vec::with_capacity(a.len());
    for (i, m) in a.iter().enumerate() {
        let pos = m.get("pos")?.as_f64()?;
        let last = i == a.len() - 1;
        let bpm = m.get("bpm").and_then(Value::as_f64);
        let beats = m.get("beats").and_then(Value::as_i64).unwrap_or(0);
        out.push(Marker { pos, beats: if last && bpm.is_some() { 0 } else { beats }, bpm: if last || bpm.is_some() { bpm } else { None } });
    }
    Some(out)
}

/// A beatgrid as Apply writes it, or None (clean_grid in apply.py).
pub fn clean_grid(v: &Value) -> Option<Grid> {
    let a = v.as_array()?;
    if a.is_empty() || a.len() > GRID_MARKERS_MAX {
        return None;
    }
    let mut out: Grid = Vec::with_capacity(a.len());
    for (i, m) in a.iter().enumerate() {
        let pos = m.get("pos")?.as_f64()?;
        if !pos.is_finite() || pos < -60.0 || pos > CUE_MS_MAX as f64 / 1000.0 || out.last().is_some_and(|l| pos <= l.pos) {
            return None;
        }
        if i < a.len() - 1 {
            let beats = m.get("beats")?;
            let b = beats.as_i64().or_else(|| beats.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64))?;
            if b < 1 {
                return None;
            }
            out.push(Marker { pos, beats: b, bpm: None });
        } else {
            let bpm = m.get("bpm")?.as_f64()?;
            if !bpm.is_finite() || !(GRID_BPM_MIN..=GRID_BPM_MAX).contains(&bpm) {
                return None;
            }
            out.push(Marker { pos, beats: 0, bpm: Some(bpm) });
        }
    }
    Some(out)
}

/// Whether two grids are the same as the file stores them (32-bit floats).
pub fn same_grid(a: Option<&[Marker]>, b: Option<&[Marker]>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => {
            a.len() == b.len()
                && a.iter().zip(b).enumerate().all(|(i, (m, n))| {
                    m.pos as f32 == n.pos as f32
                        && if i < a.len() - 1 { m.beats == n.beats } else { m.bpm.map(|x| x as f32) == n.bpm.map(|x| x as f32) }
                })
        }
        (None, None) => true,
        _ => false,
    }
}

pub fn shift_grid(grid: &[Marker], sec: f64) -> Grid {
    grid.iter().map(|m| Marker { pos: m.pos + sec, ..*m }).collect()
}

/// Same markers, beats between them and last tempo (positions may differ).
pub fn same_grid_shape(a: &[Marker], b: &[Marker]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).enumerate().all(|(i, (m, n))| if i < a.len() - 1 { m.beats == n.beats } else { m.bpm.map(|x| x as f32) == n.bpm.map(|x| x as f32) })
}

/// How far `grid` is from `was` when it is the same grid moved as a whole: ms to 0.1 ms, later
/// positive. None when it is not just moved; 0 without one of them.
pub fn grid_shift_ms(grid: Option<&[Marker]>, was: Option<&[Marker]>) -> Option<f64> {
    let (Some(grid), Some(was)) = (grid, was) else { return Some(0.0) };
    if !same_grid_shape(grid, was) || grid.is_empty() {
        return None;
    }
    let d = grid[0].pos - was[0].pos;
    grid.iter().zip(was).all(|(m, w)| (m.pos - w.pos - d).abs() < 1e-4).then(|| (d * 10_000.0).round() / 10.0)
}

/// The length of a beat (s) in stretch i: from marker i to the next, or after the last.
pub fn beat_len(grid: &[Marker], i: usize) -> f64 {
    if i == grid.len() - 1 {
        60.0 / grid[i].bpm.unwrap_or(120.0)
    } else {
        (grid[i + 1].pos - grid[i].pos) / grid[i].beats as f64
    }
}

/// Which stretch `sec` is in: the last marker at or before it (0 before the first).
pub fn grid_stretch(grid: &[Marker], sec: f64) -> usize {
    let mut i = 0;
    while i + 1 < grid.len() && sec >= grid[i + 1].pos {
        i += 1;
    }
    i
}

fn tempo_ok(bpm: f64) -> bool {
    (GRID_BPM_MIN..=GRID_BPM_MAX).contains(&bpm)
}

/// The beat nearest to `sec`, or None without a grid.
pub fn nearest_beat(sec: f64, grid: Option<&[Marker]>) -> Option<f64> {
    let grid = grid.filter(|g| !g.is_empty())?;
    let i = grid_stretch(grid, sec);
    let step = beat_len(grid, i);
    if step.is_nan() || step <= 0.0 {
        return None;
    }
    let last = grid[i].bpm.is_some();
    let mut k = ((sec - grid[i].pos) / step).round() as i64;
    if !last && i > 0 {
        k = k.max(0);
    }
    if !last {
        k = k.min(grid[i].beats);
    }
    let mut beat = grid[i].pos + k as f64 * step;
    while beat < 0.0 {
        beat += step;
    }
    Some(beat)
}

/// A bar marker added at the bar start nearest to `sec`, leaving every beat where it is: (grid,
/// index of the marker there). The grid is unchanged when a marker is already at that bar. None
/// when it cannot have more markers.
pub fn add_grid_marker(grid: &[Marker], sec: f64) -> Option<(Grid, usize)> {
    if grid.is_empty() {
        return None;
    }
    let copy = grid.to_vec();
    if sec < grid[0].pos {
        let step = beat_len(grid, 0);
        let mut k = (((grid[0].pos - sec) / step / 4.0).round() * 4.0) as i64;
        while k > 0 && grid[0].pos - k as f64 * step < 0.0 {
            k -= 4;
        }
        if k <= 0 {
            return Some((copy, 0));
        }
        if grid.len() >= GRID_MARKERS_MAX {
            return None;
        }
        let mut out = vec![Marker { pos: grid[0].pos - k as f64 * step, beats: k, bpm: None }];
        out.extend(copy);
        return Some((out, 0));
    }
    let i = grid_stretch(grid, sec);
    let last = i == grid.len() - 1;
    let step = beat_len(grid, i);
    let k = (((sec - grid[i].pos) / step / 4.0).round() * 4.0) as i64;
    if k <= 0 {
        return Some((copy, i));
    }
    if !last && k >= grid[i].beats {
        return Some((copy, i + 1));
    }
    if grid.len() >= GRID_MARKERS_MAX {
        return None;
    }
    let pos = grid[i].pos + k as f64 * step;
    let mut out = copy;
    out[i] = Marker { pos: grid[i].pos, beats: k, bpm: None };
    out.insert(i + 1, if last { Marker { pos, beats: 0, bpm: grid[i].bpm } } else { Marker { pos, beats: grid[i].beats - k, bpm: None } });
    Some((out, i + 1))
}

/// Marker i moved to `pos`: the beats between markers stay, so the stretches on both sides change
/// tempo. None when it would pass a neighbour or make a stretch slower than 20 or faster than 400.
pub fn move_grid_marker(grid: &[Marker], i: usize, pos: f64) -> Option<Grid> {
    if i >= grid.len() || !pos.is_finite() {
        return None;
    }
    let mut out = grid.to_vec();
    out[i].pos = pos;
    for j in [i.checked_sub(1), Some(i)].into_iter().flatten() {
        if j + 1 >= out.len() {
            continue;
        }
        let len = out[j + 1].pos - out[j].pos;
        if len.is_nan() || len <= 0.0 || !tempo_ok(60.0 * out[j].beats as f64 / len) {
            return None;
        }
    }
    Some(out)
}

/// Marker i removed (None for a grid's only marker).
pub fn remove_grid_marker(grid: &[Marker], i: usize) -> Option<Grid> {
    if grid.len() < 2 || i >= grid.len() {
        return None;
    }
    let mut out = grid.to_vec();
    if i == 0 {
        out.remove(0);
    } else if i < grid.len() - 1 {
        out[i - 1].beats += out[i].beats;
        out.remove(i);
    } else {
        let bpm = 60.0 / beat_len(grid, i - 1);
        if !tempo_ok(bpm) {
            return None;
        }
        out[i - 1] = Marker { pos: out[i - 1].pos, beats: 0, bpm: Some(bpm) };
        out.pop();
    }
    Some(out)
}

/// A one-tempo grid whose first beat (its marker, 1 in the numbering) is at `sec`: the beats move
/// so one falls there (none move when `sec` is already a beat). None for grids with tempo changes.
pub fn first_beat_grid(grid: &[Marker], sec: f64) -> Option<Grid> {
    if grid.len() != 1 || grid[0].bpm.is_none_or(|b| b <= 0.0) || !sec.is_finite() {
        return None;
    }
    Some(vec![Marker { pos: sec, ..grid[0] }])
}

/// The beat `sec` is in, numbered from the first marker (0 there, negative before it). None without
/// a grid.
pub fn beat_at(grid: &[Marker], sec: f64) -> Option<i64> {
    if grid.is_empty() {
        return None;
    }
    let i = grid_stretch(grid, sec);
    let step = beat_len(grid, i);
    if !step.is_finite() || step <= 0.0 {
        return None;
    }
    let n0: i64 = grid[..i].iter().map(|m| m.beats).sum();
    let mut k = ((sec - grid[i].pos) / step + 1e-6).floor() as i64;
    if grid[i].bpm.is_none() && i + 1 < grid.len() {
        k = k.min(grid[i].beats - 1); // the stretch's last beat; the next marker starts the next
    }
    Some(n0 + k)
}

/// Where beat `n` is counted in units of `unit` beats: (the unit's number: 1, 2, … from the first
/// beat, −1, −2, … before it; the beat in the unit, 1…unit).
pub fn beat_label(n: i64, unit: i64) -> (i64, i64) {
    let u = n.div_euclid(unit);
    (if u >= 0 { u + 1 } else { u }, n.rem_euclid(unit) + 1)
}

/// The stretch at `sec` given tempo `bpm`, its bar marker staying where it is.
pub fn set_grid_tempo(grid: &[Marker], sec: f64, bpm: f64) -> Option<Grid> {
    if grid.is_empty() || !bpm.is_finite() || !tempo_ok(bpm) {
        return None;
    }
    let i = grid_stretch(grid, sec);
    if i == grid.len() - 1 {
        let mut out = grid.to_vec();
        out[i] = Marker { pos: out[i].pos, beats: 0, bpm: Some(bpm) };
        return Some(out);
    }
    move_grid_marker(grid, i + 1, grid[i].pos + 60.0 * grid[i].beats as f64 / bpm)
}

/// The tempo at `sec`.
pub fn grid_bpm(grid: &[Marker], sec: f64) -> Option<f64> {
    if grid.is_empty() {
        return None;
    }
    Some(60.0 / beat_len(grid, grid_stretch(grid, sec)))
}

/// The beats from `from` to `to` seconds (not before 0), at most `max`: (time, beat number from the
/// first marker; n % 4 == 0 starts a bar).
pub fn grid_beats(grid: &[Marker], from: f64, to: f64, max: usize) -> Vec<(f64, i64)> {
    let mut out = Vec::new();
    let from = from.max(0.0);
    let mut n0 = 0i64;
    for (i, m) in grid.iter().enumerate() {
        if out.len() >= max {
            break;
        }
        let last = m.bpm.is_some() || i == grid.len() - 1;
        let step = match m.bpm {
            Some(b) => 60.0 / b,
            None if i + 1 < grid.len() => (grid[i + 1].pos - m.pos) / m.beats as f64,
            None => break,
        };
        if step.is_nan() || step <= 0.0 {
            break;
        }
        let mut k_min = ((from - m.pos) / step - 1e-9).ceil();
        if i > 0 {
            k_min = k_min.max(0.0);
        }
        let mut k_max = ((to - m.pos) / step + 1e-9).floor();
        if !last {
            k_max = k_max.min(m.beats as f64 - 1.0);
        }
        let mut k = k_min;
        while k <= k_max && out.len() < max {
            out.push((m.pos + k * step, n0 + k as i64));
            k += 1.0;
        }
        if last {
            break;
        }
        n0 += m.beats;
    }
    out
}

// ---------- Serato's time and the player's ----------

/// Serato plays most MP3s (those with a gapless Info header) ~38 ms later than Apple's decoder:
/// `shift_ms` (from api.cues) says by how much. Cues and the grid are in Serato's time.
pub fn to_player_time(serato_sec: f64, shift_ms: f64) -> f64 {
    serato_sec - shift_ms / 1000.0
}

pub fn to_serato_time(player_sec: f64, shift_ms: f64) -> f64 {
    player_sec + shift_ms / 1000.0
}

/// The cue position (ms, Serato's time) for a spot heard at `player_sec`, on the nearest beat when
/// snapping.
pub fn cue_ms_at(player_sec: f64, shift_ms: f64, grid: Option<&[Marker]>, snap: bool) -> i64 {
    let sec = to_serato_time(player_sec, shift_ms);
    let beat = if snap { nearest_beat(sec, grid) } else { None };
    ((beat.unwrap_or(sec) * 1000.0).round() as i64).max(0)
}

// ---------- hot cues of duplicates ----------

const CUE_SAME_MS: i64 = 30;
const CUE_ALIGN_MAX: f64 = 0.05;

/// A song's file data for carrying cues: its cues, shift and grid.
pub struct CueSource {
    pub cues: Vec<FileCue>,
    pub shift_ms: f64,
    pub grid: Option<Grid>,
}

/// How much later (ms) a spot in `from` is in `to`, for copies of the same audio.
pub fn cue_offset_ms(from_shift: f64, from_grid: Option<&[Marker]>, to_shift: f64, to_grid: Option<&[Marker]>) -> f64 {
    let base = (to_shift - from_shift) / 1000.0;
    let (Some(a), Some(b)) = (from_grid, to_grid) else { return base * 1000.0 };
    let (Some(ab), Some(bb)) = (a.first().and_then(|m| m.bpm), b.first().and_then(|m| m.bpm)) else { return base * 1000.0 };
    if a.len() != 1 || b.len() != 1 || (ab - bb).abs() > 0.05 {
        return base * 1000.0;
    }
    let beat = 60.0 / bb;
    let mut d = (b[0].pos - (a[0].pos + base)) % beat;
    if d > beat / 2.0 {
        d -= beat;
    } else if d <= -beat / 2.0 {
        d += beat;
    }
    (if d.abs() <= CUE_ALIGN_MAX { base + d } else { base }) * 1000.0
}

pub struct Carried {
    pub moves: Vec<(usize, Cue)>,
    pub had: usize,
    pub full: usize,
}

/// The hot cues of copies that leave the library, carried to the kept copy: each in its own slot or
/// the first free one; one the keeper already has (within 30 ms) is left out.
pub fn carry_cues(sources: &[CueSource], keeper_cues: &BTreeMap<usize, Cue>, keeper_shift: f64, keeper_grid: Option<&[Marker]>) -> Carried {
    let mut taken = keeper_cues.clone();
    let mut out = Carried { moves: Vec::new(), had: 0, full: 0 };
    for src in sources {
        let off = cue_offset_ms(src.shift_ms, src.grid.as_deref(), keeper_shift, keeper_grid);
        let mut cues: Vec<&FileCue> = src.cues.iter().collect();
        cues.sort_by_key(|c| c.slot);
        for c in cues {
            let ms = ((c.cue.ms as f64 + off).round() as i64).max(0);
            let Some(value) = clean_cue(&serde_json::json!({ "ms": ms, "color": c.cue.color, "name": c.cue.name })) else { continue };
            if taken.values().any(|k| (k.ms - value.ms).abs() <= CUE_SAME_MS) {
                out.had += 1;
                continue;
            }
            let own = c.slot < CUE_SLOTS && !taken.contains_key(&c.slot);
            let slot = if own { Some(c.slot) } else { (0..CUE_SLOTS).find(|k| !taken.contains_key(k)) };
            let Some(slot) = slot else {
                out.full += 1;
                continue;
            };
            taken.insert(slot, value.clone());
            out.moves.push((slot, value));
        }
    }
    out
}
