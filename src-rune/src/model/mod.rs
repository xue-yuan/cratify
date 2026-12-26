//! The library model, from the web front end's model.js: the Serato snapshot (base) and the staged
//! plan of changes, the library as it will be after Apply (`apply::Eff`), and the analysis the views
//! use. Pure data: no UI, so the shared plan cases test it (tests/cases/plan_cases.json).

pub mod analysis;
pub mod apply;
pub mod folder_report;
pub mod grid;
pub mod plan_summary;
pub mod plan_text;
pub mod sort_sources;
pub mod quality;
#[cfg(test)]
mod cues_tests;
#[cfg(test)]
mod grid_tests;
#[cfg(test)]
mod plan_text_tests;
#[cfg(test)]
mod sort_sources_tests;
#[cfg(test)]
mod tests;

use crate::i18n::t;
use indexmap::IndexMap;
use serde_json::Value;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use unicode_normalization::UnicodeNormalization;

pub use apply::{Eff, apply_plan};

/// A crate's id: Serato's number, or "new-…" for a crate the plan creates.
#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum Id {
    Num(i64),
    New(Arc<str>),
}

impl Id {
    /// From JSON: a number, a string of digits (a number too), or another string.
    pub fn from_value(v: &Value) -> Option<Id> {
        match v {
            Value::Number(n) => n.as_i64().map(Id::Num),
            Value::String(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => s.parse().ok().map(Id::Num),
            Value::String(s) => Some(Id::New(s.as_str().into())),
            _ => None,
        }
    }

    pub fn to_value(&self) -> Value {
        match self {
            Id::Num(n) => Value::from(*n),
            Id::New(s) => Value::from(s.as_ref()),
        }
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Id::Num(n) => write!(f, "{n}"),
            Id::New(s) => f.write_str(s),
        }
    }
}

/// A song in the Serato snapshot.
#[derive(Clone, Debug, Default)]
pub struct Track {
    pub id: i64,
    pub path: String,
    pub file_name: String,
    pub format: String,
    pub size: f64,
    pub bit_rate: f64,
    pub sample_rate: f64,
    pub title: String,
    pub artist: String,
    pub remixer: String,
    pub album: String,
    pub genre: String,
    pub key: String,
    pub bpm: Option<f64>,
    pub length_ms: f64,
    pub added_at: i64,
    pub comments: String,
    pub grouping: String,
    pub label: String,
    pub color: Option<u32>,
    pub year: String,
    pub plays: i64,
    pub last_played: Option<i64>,
    pub exists: bool,
}

