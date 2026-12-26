//! Write a song's genre, comment, color, hot cues and beatgrid into its music file, where Serato DJ
//! keeps them too (hot cues and the beatgrid only there). Serato reads these from the file whenever it
//! loads a song and overwrites its library with them, so Apply to Serato writes them to the file as
//! well, the way Serato's own edits do.
//!
//! So nothing else in the file changes: a color is patched in place (same length); genre and comment
//! change the tag's length, so an ID3 tag is rebuilt inside its padding (or rebuilt with new padding
//! and the rest of the file copied after it), and in M4A the "free" atom after ilst absorbs the
//! difference (or moov grows and the chunk offsets move with the audio). A tag is only rewritten if
//! parsing it and writing it back unchanged gives the original bytes exactly; anything unexpected is
//! a TagError and the file is left as it is. The caller backs each file up (an APFS clone) before
//! writing and checks the result by reading it back.

mod b64;
mod id3;
mod mp4;
pub mod serato;
#[cfg(test)]
mod files_tests;

use crate::i18n::tr;
use serato::{Cue, CueEdits, Marker};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};


/// What Serato writes into the file for "no color".
pub const NO_COLOR: u32 = 0xFF_FFFF;
pub const MANIFEST: &str = "manifest.json"; // in a backup's files/ folder: [{path, backup, size}]

/// The file cannot be written safely; it is left untouched. `kind` says why, for the person.
#[derive(Debug, Clone)]
pub struct TagError {
    pub detail: String,
    pub kind: &'static str,
    /// The OS error (cannotRead) or the extension (unsupported).
    pub param: String,
}

impl TagError {
    pub fn new(detail: &str) -> TagError {
        TagError { detail: detail.to_string(), kind: "unreadable", param: String::new() }
    }
    pub fn kind(detail: &str, kind: &'static str) -> TagError {
        TagError { detail: detail.to_string(), kind, param: String::new() }
    }
    /// An OS error while reading: "cannot read the file: <strerror>".
    pub fn io(e: std::io::Error) -> TagError {
        let msg = strerror(&e);
        TagError { detail: format!("cannot read the file: {msg}"), kind: "cannotRead", param: msg }
    }
}

/// The OS's text for an error without Rust's " (os error N)" (Python's e.strerror).
pub fn strerror(e: &std::io::Error) -> String {
    let s = e.to_string();
    match s.rfind(" (os error ") {
        Some(i) if s.ends_with(')') => s[..i].to_string(),
        _ => s,
    }
}

/// Why a file was not written, in the interface language.
pub fn reason(e: &TagError) -> String {
    match e.kind {
        "cannotRead" => tr("fileTags.cannotRead", &[("error", &e.param)]),
        "noTag" => tr("fileTags.noTag", &[]),
        "noRoom" => tr("fileTags.noRoom", &[]),
        "unsupported" => tr("fileTags.unsupported", &[("ext", &e.param)]),
        "changed" => tr("fileTags.changed", &[]),
        "cueChanged" => tr("fileTags.cueChanged", &[]),
        "gridChanged" => tr("fileTags.gridChanged", &[]),
        "gridLocked" => tr("fileTags.gridLocked", &[]),
        "noGrid" => tr("fileTags.noGrid", &[]),
        _ => tr("fileTags.unreadable", &[("detail", &e.detail)]),
    }
}

/// Python's str.strip(): its whitespace also counts \x1c–\x1f.
pub fn py_strip(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || ('\x1c'..='\x1f').contains(&c))
}

/// A piece of a rewritten file: new bytes, or a range (offset, length) of the original.
#[derive(Debug, Clone, PartialEq)]
pub enum Piece {
    Bytes(Vec<u8>),
    Range(u64, u64),
}

/// How to change a file: same-length patches (offset, old bytes, new bytes), or a rewrite from pieces.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub path: String,
    pub patches: Vec<(u64, Vec<u8>, Vec<u8>)>,
    pub pieces: Option<Vec<Piece>>,
    /// The file's size afterwards.
    pub size: u64,
    /// e.g. "noSeratoData" (a color with nowhere to go in the file).
    pub warnings: Vec<&'static str>,
}

