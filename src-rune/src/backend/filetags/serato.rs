//! Serato's data inside a tag: the Markers2 block (color, BPM lock, hot cues), the older Markers_
//! block (its first five cue slots and the track color) and the beatgrid.
//!
//! Serato keeps a song's hot cues only in the file and reads them whenever it loads the song. Each
//! is a CUE entry of the Markers2 payload: 00, slot, position in ms (4 bytes), 00, color RRGGBB,
//! 00 00, name (UTF-8) + NUL. Where a file also has the older block, Serato keeps its first five cue
//! slots in step, so we do too. The beatgrid ("Serato BeatGrid": 01 00, the number of markers, then
//! each marker's position in s as a 32-bit float and the beats to the next marker, or for the last
//! one the tempo as a float) is also only in the file.

use super::{TagError, b64};
use std::collections::BTreeMap;

pub const CUE_SLOTS: i64 = 8; // Serato DJ Pro's hot cues 1–8 are slots 0–7
pub const CUE_NAME_MAX: usize = 64; // characters
pub const CUE_MS_MAX: i64 = (1 << 24) - 1; // the older block stores positions in 24 bits
pub const V1_CUES: u8 = 5; // cue slots in the older block (the 9 entries after them are loops)
const MARKERS2_MIN: usize = 470; // Serato pads a Markers2 block to at least this many bytes
pub const GRID_MARKERS_MAX: usize = 64;
const V1_ID3_UNSET: [u8; 22] = [0x7f, 0x7f, 0x7f, 0x7f, 0x7f, 0x7f, 0x7f, 0x7f, 0x7f, 0x7f, 0, 0x7f, 0x7f, 0x7f, 0x7f, 0x7f, 0, 0, 0, 0, 0, 0];
const V1_M4A_UNSET: [u8; 19] = [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0, 0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0, 0, 0];

#[derive(Clone, Debug, PartialEq)]
pub struct Cue {
    pub ms: i64,
    pub color: i64,
    pub name: String,
}

/// slot -> cue (None: remove it)
pub type CueEdits = BTreeMap<i64, Option<Cue>>;

#[derive(Clone, Debug, PartialEq)]
pub struct Marker {
    pub pos: f64,
    /// Beats to the next marker (all but the last).
    pub beats: Option<i64>,
    /// The tempo (the last marker).
    pub bpm: Option<f64>,
}

pub fn same_cue(a: Option<&Cue>, b: Option<&Cue>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.ms == b.ms && a.color == b.color && a.name == b.name,
        (None, None) => true,
        _ => false,
    }
}

// ---------- serato32 ----------

/// Serato's "serato32": 3 bytes spread over 4 bytes of 7 bits.
pub fn s32_encode(rgb: u32) -> [u8; 4] {
    let [_, a, b, c] = rgb.to_be_bytes();
    [a >> 5, ((b >> 6) | (a << 2)) & 0x7f, ((c >> 7) | (b << 1)) & 0x7f, c & 0x7f]
}

#[cfg(test)]
pub fn s32_decode(raw: &[u8]) -> u32 {
    let (w, x, y, z) = (u32::from(raw[0]), u32::from(raw[1]), u32::from(raw[2]), u32::from(raw[3]));
    let a = (((w & 0x7f) << 5) | ((x & 0x7f) >> 2)) & 0xff;
    let b = (((x & 0x7f) << 6) | ((y & 0x7f) >> 1)) & 0xff;
    let c = (((y & 0x7f) << 7) | (z & 0x7f)) & 0xff;
    (a << 16) | (b << 8) | c
}

// ---------- Markers2 ----------

fn be(b: &[u8]) -> u64 {
    b.iter().fold(0u64, |n, &x| (n << 8) | u64::from(x))
}