fn s(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn f(v: &Value, k: &str) -> f64 {
    v.get(k).and_then(Value::as_f64).unwrap_or(0.0)
}

impl Track {
    pub fn from_value(v: &Value) -> Option<Track> {
        Some(Track {
            id: v.get("id")?.as_i64()?,
            path: s(v, "path"),
            file_name: s(v, "fileName"),
            format: s(v, "format"),
            size: f(v, "size"),
            bit_rate: f(v, "bitRate"),
            sample_rate: f(v, "sampleRate"),
            title: s(v, "title"),
            artist: s(v, "artist"),
            remixer: s(v, "remixer"),
            album: s(v, "album"),
            genre: s(v, "genre"),
            key: s(v, "key"),
            bpm: v.get("bpm").and_then(Value::as_f64).filter(|b| *b > 0.0),
            length_ms: f(v, "lengthMs"),
            added_at: v.get("addedAt").and_then(Value::as_i64).unwrap_or(0),
            comments: s(v, "comments"),
            grouping: s(v, "grouping"),
            label: s(v, "label"),
            color: v.get("color").and_then(Value::as_u64).map(|c| c as u32),
            year: s(v, "year"),
            plays: v.get("plays").and_then(Value::as_i64).unwrap_or(0),
            last_played: v.get("lastPlayed").and_then(Value::as_i64),
            exists: v.get("exists").and_then(Value::as_bool).unwrap_or(true),
        })
    }

    /// The title, or the file name when there is none.
    pub fn name(&self) -> &str {
        if self.title.is_empty() { &self.file_name } else { &self.title }
    }

    /// genre / comments by Serato's column name.
    pub fn tag(&self, field: &str) -> &str {
        match field {
            "genre" => &self.genre,
            "comments" => &self.comments,
            _ => "",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Status {
    pub created: bool,
    pub merged: bool,
    pub reordered: bool,
    pub original_name: Option<String>,
    pub original_parent: Option<Id>,
}

#[derive(Clone, Debug)]
pub struct CrateRec {
    pub id: Id,
    pub parent: Id,
    pub name: String,
    pub order: f64,
    pub color: Option<i64>,
    pub added_at: Option<i64>,
    pub status: Status,
}

/// The Serato snapshot, indexed.
pub struct Base {
    pub root_id: Id,
    pub tracks: IndexMap<i64, Track>,
    pub crates: IndexMap<Id, CrateRec>,
    pub members: IndexMap<Id, Vec<i64>>,
    pub base_crates_of: HashMap<i64, Vec<Id>>,
    pub snapshot: Value,
    pub read_only: bool,
}

pub fn build_base(lib: &Value) -> Base {
    let root_id = lib.get("rootId").and_then(Id::from_value).unwrap_or(Id::Num(0));
    let tracks: IndexMap<i64, Track> = lib
        .get("tracks")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Track::from_value).map(|t| (t.id, t)).collect())
        .unwrap_or_default();
    let mut crates = IndexMap::new();
    for c in lib.get("crates").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]) {
        let (Some(id), Some(parent)) = (c.get("id").and_then(Id::from_value), c.get("parent").and_then(Id::from_value)) else { continue };
        crates.insert(
            id.clone(),
            CrateRec {
                id,
                parent,
                name: s(c, "name"),
                order: f(c, "order"),
                color: c.get("color").and_then(Value::as_i64),
                added_at: c.get("addedAt").and_then(Value::as_i64),
                status: Status::default(),
            },
        );
    }
    let mut members: IndexMap<Id, Vec<i64>> = crates.keys().map(|id| (id.clone(), Vec::new())).collect();
    for pair in lib.get("memberships").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]) {
        let (Some(c), Some(a)) = (pair.get(0).and_then(Id::from_value), pair.get(1).and_then(Value::as_i64)) else { continue };
        if let Some(list) = members.get_mut(&c) {
            list.push(a);
        }
    }
    let mut base_crates_of: HashMap<i64, Vec<Id>> = HashMap::new();
    for (c, list) in &members {
        for a in list {
            base_crates_of.entry(*a).or_default().push(c.clone());
        }
    }
    Base {
        root_id,
        tracks,
        crates,
        members,
        base_crates_of,
        snapshot: lib.get("snapshot").cloned().unwrap_or(Value::Null),
        read_only: lib.get("readOnly").and_then(Value::as_bool).unwrap_or(false),
    }
}

/// Whether two crate names are the same at one level, as the web version compares them
/// (localeCompare at accent sensitivity): case and width (full-width letters) do not matter, nor how
/// an accented letter is written (one code point or two); accents do.
pub fn same_name(a: &str, b: &str) -> bool {
    a == b || a.nfkc().collect::<String>().to_lowercase() == b.nfkc().collect::<String>().to_lowercase()
}

/// A file on another drive than the Mac's own: Apply to Serato only writes the local drive's library.
pub fn on_other_drive(path: &str) -> bool {
    path.starts_with("/Volumes/")
}

/// Plan ops Apply to Serato can write (serato_crates/apply.py).
pub const APPLY_SUPPORTED: [&str; 14] = [
    "createCrate",
    "renameCrate",
    "moveCrate",
    "deleteCrate",
    "mergeCrate",
    "add",
    "remove",
    "relocate",
    "removeTrack",
    "importTrack",
    "setTag",
    "setColor",
    "setCue",
    "setGrid",
];

/// Between the crates of a path shown to people ("Open Format › Dance / Bass").
pub const PATH_SEP: &str = " › ";

/// A typed "Parent / Name" or "Parent › Name" split into its crate names.
pub fn split_typed_path(s: &str) -> Vec<String> {
    s.split(['/', '›']).map(str::trim).filter(|x| !x.is_empty()).map(str::to_string).collect()
}

// ---------- paths ----------

/// A path as Cratify compares files: NFC, lowercase.
pub fn path_key(p: &str) -> String {
    p.nfc().collect::<String>().to_lowercase()
}

pub fn dir_of(p: &str) -> &str {
    p.rfind('/').map_or("", |i| &p[..i])
}

pub fn base_name(p: &str) -> &str {
    p.rfind('/').map_or(p, |i| &p[i + 1..])
}