/// Hot cue edits: the slots to set (None: remove), what the app saw in the file, and the song's
/// color for a Markers2 block that has to be started.
#[derive(Clone, Debug, Default)]
pub struct CuesEdit {
    pub edits: CueEdits,
    pub was: CueEdits,
    pub color: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct GridEdit {
    pub value: Vec<Marker>,
    pub was: Option<Vec<Marker>>,
}

/// What to write into one file (None: leave that field as the file has it).
#[derive(Clone, Debug, Default)]
pub struct Edit {
    pub genre: Option<String>,
    pub comment: Option<String>,
    /// 0xRRGGBB, or NO_COLOR.
    pub color: Option<u32>,
    pub cues: Option<CuesEdit>,
    pub grid: Option<GridEdit>,
}

// ---------- JSON <-> cues and grids ----------

pub fn cue_from_json(v: &Value) -> Option<Cue> {
    let o = v.as_object()?;
    Some(Cue { ms: o.get("ms")?.as_i64()?, color: o.get("color")?.as_i64()?, name: o.get("name").and_then(Value::as_str).unwrap_or("").to_string() })
}

pub fn cue_json(slot: Option<i64>, c: &Cue) -> Value {
    let mut m = Map::new();
    if let Some(s) = slot {
        m.insert("slot".into(), json!(s));
    }
    m.insert("ms".into(), json!(c.ms));
    m.insert("color".into(), json!(c.color));
    m.insert("name".into(), json!(c.name));
    Value::Object(m)
}

pub fn grid_from_json(v: &Value) -> Option<Vec<Marker>> {
    v.as_array()?
        .iter()
        .map(|m| {
            let o = m.as_object()?;
            let num = |k: &str| o.get(k).filter(|x| x.is_number()).and_then(Value::as_f64);
            Some(Marker { pos: num("pos").unwrap_or(f64::NAN), beats: o.get("beats").and_then(Value::as_i64), bpm: num("bpm") })
        })
        .collect()
}

pub fn grid_json(grid: &[Marker]) -> Value {
    Value::Array(
        grid.iter()
            .map(|m| match (m.beats, m.bpm) {
                (Some(b), _) => json!({"pos": m.pos, "beats": b}),
                (None, bpm) => json!({"pos": m.pos, "bpm": bpm}),
            })
            .collect(),
    )
}

/// The edit for an item {path, genre?, comments?, color?, cues?, cuesWas?, trackColor?, grid?, gridWas?}.
pub fn expected(item: &Map<String, Value>) -> Edit {
    let mut e = Edit::default();
    if let Some(g) = item.get("genre") {
        e.genre = Some(g.as_str().unwrap_or("").to_string());
    }
    if let Some(c) = item.get("comments") {
        e.comment = Some(c.as_str().unwrap_or("").to_string());
    }
    if let Some(c) = item.get("color") {
        e.color = Some(c.as_u64().map_or(NO_COLOR, |v| v as u32));
    }
    if let Some(cues) = item.get("cues").and_then(Value::as_array) {
        let slots = |list: Option<&Value>| -> CueEdits { list.and_then(Value::as_array).into_iter().flatten().filter_map(|c| Some((c.get("slot")?.as_i64()?, c.get("cue").and_then(cue_from_json)))).collect() };
        e.cues = Some(CuesEdit { edits: slots(Some(&Value::Array(cues.clone()))), was: slots(item.get("cuesWas")), color: item.get("trackColor").and_then(Value::as_u64).map(|v| v as u32) });
    }
    if let Some(g) = item.get("grid") {
        e.grid = Some(GridEdit { value: grid_from_json(g).unwrap_or_default(), was: item.get("gridWas").and_then(grid_from_json) });
    }
    e
}

// ---------- a parsed tag ----------

enum Tag {
    Id3(id3::Id3),
    M4a(mp4::M4a),
}

impl Tag {
    fn genre(&self) -> Result<String, TagError> {
        match self {
            Tag::Id3(t) => t.genre(),
            Tag::M4a(t) => t.genre(),
        }
    }
    fn comment(&self) -> Result<String, TagError> {
        match self {
            Tag::Id3(t) => t.comment(),
            Tag::M4a(t) => t.comment(),
        }
    }
    fn color(&self) -> Result<Option<u32>, TagError> {
        match self {
            Tag::Id3(t) => t.color(),
            Tag::M4a(t) => t.color(),
        }
    }
    fn cues(&self) -> Result<Option<BTreeMap<i64, Cue>>, TagError> {
        match self {
            Tag::Id3(t) => t.cues(),
            Tag::M4a(t) => t.cues(),
        }
    }
    fn beatgrid(&self) -> Result<Option<Vec<Marker>>, TagError> {
        match self {
            Tag::Id3(t) => Ok(t.beatgrid()),
            Tag::M4a(t) => t.beatgrid(),
        }
    }
    fn grid_locked(&self) -> Result<bool, TagError> {
        match self {
            Tag::Id3(t) => t.grid_locked(),
            Tag::M4a(t) => t.grid_locked(),
        }
    }
    fn set_cues(&mut self, edits: &CueEdits, color: u32) -> Result<(), TagError> {
        match self {
            Tag::Id3(t) => t.set_cues(edits, color),
            Tag::M4a(t) => t.set_cues(edits, color),
        }
    }
    fn set_beatgrid(&mut self, value: &[Marker], was: Option<&[Marker]>) -> Result<(), TagError> {
        match self {
            Tag::Id3(t) => t.set_beatgrid(value, was),
            Tag::M4a(t) => t.set_beatgrid(value, was),
        }
    }