/// (name, data start, data length) of each entry of a decoded Markers2 payload (01 01 + entries).
pub fn entries(payload: &[u8]) -> Result<Vec<(Vec<u8>, usize, usize)>, TagError> {
    if !payload.starts_with(b"\x01\x01") {
        return Err(TagError::new("unknown Serato Markers2 version"));
    }
    let mut out = Vec::new();
    let mut i = 2;
    while i < payload.len() {
        let Some(j) = payload[i..].iter().position(|&b| b == 0).map(|p| p + i) else { break };
        if j <= i {
            break; // zero padding after the last entry
        }
        let n = be(payload.get(j + 1..(j + 5).min(payload.len())).unwrap_or(&[])) as usize;
        out.push((payload[i..j].to_vec(), j + 5, n));
        i = j + 5 + n;
    }
    Ok(out)
}

fn color_of(payload: &[u8]) -> Result<Option<u32>, TagError> {
    for (name, start, n) in entries(payload)? {
        if name == b"COLOR" && n == 4 {
            return Ok(payload.get(start + 1..start + 4).map(|b| be(b) as u32));
        }
    }
    Ok(None)
}

fn set_color_in(payload: &[u8], color: u32) -> Result<Vec<u8>, TagError> {
    for (name, start, n) in entries(payload)? {
        if name == b"COLOR" {
            if n != 4 || payload.get(start) != Some(&0) {
                return Err(TagError::new("unexpected COLOR entry"));
            }
            let mut out = payload[..start].to_vec();
            out.push(0);
            out.extend_from_slice(&color.to_be_bytes()[1..]);
            out.extend_from_slice(payload.get(start + 4..).unwrap_or(&[]));
            return Ok(out);
        }
    }
    Err(TagError::new("no COLOR entry"))
}

/// The NUL-terminated text after 01 01 in a blob: (end of the text).
fn text_end(blob: &[u8]) -> usize {
    blob.get(2..).and_then(|rest| rest.iter().position(|&b| b == 0)).map_or(blob.len(), |p| p + 2)
}

/// blob = 01 01 + base64 text + NUL padding. (blob with the color set, or unchanged when color is
/// None; the color it had.)
pub fn text_color(blob: &[u8], color: Option<u32>) -> Result<(Vec<u8>, Option<u32>), TagError> {
    if !blob.starts_with(b"\x01\x01") {
        return Err(TagError::new("unknown Serato Markers2 layout"));
    }
    let end = text_end(blob);
    let text = &blob[2..end];
    let payload = b64::decode_exact(text)?;
    let old = color_of(&payload)?;
    let Some(color) = color else { return Ok((blob.to_vec(), old)) };
    let new_text = b64::encode_like(&set_color_in(&payload, color)?, text)?;
    let mut out = blob[..2].to_vec();
    out.extend(new_text);
    out.extend_from_slice(&blob[end..]);
    Ok((out, old))
}

fn entry(name: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = name.to_vec();
    out.push(0);
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(data);
    out
}

fn cue_from(d: &[u8]) -> Result<(i64, Cue), TagError> {
    if d.len() < 13 || d[0] != 0 || d[6] != 0 || d[10..12] != [0, 0] || d[d.len() - 1] != 0 {
        return Err(TagError::new("unexpected CUE entry"));
    }
    let name = std::str::from_utf8(&d[12..d.len() - 1]).map_err(|_| TagError::new("unreadable cue name"))?;
    Ok((i64::from(d[1]), Cue { ms: be(&d[2..6]) as i64, color: be(&d[7..10]) as i64, name: name.to_string() }))
}

fn cue_entry(slot: i64, cue: &Cue) -> Vec<u8> {
    let mut d = vec![0, slot as u8];
    d.extend_from_slice(&(cue.ms as u32).to_be_bytes());
    d.push(0);
    d.extend_from_slice(&(cue.color as u32).to_be_bytes()[1..]);
    d.extend_from_slice(&[0, 0]);
    d.extend_from_slice(cue.name.as_bytes());
    d.push(0);
    entry(b"CUE", &d)
}

pub fn cues_of(payload: &[u8]) -> Result<BTreeMap<i64, Cue>, TagError> {
    let mut out = BTreeMap::new();
    for (name, start, n) in entries(payload)? {
        if name == b"CUE" {
            let (slot, cue) = cue_from(payload.get(start..start + n).ok_or_else(|| TagError::new("unexpected CUE entry"))?)?;
            out.insert(slot, cue);
        }
    }
    Ok(out)
}