// ---------- text normalisation ----------

/// Text as searches and matching compare it: NFKC, lowercase, without a file extension or
/// "(Original Mix)", runs of anything but letters and digits as one space.
pub fn norm(s: &str) -> String {
    let mut x: String = s.nfkc().collect::<String>().to_lowercase();
    for ext in [".mp3", ".wav", ".m4a", ".aiff", ".aif", ".flac", ".mp4"] {
        if x.ends_with(ext) {
            x.truncate(x.len() - ext.len());
            break;
        }
    }
    let x = strip_original_mix(&x);
    let mut out = String::with_capacity(x.len());
    let mut gap = false;
    for ch in x.chars() {
        if ch.is_alphanumeric() {
            if gap && !out.is_empty() {
                out.push(' ');
            }
            gap = false;
            out.push(ch);
        } else {
            gap = true;
        }
    }
    out
}

/// "( original mix )" or "[original]" → a space.
fn strip_original_mix(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find(['(', '[']) {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let inner = after.trim_start();
        let matched = ["original mix", "original"].iter().find_map(|w| {
            let tail = inner.strip_prefix(w)?.trim_start();
            tail.strip_prefix([')', ']'])
        });
        match matched {
            Some(tail) => {
                out.push(' ');
                rest = tail;
            }
            None => {
                out.push_str(&rest[i..i + 1]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

// ---------- track colours (setColor) ----------

/// Serato's track colour picker, in its order: the stored value and its name.
pub const PALETTE: [(u32, &str); 19] = [
    (0xff99ff, "colors.magenta"),
    (0xff99dd, "colors.pink"),
    (0xff99bb, "colors.rose"),
    (0xff9999, "colors.red"),
    (0xffbb99, "colors.coral"),
    (0xffdd99, "colors.orange"),
    (0xffff99, "colors.yellow"),
    (0xddff99, "colors.lime"),
    (0xbbff99, "colors.chartreuse"),
    (0x99ff99, "colors.green"),
    (0x99ffbb, "colors.spring"),
    (0x99ffdd, "colors.mint"),
    (0x99ffff, "colors.cyan"),
    (0x99ddff, "colors.sky"),
    (0x99bbff, "colors.azure"),
    (0x9999ff, "colors.blue"),
    (0xbb99ff, "colors.violet"),
    (0xdd99ff, "colors.purple"),
    (0xbbbbbb, "colors.grey"),
];

/// What Apply accepts: the picker, and white.
pub fn settable_color(v: u32) -> bool {
    v == 0xffffff || PALETTE.iter().any(|(c, _)| *c == v)
}

/// A colour as Cratify compares it: None for none (and for white, which Serato shows as none).
pub fn color_key(v: Option<u32>) -> Option<u32> {
    v.filter(|c| *c != 0xffffff)
}

/// "Red", "No color", or "#00FFFF" for a colour the picker does not have.
pub fn color_label(v: Option<u32>) -> String {
    match color_key(v) {
        None => t("colors.none"),
        Some(k) => match PALETTE.iter().find(|(c, _)| *c == k) {
            Some((_, name)) => t(name),
            None => format!("#{k:06X}"),
        },
    }
}

/// The place of a colour in the picker (no colour last).
pub fn color_rank(v: Option<u32>) -> usize {
    match color_key(v) {
        None => 1000,
        Some(k) => PALETTE.iter().position(|(c, _)| *c == k).unwrap_or(999),
    }
}

// ---------- genre and comment (setTag) ----------

pub const TAG_FIELDS: [&str; 2] = ["genre", "comments"];
pub const TAG_MAX: usize = 1000;

/// A genre or comment as it is written to Serato: one line, trimmed.
pub fn clean_tag(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut ws = false;
    for ch in value.chars() {
        if matches!(ch, '\r' | '\n' | '\t' | '\u{b}' | '\u{c}') {
            ws = true;
        } else {
            if ws {
                out.push(' ');
                ws = false;
            }
            out.push(ch);
        }
    }
    if ws {
        out.push(' ');
    }
    out.trim().to_string()
}

/// JSON value as the text a tag op holds (null → "").
pub fn value_text(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

// ---------- hot cues (setCue) ----------

pub const CUE_SLOTS: usize = 8;
pub const CUE_NAME_MAX: usize = 64;
pub const CUE_MS_MAX: i64 = (1 << 24) - 1;

/// Serato's hot cue colours with a name, around the wheel from red.
pub const CUE_COLORS: [(u32, &str); 18] = [
    (0xcc0000, "colors.red"),
    (0xcc4400, "colors.coral"),
    (0xcc8800, "colors.orange"),
    (0xcccc00, "colors.yellow"),
    (0x88cc00, "colors.lime"),
    (0x44cc00, "colors.chartreuse"),
    (0x00cc00, "colors.green"),
    (0x00cc44, "colors.spring"),
    (0x00cc88, "colors.mint"),
    (0x00cccc, "colors.cyan"),
    (0x0088cc, "colors.sky"),
    (0x0044cc, "colors.azure"),
    (0x0000cc, "colors.blue"),
    (0x4400cc, "colors.violet"),
    (0x8800cc, "colors.purple"),
    (0xcc00cc, "colors.magenta"),
    (0xcc0088, "colors.pink"),
    (0xcc0044, "colors.rose"),
];

/// The colour Serato gives a new hot cue in each slot.
pub const CUE_DEFAULT_COLORS: [u32; 8] = [0xcc0000, 0xcc8800, 0x0000cc, 0xcccc00, 0x00cc00, 0xcc00cc, 0x00cccc, 0x8800cc];

pub fn cue_color_label(v: u32) -> String {
    match CUE_COLORS.iter().find(|(c, _)| *c == v) {
        Some((_, name)) => t(name),
        None => format!("#{v:06X}"),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cue {
    pub ms: i64,
    pub color: u32,
    pub name: String,
}

impl Cue {
    pub fn to_value(&self) -> Value {
        serde_json::json!({ "ms": self.ms, "color": self.color, "name": self.name })
    }
}

fn as_int(v: Option<&Value>) -> Option<i64> {
    let v = v?;
    if let Some(i) = v.as_i64() {
        return Some(i);
    }
    let f = v.as_f64()?;
    (f.fract() == 0.0 && f.abs() < 9e15).then_some(f as i64)
}

/// A cue as Apply writes it, or None when it is not one (clean_cue in apply.py).
pub fn clean_cue(v: &Value) -> Option<Cue> {
    let ms = as_int(v.get("ms"))?;
    let color = as_int(v.get("color"))?;
    if !(0..=CUE_MS_MAX).contains(&ms) || !(0..=0xffffff).contains(&color) {
        return None;
    }
    let raw = value_text(v.get("name"));
    let mut name = String::new();
    let mut ctl = false;
    for ch in raw.chars() {
        if ch.is_control() {
            ctl = true;
        } else {
            if ctl {
                name.push(' ');
                ctl = false;
            }
            name.push(ch);
        }
    }
    if ctl {
        name.push(' ');
    }
    let name = name.trim().to_string();
    (name.chars().count() <= CUE_NAME_MAX).then_some(Cue { ms, color: color as u32, name })
}

/// "1:23.4"
pub fn cue_time(ms: i64) -> String {
    let tenths = (ms as f64 / 100.0).round() as i64;
    let s = tenths / 10;
    format!("{}:{:02}.{}", s / 60, s % 60, tenths % 10)
}

/// A cue read from a song's file (api.cues): its slot and value.
#[derive(Clone, Debug)]
pub struct FileCue {
    pub slot: usize,
    pub cue: Cue,
}

/// The plan's changes after an apply: what Apply does not support stays, and so do the hot cue and
/// beatgrid edits of songs whose file was not written.
pub fn changes_after_apply(changes: &[Value], not_written: &[i64]) -> Vec<Value> {
    let keep = |o: &Value| {
        let ty = o.get("type").and_then(Value::as_str).unwrap_or("");
        let asset = o.get("asset").and_then(Value::as_i64);
        !APPLY_SUPPORTED.contains(&ty) || ((ty == "setCue" || ty == "setGrid") && asset.is_some_and(|a| not_written.contains(&a)))
    };
    changes
        .iter()
        .filter_map(|ch| {
            let ops: Vec<Value> = ch.get("ops")?.as_array()?.iter().filter(|o| keep(o)).cloned().collect();
            if ops.is_empty() {
                return None;
            }
            let mut ch = ch.clone();
            ch["ops"] = Value::Array(ops);
            Some(ch)
        })
        .collect()
}