    /// Applies cue edits: if the file now has something else in a slot the app saw (set in Serato
    /// meanwhile), nothing is written. A new Markers2 block starts with the song's color.
    fn edit_cues(&mut self, cues: &CuesEdit, color: Option<u32>) -> Result<(), TagError> {
        serato::check_cues(&cues.edits)?;
        let now = self.cues()?.unwrap_or_default();
        for (slot, before) in &cues.was {
            if !serato::same_cue(now.get(slot), before.as_ref()) {
                return Err(TagError::kind("a hot cue was changed in Serato", "cueChanged"));
            }
        }
        let start = color.or(cues.color);
        self.set_cues(&cues.edits, start.unwrap_or(NO_COLOR))
    }

    /// Applies a beatgrid edit, unless Serato has the BPM locked.
    fn edit_grid(&mut self, grid: &GridEdit) -> Result<(), TagError> {
        if self.grid_locked()? {
            return Err(TagError::kind("the beatgrid is locked in Serato", "gridLocked"));
        }
        self.set_beatgrid(&grid.value, grid.was.as_deref())
    }
}

fn ext_of(path: &str) -> String {
    super::library::ext_lower(super::library::basename(path)).map(|e| format!(".{e}")).unwrap_or_default()
}

fn unsupported(ext: &str) -> TagError {
    let shown = if ext.is_empty() { "this" } else { ext };
    TagError { detail: format!("{shown} files are not supported"), kind: "unsupported", param: if ext.is_empty() { "?".into() } else { ext.to_string() } }
}

fn read_exact_at(f: &mut std::fs::File, offset: u64, n: usize) -> Result<Vec<u8>, TagError> {
    f.seek(SeekFrom::Start(offset)).map_err(TagError::io)?;
    let mut buf = Vec::with_capacity(n);
    Read::by_ref(f).take(n as u64).read_to_end(&mut buf).map_err(TagError::io)?;
    Ok(buf)
}

/// (id, header offset, data size) of each top-level chunk of a RIFF (WAV) or FORM (AIFF) file.
fn riff_chunks(f: &mut std::fs::File, size: u64, big_endian: bool) -> Result<Vec<([u8; 4], u64, u64)>, TagError> {
    let mut out = Vec::new();
    let mut offset = 12u64;
    while offset + 8 <= size {
        let head = read_exact_at(f, offset, 8)?;
        let n = if big_endian { u32::from_be_bytes([head[4], head[5], head[6], head[7]]) } else { u32::from_le_bytes([head[4], head[5], head[6], head[7]]) } as u64;
        out.push(([head[0], head[1], head[2], head[3]], offset, n));
        offset += 8 + n + (n & 1);
    }
    Ok(out)
}

fn open(path: &str) -> Result<std::fs::File, TagError> {
    std::fs::File::open(path).map_err(TagError::io)
}

/// An ID3 tag (new bytes, same length if it fits its padding) and the old tag's total length.
fn edit_id3(blob: &[u8], edit: &Edit, plan: &mut Plan) -> Result<(Vec<u8>, usize), TagError> {
    let mut tag = Tag::Id3(id3::Id3::parse(blob)?);
    let old_len = match &tag {
        Tag::Id3(t) => 10 + t.size,
        Tag::M4a(_) => 0,
    };
    if let Some(g) = &edit.grid {
        tag.edit_grid(g)?;
    }
    if let Some(c) = &edit.cues {
        tag.edit_cues(c, edit.color)?;
    }
    let Tag::Id3(t) = &mut tag else { unreachable!("an ID3 tag") };
    if let Some(g) = &edit.genre {
        t.set_genre(g);
    }
    if let Some(c) = &edit.comment {
        t.set_comment(c)?;
    }
    if let Some(color) = edit.color
        && !t.set_color(color)?
    {
        plan.warnings.push("noSeratoData");
    }
    let body = t.frames_bytes()?.len();
    let size = if body <= t.size { t.size } else { body + 2048 }; // rebuilt with room for later edits
    Ok((t.serialize(size)?, old_len))
}

/// Works out how to write these fields into the file, without writing anything.
pub fn plan_edit(path: &str, edit: &Edit) -> Result<Plan, TagError> {
    let ext = ext_of(path);
    let mut plan = Plan { path: path.to_string(), ..Plan::default() };
    let mut f = open(path)?;
    let size = f.metadata().map_err(TagError::io)?.len();
    plan.size = size;
    match ext.as_str() {
        ".mp3" => {
            let head = read_exact_at(&mut f, 0, 10)?;
            if !head.starts_with(b"ID3") {
                return Err(TagError::kind("the file has no ID3v2 tag", "noTag"));
            }
            let blob = read_exact_at(&mut f, 0, 10 + id3::syncsafe(head.get(6..10).unwrap_or(&[]))?)?;
            let (new, old_len) = edit_id3(&blob, edit, &mut plan)?;
            if new.len() == old_len {
                plan.patches.push((0, blob, new));
            } else {
                plan.size = size - old_len as u64 + new.len() as u64;
                plan.pieces = Some(vec![Piece::Bytes(new), Piece::Range(old_len as u64, size - old_len as u64)]);
            }
        }
        ".wav" | ".aif" | ".aiff" => {
            let head = read_exact_at(&mut f, 0, 12)?;
            let big = head.starts_with(b"FORM");
            let form = head.get(8..12).unwrap_or(&[]);
            if !((head.starts_with(b"RIFF") && form == b"WAVE") || (big && (form == b"AIFF" || form == b"AIFC"))) {
                return Err(TagError::new("unknown WAV / AIFF layout"));
            }
            let chunks = riff_chunks(&mut f, size, big)?;
            let Some(&(cid, at, n)) = chunks.iter().find(|c| &c.0 == b"id3 " || &c.0 == b"ID3 ") else {
                return Err(TagError::kind("the file has no ID3 chunk", "noTag"));
            };
            let data = read_exact_at(&mut f, at + 8, n as usize)?;
            let (new, old_len) = edit_id3(&data, edit, &mut plan)?;
            if new.len() == old_len {
                plan.patches.push((at + 8, data[..old_len.min(data.len())].to_vec(), new));
            } else if chunks.last() == Some(&(cid, at, n)) && at + 8 + n + (n & 1) == size {
                // The last chunk: write it again, longer, and update the chunk and file sizes.
                let mut chunk = new;
                chunk.extend_from_slice(data.get(old_len..).unwrap_or(&[]));
                let len32 = |v: u64| if big { (v as u32).to_be_bytes() } else { (v as u32).to_le_bytes() };
                let mut body = cid.to_vec();
                body.extend_from_slice(&len32(chunk.len() as u64));
                let odd = chunk.len() & 1 == 1;
                body.extend(chunk);
                if odd {
                    body.push(0);
                }
                let total = at + body.len() as u64;
                let mut first = head[..4].to_vec();
                first.extend_from_slice(&len32(total - 8));
                first.extend_from_slice(&head[8..12]);
                plan.pieces = Some(vec![Piece::Bytes(first), Piece::Range(12, at - 12), Piece::Bytes(body)]);
                plan.size = total;
            } else {
                return Err(TagError::kind("not enough room in the file's ID3 chunk", "noRoom"));
            }
        }
        ".m4a" | ".mp4" | ".aac" | ".alac" => {
            let mut tag = Tag::M4a(mp4::M4a::read(&mut f)?);
            if let Some(g) = &edit.grid {
                tag.edit_grid(g)?;
            }
            if let Some(c) = &edit.cues {
                tag.edit_cues(c, edit.color)?;
            }
            let Tag::M4a(m) = &mut tag else { unreachable!("an MP4 tag") };
            if let Some(g) = &edit.genre {
                m.set_genre(g);
            }
            if let Some(c) = &edit.comment {
                m.set_comment(c);
            }
            if let Some(color) = edit.color
                && !m.set_color(color)?
            {
                plan.warnings.push("noSeratoData");
            }
            match m.region() {
                Ok(patch) => plan.patches.push(patch),
                Err(e) if e.kind == "noRoom" => {
                    let (pieces, new_size) = m.grown()?; // written again with more room, as Serato does
                    plan.pieces = Some(pieces);
                    plan.size = new_size;
                }
                Err(e) => return Err(e),
            }
        }
        _ => return Err(unsupported(&ext)),
    }
    Ok(plan)
}

/// The file's parsed tag, for reading.
fn read_tag(path: &str) -> Result<Tag, TagError> {
    let ext = ext_of(path);
    let mut f = open(path)?;
    match ext.as_str() {
        ".mp3" => {
            let head = read_exact_at(&mut f, 0, 10)?;
            let n = id3::syncsafe(head.get(6..10).unwrap_or(&[]))?;
            Ok(Tag::Id3(id3::Id3::parse(&read_exact_at(&mut f, 0, 10 + n)?)?))
        }
        ".wav" | ".aif" | ".aiff" => {
            let head = read_exact_at(&mut f, 0, 12)?;
            let size = f.metadata().map_err(TagError::io)?.len();
            let chunks = riff_chunks(&mut f, size, head.starts_with(b"FORM"))?;
            let Some(&(_, at, n)) = chunks.iter().find(|c| &c.0 == b"id3 " || &c.0 == b"ID3 ") else {
                return Err(TagError::kind("the file has no ID3 chunk", "noTag"));
            };
            Ok(Tag::Id3(id3::Id3::parse(&read_exact_at(&mut f, at + 8, n as usize)?)?))
        }
        ".m4a" | ".mp4" | ".aac" | ".alac" => Ok(Tag::M4a(mp4::M4a::read(&mut f)?)),
        _ => Err(unsupported(&ext)),
    }
}

/// {genre, comment, color} as Serato reads them from the file (color None: no Serato data).
pub fn read_tags(path: &str) -> Result<(String, String, Option<u32>), TagError> {
    let tag = read_tag(path)?;
    Ok((tag.genre()?, tag.comment()?, tag.color()?))
}

/// A song's hot cues and beatgrid as Serato keeps them in the file: {cues, grid, block, gridLocked,
/// gridEditable, shiftMs, error?}. error: why the cues cannot be edited (the grid is still given).
pub fn read_cues(path: &str) -> Result<Value, TagError> {
    let mut tag = read_tag(path)?;
    let (cues, cues_error) = match tag.cues() {
        Ok(c) => (c, None),
        Err(e) => (None, Some(e)), // a layout Cratify cannot read: no cue editing, the beatgrid still shows
    };
    let grid = tag.beatgrid().unwrap_or(None);
    let locked = tag.grid_locked().unwrap_or(true); // unreadable Markers2: the beatgrid is not editable
    let editable = grid.as_ref().is_some_and(|g| tag.edit_grid(&GridEdit { value: g.clone(), was: Some(g.clone()) }).is_ok());
    let mut out = Map::new();
    out.insert("cues".into(), Value::Array(cues.as_ref().into_iter().flatten().map(|(s, c)| cue_json(Some(*s), c)).collect()));
    out.insert("grid".into(), grid.as_ref().map_or(Value::Null, |g| grid_json(g)));
    out.insert("block".into(), json!(cues.is_some()));
    out.insert("gridLocked".into(), json!(locked));
    out.insert("gridEditable".into(), json!(editable));
    out.insert("shiftMs".into(), json!(serato_shift_ms(path)));
    if let Some(e) = cues_error {
        out.insert("error".into(), json!(reason(&e)));
    }
    Ok(Value::Object(out))
}

// Serato plays an MP3 that starts with a Xing / Info frame (the gapless header LAME and ffmpeg write)
// later than Apple's decoder: counted as an MPEG frame plus the decoder's 529-sample delay (1681
// samples, 38.1 ms at 44.1 kHz). M4A files measured within ±10 ms of Apple's timeline: no shift.
const MP3_DECODER_DELAY: f64 = 529.0;

fn mp3_rate(version: u8, index: u8) -> Option<f64> {
    let rates: [u32; 3] = match version {
        3 => [44100, 48000, 32000],
        2 => [22050, 24000, 16000],
        0 => [11025, 12000, 8000],
        _ => return None,
    };
    rates.get(index as usize).map(|&r| f64::from(r))
}

/// How many ms later a position in Serato (a cue, the beatgrid) is heard in Serato than the same
/// number in the app's player. 0 except for MP3s that start with a Xing / Info frame.
pub fn serato_shift_ms(path: &str) -> f64 {
    if ext_of(path) != ".mp3" {
        return 0.0;
    }
    let read = || -> Option<Vec<u8>> {
        let mut f = std::fs::File::open(path).ok()?;
        let head = read_exact_at(&mut f, 0, 10).ok()?;
        let mut start = 0u64;
        if head.starts_with(b"ID3") && head.len() == 10 {
            start = 10 + id3::syncsafe(&head[6..10]).ok()? as u64 + if head[5] & 0x10 != 0 { 10 } else { 0 };
        }
        read_exact_at(&mut f, start, 4096).ok()
    };
    let Some(data) = read() else { return 0.0 };
    let mut i = 0;
    while i + 4 <= data.len() && !(data[i] == 0xff && data[i + 1] & 0xe0 == 0xe0) {
        i += 1; // padding before the first frame
    }
    if i + 4 > data.len() {
        return 0.0;
    }
    let version = (data[i + 1] >> 3) & 3;
    let rate_index = (data[i + 2] >> 2) & 3;
    let Some(rate) = mp3_rate(version, rate_index).filter(|_| rate_index != 3 && (data[i + 1] >> 1) & 3 == 1) else { return 0.0 };
    let mono = (data[i + 3] >> 6) & 3 == 3;
    let mut side = if version == 3 { if mono { 17 } else { 32 } } else if mono { 9 } else { 17 };
    side += if data[i + 1] & 1 != 0 { 0 } else { 2 }; // protection bit 0: a 16-bit CRC follows the header
    let tag = data.get(i + 4 + side..i + 8 + side);
    if !(tag == Some(b"Xing") || tag == Some(b"Info")) {
        return 0.0;
    }
    let frame = if version == 3 { 1152.0 } else { 576.0 };
    super::spectrum::py_round((frame + MP3_DECODER_DELAY) / rate * 1000.0, 3)
}

/// Carries out a plan. Patches are checked against the file first (it must not have changed since
/// the plan was made); a rewrite goes to a temporary file next to it, which then replaces it.
pub fn write(plan: &Plan) -> Result<(), TagError> {
    let Some(pieces) = &plan.pieces else {
        let mut f = std::fs::OpenOptions::new().read(true).write(true).open(&plan.path).map_err(TagError::io)?;
        if f.metadata().map_err(TagError::io)?.len() != plan.size {
            return Err(TagError::kind("the file changed", "changed"));
        }
        for (offset, old, _) in &plan.patches {
            if &read_exact_at(&mut f, *offset, old.len())? != old {
                return Err(TagError::kind("the file changed", "changed"));
            }
        }
        for (offset, old, new) in &plan.patches {
            if new.len() != old.len() {
                return Err(TagError::new("a patch changes the length"));
            }
            f.seek(SeekFrom::Start(*offset)).map_err(TagError::io)?;
            f.write_all(new).map_err(TagError::io)?;
        }
        f.flush().map_err(TagError::io)?;
        f.sync_all().map_err(TagError::io)?;
        return Ok(());
    };
    let target = Path::new(&plan.path);
    let dir = target.parent().unwrap_or(Path::new("/"));
    let (tmp, mut out) = temp_file(dir, &ext_of(&plan.path))?;
    let result = (|| -> Result<(), TagError> {
        let mut src = open(&plan.path)?;
        for piece in pieces {
            match piece {
                Piece::Bytes(b) => out.write_all(b).map_err(TagError::io)?,
                Piece::Range(offset, length) => {
                    src.seek(SeekFrom::Start(*offset)).map_err(TagError::io)?;
                    let copied = std::io::copy(&mut Read::by_ref(&mut src).take(*length), &mut out).map_err(TagError::io)?;
                    if copied != *length {
                        return Err(TagError::kind("the file changed", "changed"));
                    }
                }
            }
        }
        out.flush().map_err(TagError::io)?;
        out.sync_all().map_err(TagError::io)?;
        if std::fs::metadata(&tmp).map_err(TagError::io)?.len() != plan.size {
            return Err(TagError::new("the rewritten file has an unexpected size"));
        }
        let perms = std::fs::metadata(&plan.path).map_err(TagError::io)?.permissions();
        std::fs::set_permissions(&tmp, perms).map_err(TagError::io)?;
        std::fs::rename(&tmp, &plan.path).map_err(TagError::io)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// A new file next to `dir`'s others, like tempfile.mkstemp(prefix=".cratify-", suffix=ext).
fn temp_file(dir: &Path, ext: &str) -> Result<(PathBuf, std::fs::File), TagError> {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    for _ in 0..100 {
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
        let path = dir.join(format!(".cratify-{}{n}{nanos:x}{ext}", std::process::id()));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(f) => return Ok((path, f)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(TagError::io(e)),
        }
    }
    Err(TagError::new("no temporary file"))
}

// ---------- many files at once (Apply to Serato) ----------

pub fn who(item: &Map<String, Value>) -> Value {
    let path = item.get("path").and_then(Value::as_str).unwrap_or("");
    let song = item.get("song").and_then(Value::as_str).filter(|s| !s.is_empty()).map_or_else(|| super::library::basename(path).to_string(), str::to_string);
    json!({ "asset": item.get("asset").cloned().unwrap_or(Value::Null), "path": path, "song": song })
}

const CUE_FIELDS: &[&str] = &["cues", "cuesWas", "trackColor", "grid", "gridWas"];

fn with_reason(item: &Map<String, Value>, reason: String) -> Value {
    let mut v = who(item);
    v["reason"] = json!(reason);
    v
}

/// Plans writing each song's fields into its file. Returns the plans and the songs whose file cannot
/// be written as planned. When only the hot cues or the beatgrid cannot be written, the genre,
/// comment and color still are (the database gets them too): such a song is planned without its cue
/// and grid edits and also listed.
pub fn plan_files(items: &[Map<String, Value>]) -> (Vec<(Map<String, Value>, Plan)>, Vec<Value>) {
    let (mut plans, mut skipped) = (Vec::new(), Vec::new());
    for item in items {
        let path = item.get("path").and_then(Value::as_str).unwrap_or("");
        let error = match plan_edit(path, &expected(item)) {
            Ok(plan) => {
                plans.push((item.clone(), plan));
                continue;
            }
            Err(e) => e,
        };
        let rest: Map<String, Value> = item.iter().filter(|(k, _)| !CUE_FIELDS.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
        if rest.len() < item.len()
            && ["genre", "comments", "color"].iter().any(|k| rest.contains_key(*k))
            && let Ok(plan) = plan_edit(path, &expected(&rest))
        {
            plans.push((rest, plan));
            skipped.push(with_reason(item, tr("fileTags.othersWritten", &[("reason", &reason(&error))])));
            continue;
        }
        skipped.push(with_reason(item, reason(&error)));
    }
    (plans, skipped)
}

/// Copies a file as an APFS clone (instant, no extra space); a plain copy on other file systems.
fn clone_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    let cloned = super::proc::run_args("/bin/cp", &[std::ffi::OsStr::new("-c"), std::ffi::OsStr::new("-p"), src.as_os_str(), dst.as_os_str()], std::time::Duration::from_secs(600)).is_ok_and(|o| o.status.success());
    if !cloned {
        std::fs::copy(src, dst)?;
        if let Ok(m) = std::fs::metadata(src)
            && let Ok(t) = m.modified()
        {
            let _ = std::fs::File::options().write(true).open(dst).and_then(|f| f.set_modified(t));
        }
    }
    if std::fs::metadata(dst)?.len() != std::fs::metadata(src)?.len() {
        return Err(std::io::Error::other(format!("copy of {} is incomplete", src.display())));
    }
    Ok(())
}

/// Clones these files into dest (a backup's files/ folder) and lists them in its manifest.
pub fn backup_files(paths: &[String], dest: &Path) -> std::io::Result<Vec<Value>> {
    std::fs::create_dir_all(dest)?;
    let mut entries = Vec::new();
    for (n, path) in paths.iter().enumerate() {
        let name = format!("{:05}{}", n + 1, ext_of(path));
        clone_file(Path::new(path), &dest.join(&name))?;
        entries.push(json!({ "path": path, "backup": name, "size": std::fs::metadata(dest.join(&name))?.len() }));
    }
    std::fs::write(dest.join(MANIFEST), super::json::dumps(&Value::Array(entries.clone()), 1))?;
    Ok(entries)
}

/// Puts files back from their clones in dest: every file of its manifest, or these entries.
/// Returns (restored paths, [{path, error}]).
pub fn restore_files(dest: &Path, entries: Option<Vec<Value>>) -> (Vec<String>, Vec<Value>) {
    let entries = match entries {
        Some(e) => e,
        None => match super::json::read(&dest.join(MANIFEST)) {
            Some(Value::Array(e)) => e,
            _ => return (Vec::new(), Vec::new()),
        },
    };
    let (mut restored, mut failed) = (Vec::new(), Vec::new());
    for e in entries {
        let path = e.get("path").and_then(Value::as_str).unwrap_or("").to_string();
        let target = PathBuf::from(&path);
        let tmp = target.with_file_name(format!(".cratify-restore-{}", target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
        let backup = dest.join(e.get("backup").and_then(Value::as_str).unwrap_or(""));
        match clone_file(&backup, &tmp).and_then(|_| std::fs::rename(&tmp, &target)) {
            Ok(()) => restored.push(path),
            Err(err) => {
                let _ = std::fs::remove_file(&tmp);
                failed.push(json!({ "path": path, "error": err.to_string() }));
            }
        }
    }
    (restored, failed)
}

/// Writes each planned file (already cloned into dest by backup_files) and reads it back. A file
/// that fails is put back from its clone. Returns (written, failed: {asset, path, song, reason}).
pub fn write_files(plans: Vec<(Map<String, Value>, Plan)>, dest: &Path) -> (Vec<(Map<String, Value>, Plan)>, Vec<Value>) {
    let manifest: Vec<Value> = match super::json::read(&dest.join(MANIFEST)) {
        Some(Value::Array(e)) => e,
        _ => Vec::new(),
    };
    let (mut written, mut failed) = (Vec::new(), Vec::new());
    for (item, plan) in plans {
        let checked = (|| -> Result<(), TagError> {
            write(&plan)?;
            let (genre, comment, color) = read_tags(&plan.path)?;
            let want = expected(&item);
            let (mut cues, mut grid) = (BTreeMap::new(), None);
            if want.cues.is_some() || want.grid.is_some() {
                let tag = read_tag(&plan.path)?;
                cues = tag.cues()?.unwrap_or_default();
                grid = tag.beatgrid()?;
            }
            let size = std::fs::metadata(&plan.path).map_err(TagError::io)?.len();
            let wrong = size != plan.size
                || want.genre.as_ref().is_some_and(|g| genre != py_strip(g))
                || want.comment.as_ref().is_some_and(|c| &comment != c)
                || want.color.is_some_and(|c| !plan.warnings.contains(&"noSeratoData") && color != Some(c))
                || want.cues.as_ref().is_some_and(|c| c.edits.iter().any(|(s, cue)| !serato::same_cue(cues.get(s), cue.as_ref())))
                || want.grid.as_ref().is_some_and(|g| !serato::same_grid(grid.as_deref(), Some(&g.value)));
            if wrong { Err(TagError::new("the file does not read back as written")) } else { Ok(()) }
        })();
        match checked {
            Ok(()) => written.push((item, plan)),
            Err(e) => {
                let entry: Vec<Value> = manifest.iter().filter(|m| m.get("path").and_then(Value::as_str) == Some(plan.path.as_str())).cloned().collect();
                restore_files(dest, Some(entry));
                let why = if e.kind == "cannotRead" { tr("fileTags.cannotRead", &[("error", &e.param)]) } else { reason(&e) };
                failed.push(with_reason(&item, why));
            }
        }
    }
    (written, failed)
}