/// The payload with these cue slots set (None: removed). The cues stay where Serato put them, by
/// slot; every other entry and the bytes after the last one are kept as they are.
pub fn set_cues_in(payload: &[u8], edits: &CueEdits) -> Result<Vec<u8>, TagError> {
    let ents = entries(payload)?;
    let mut cues = cues_of(payload)?;
    for (slot, cue) in edits {
        match cue {
            None => {
                cues.remove(slot);
            }
            Some(c) => {
                cues.insert(*slot, c.clone());
            }
        }
    }
    let block: Vec<u8> = cues.iter().flat_map(|(s, c)| cue_entry(*s, c)).collect();
    let raw: Vec<(&[u8], &[u8])> = ents.iter().map(|(name, start, n)| (name.as_slice(), &payload[start - 5 - name.len()..(start + n).min(payload.len())])).collect();
    let names: Vec<&[u8]> = raw.iter().map(|(n, _)| *n).collect();
    let pos = |want: &[u8]| names.iter().position(|n| *n == want);
    let mut at = if let Some(i) = pos(b"CUE") {
        i
    } else if let Some(i) = pos(b"LOOP") {
        i
    } else {
        // after BPMLOCK, else after COLOR (Serato: COLOR, BPMLOCK, CUE…, LOOP…)
        [&b"BPMLOCK"[..], b"COLOR"].iter().find_map(|n| pos(n).map(|i| i + 1)).unwrap_or(0)
    };
    let kept: Vec<&[u8]> = raw.iter().filter(|(n, _)| *n != b"CUE").map(|(_, r)| *r).collect();
    at -= names[..at].iter().filter(|n| **n == b"CUE").count();
    let end = ents.last().map_or(2, |(_, start, n)| start + n);
    let mut out = b"\x01\x01".to_vec();
    for r in &kept[..at] {
        out.extend_from_slice(r);
    }
    out.extend(block);
    for r in &kept[at..] {
        out.extend_from_slice(r);
    }
    out.extend_from_slice(payload.get(end..).unwrap_or(&[]));
    Ok(out)
}

/// blob = 01 01 + base64 text + NUL padding. (blob with these cue edits, or unchanged when edits is
/// None; the cues it had.)
pub fn blob_cues(blob: &[u8], edits: Option<&CueEdits>) -> Result<(Vec<u8>, BTreeMap<i64, Cue>), TagError> {
    if !blob.starts_with(b"\x01\x01") {
        return Err(TagError::new("unknown Serato Markers2 layout"));
    }
    let end = text_end(blob);
    if blob[end..].iter().any(|&b| b != 0) {
        return Err(TagError::new("unknown Serato Markers2 layout"));
    }
    let text = &blob[2..end];
    let payload = b64::decode_laid_out(text)?;
    let old = cues_of(&payload)?;
    let Some(edits) = edits else { return Ok((blob.to_vec(), old)) };
    let mut content = b"\x01\x01".to_vec();
    content.extend(b64::layout(&set_cues_in(&payload, edits)?, Some(text)));
    let len = blob.len().max(content.len() + 1);
    content.resize(len, 0);
    Ok((content, old))
}

/// A Markers2 block as Serato starts one: the song's color, BPM lock off, then the cues.
pub fn new_markers2(color: u32, edits: &CueEdits) -> Result<Vec<u8>, TagError> {
    let mut c = vec![0u8];
    c.extend_from_slice(&color.to_be_bytes()[1..]);
    let mut payload = b"\x01\x01".to_vec();
    payload.extend(entry(b"COLOR", &c));
    payload.extend(entry(b"BPMLOCK", &[0]));
    payload.push(0);
    let mut content = b"\x01\x01".to_vec();
    content.extend(b64::layout(&set_cues_in(&payload, edits)?, None));
    let len = MARKERS2_MIN.max(content.len() + 1);
    content.resize(len, 0);
    Ok(content)
}

/// Whether a Markers2 block (01 01 + base64) has Serato's BPM lock on.
pub fn bpm_locked(blob: &[u8]) -> Result<bool, TagError> {
    let end = text_end(blob);
    let payload = b64::decode_laid_out(blob.get(2..end).unwrap_or(&[]))?;
    Ok(entries(&payload)?.iter().any(|(name, start, n)| name == b"BPMLOCK" && *n >= 1 && payload.get(*start).is_some_and(|&b| b != 0)))
}

// ---------- the older Markers_ block ----------

fn v1_cue_entry(cue: Option<&Cue>, m4a: bool) -> Vec<u8> {
    match (cue, m4a) {
        (None, true) => V1_M4A_UNSET.to_vec(),
        (None, false) => V1_ID3_UNSET.to_vec(),
        (Some(c), true) => {
            let mut e = (c.ms as u32).to_be_bytes().to_vec();
            e.extend_from_slice(&[0xff; 4]);
            e.push(0);
            e.extend_from_slice(&[0xff; 4]);
            e.push(0);
            e.extend_from_slice(&(c.color as u32).to_be_bytes()[1..]);
            e.extend_from_slice(&[1, 0]);
            e
        }
        (Some(c), false) => {
            let mut e = vec![0];
            e.extend_from_slice(&s32_encode(c.ms as u32));
            e.extend_from_slice(&[0x7f; 5]);
            e.push(0);
            e.extend_from_slice(&[0x7f; 5]);
            e.extend_from_slice(&s32_encode(c.color as u32));
            e.extend_from_slice(&[1, 0]);
            e
        }
    }
}

/// Whether a cue entry of the older block is laid out as Serato writes it (set or empty).
fn v1_known_cue(e: &[u8], m4a: bool) -> bool {
    if m4a {
        return e == V1_M4A_UNSET || (e[4..14] == [0xff, 0xff, 0xff, 0xff, 0, 0xff, 0xff, 0xff, 0xff, 0] && e[17..19] == [1, 0]);
    }
    e == V1_ID3_UNSET || (e[0] == 0 && e[5..10] == [0x7f; 5] && e[10] == 0 && e[11..16] == [0x7f; 5] && e[20..22] == [1, 0] && !e[1..5].iter().chain(&e[16..20]).any(|&x| x & 0x80 != 0))
}

/// The older block (02 05, 14 entries, the track color) with the edited cue slots 0–4 rewritten.
pub fn v1_set_cues(v1: &[u8], edits: &CueEdits, m4a: bool) -> Result<Vec<u8>, TagError> {
    let size = if m4a { 19 } else { 22 };
    if !v1.starts_with(b"\x02\x05") || v1.len() < 6 || be(&v1[2..6]) != 14 || v1.len() < 6 + 14 * size {
        return Err(TagError::new("unknown Serato Markers_ layout"));
    }
    let mut out = v1.to_vec();
    for slot in 0..i64::from(V1_CUES) {
        let at = 6 + slot as usize * size;
        if !v1_known_cue(&v1[at..at + size], m4a) {
            return Err(TagError::new("unknown Serato Markers_ layout"));
        }
        if let Some(cue) = edits.get(&slot) {
            out[at..at + size].copy_from_slice(&v1_cue_entry(cue.as_ref(), m4a));
        }
    }
    Ok(out)
}

// ---------- the beatgrid ----------

fn f32_at(b: &[u8]) -> f64 {
    f64::from(f32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// Serato's beatgrid: markers {pos (s), beats (to the next marker)} and a last one {pos, bpm}.
pub fn parse_beatgrid(g: &[u8]) -> Option<Vec<Marker>> {
    if g.len() < 6 || !g.starts_with(b"\x01\x00") {
        return None;
    }
    let n = be(&g[2..6]) as usize;
    if n < 1 || g.len() < 6 + 8 * n {
        return None;
    }
    let out: Vec<Marker> = (0..n)
        .map(|i| {
            let pos = f32_at(&g[6 + 8 * i..]);
            if i < n - 1 { Marker { pos, beats: Some(be(&g[10 + 8 * i..14 + 8 * i]) as i64), bpm: None } } else { Marker { pos, beats: None, bpm: Some(f32_at(&g[10 + 8 * i..])) } }
        })
        .collect();
    usable_grid(&out).then_some(out)
}

/// Whether a beatgrid is one Serato can use: 1–64 markers, positions rising (from -60 s), whole beats
/// between markers and a last tempo of 20–400 BPM.
pub fn usable_grid(grid: &[Marker]) -> bool {
    if grid.is_empty() || grid.len() > GRID_MARKERS_MAX {
        return false;
    }
    let mut prev: Option<f64> = None;
    for (i, m) in grid.iter().enumerate() {
        if !(-60.0..=CUE_MS_MAX as f64 / 1000.0).contains(&m.pos) || prev.is_some_and(|p| m.pos <= p) || m.pos.is_nan() {
            return false;
        }
        prev = Some(m.pos);
        if i < grid.len() - 1 {
            if !m.beats.is_some_and(|b| b >= 1) {
                return false;
            }
        } else if !m.bpm.is_some_and(|b| (20.0..=400.0).contains(&b)) {
            return false;
        }
    }
    true
}

fn f32_bytes(v: f64) -> [u8; 4] {
    (v as f32).to_be_bytes()
}

/// Whether two beatgrids are the same as the file stores them (positions and tempo as 32-bit floats).
pub fn same_grid(a: Option<&[Marker]>, b: Option<&[Marker]>) -> bool {
    let (Some(a), Some(b)) = (a, b) else { return a.is_none() && b.is_none() };
    if a.len() != b.len() {
        return false;
    }
    for (i, (x, y)) in a.iter().zip(b).enumerate() {
        if f32_bytes(x.pos) != f32_bytes(y.pos) {
            return false;
        }
        if i < a.len() - 1 {
            if x.beats.unwrap_or(-1) != y.beats.unwrap_or(-2) {
                return false;
            }
        } else {
            match (x.bpm, y.bpm) {
                (Some(p), Some(q)) if f32_bytes(p) == f32_bytes(q) => {}
                _ => return false,
            }
        }
    }
    true
}

/// The "Serato BeatGrid" data with `value`'s markers (markers may have been added or removed); the
/// bytes after the markers stay. `was` is the grid the app read: if the file now has another one
/// (Serato analysed or edited it meanwhile), nothing is written.
pub fn edit_grid_data(raw: &[u8], value: &[Marker], was: Option<&[Marker]>) -> Result<Vec<u8>, TagError> {
    let old = parse_beatgrid(raw).ok_or_else(|| TagError::new("unreadable beatgrid"))?;
    if !same_grid(Some(&old), was) {
        return Err(TagError::kind("the beatgrid was changed in Serato", "gridChanged"));
    }
    if !usable_grid(value) {
        return Err(TagError::new("unusable beatgrid"));
    }
    let last = value.len() - 1;
    let mut out = raw[..2].to_vec();
    out.extend_from_slice(&(value.len() as u32).to_be_bytes());
    for (i, m) in value.iter().enumerate() {
        out.extend_from_slice(&f32_bytes(m.pos));
        if i < last {
            out.extend_from_slice(&(m.beats.unwrap_or(0) as u32).to_be_bytes());
        } else {
            out.extend_from_slice(&f32_bytes(m.bpm.unwrap_or(0.0)));
        }
    }
    out.extend_from_slice(raw.get(6 + 8 * old.len()..).unwrap_or(&[]));
    Ok(out)
}

pub fn check_cues(edits: &CueEdits) -> Result<(), TagError> {
    for (slot, cue) in edits {
        if !(0..CUE_SLOTS).contains(slot) {
            return Err(TagError::new(&format!("no hot cue slot {slot}")));
        }
        if let Some(c) = cue
            && !((0..=CUE_MS_MAX).contains(&c.ms) && (0..=0xFF_FFFF).contains(&c.color) && c.name.chars().count() <= CUE_NAME_MAX)
        {
            return Err(TagError::new("unusable hot cue"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serato32_round_trips() {
        for rgb in [0, 0xff_ffff, 0xcc_0000, 0x12_3456, 1000, (1 << 24) - 1] {
            assert_eq!(s32_decode(&s32_encode(rgb)), rgb);
        }
        assert_eq!(s32_encode(0xcc0000), [0x06, 0x30, 0x00, 0x00]);
    }
}
