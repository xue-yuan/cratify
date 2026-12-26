//! The user's crates and local songs, read out of the snapshot (never the live database).

use crate::i18n::t;
use indexmap::{IndexMap, IndexSet};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::Path;

const LIBRARY_SPACE: &str = "Serato Library";
const CRATE_TYPE: i64 = 1;
pub const AUDIO_EXTENSIONS: &[&str] = &["mp3", "m4a", "aac", "mp4", "wav", "aif", "aiff", "flac", "ogg", "alac"];

/// Whether a file name has one of the audio extensions (any case).
pub fn is_audio_name(name: &str) -> bool {
    ext_lower(name).is_some_and(|e| AUDIO_EXTENSIONS.contains(&e.as_str()))
}

/// The extension without its dot, lower case (Python's os.path.splitext: a leading dot is not one).
pub fn ext_lower(name: &str) -> Option<String> {
    let base = name.rsplit('/').next().unwrap_or(name);
    let stem_start = base.len() - base.trim_start_matches('.').len();
    let dot = base[stem_start..].rfind('.')? + stem_start;
    Some(base[dot + 1..].to_lowercase())
}

/// Opens the snapshot read-only, without any locking or journal (it is a private copy).
pub fn open_snapshot(snapshot: &Path) -> rusqlite::Result<Connection> {
    let escaped: String = snapshot.to_string_lossy().chars().map(|c| match c {
        '%' => "%25".to_string(),
        '?' => "%3f".to_string(),
        '#' => "%23".to_string(),
        c => c.to_string(),
    }).collect();
    Connection::open_with_flags(format!("file:{escaped}?mode=ro&immutable=1"), OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX)
}

/// Python's str.casefold() for the letters file names use (to_lowercase, plus the folds where it
/// differs: ß → ss, final sigma → σ, Latin ligatures).
pub fn casefold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.to_lowercase().chars() {
        match c {
            'ß' | 'ẞ' => out.push_str("ss"),
            'ς' => out.push('σ'),
            'ﬀ' => out.push_str("ff"),
            'ﬁ' => out.push_str("fi"),
            'ﬂ' => out.push_str("fl"),
            'ﬃ' => out.push_str("ffi"),
            'ﬄ' => out.push_str("ffl"),
            'ﬅ' | 'ﬆ' => out.push_str("st"),
            c => out.push(c),
        }
    }
    out
}

/// The same file on macOS regardless of Unicode normalisation or letter case.
pub fn path_key(p: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    casefold(&p.nfc().collect::<String>())
}

/// os.path.join(a, b) for two path parts.
pub fn path_join(a: &str, b: &str) -> String {
    if b.starts_with('/') {
        b.to_string()
    } else if a.is_empty() || a.ends_with('/') {
        format!("{a}{b}")
    } else {
        format!("{a}/{b}")
    }
}

pub fn basename(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

/// os.path.dirname.
pub fn dirname(p: &str) -> String {
    match p.rfind('/') {
        None => String::new(),
        Some(i) => {
            let head = &p[..=i];
            let trimmed = head.trim_end_matches('/');
            if trimmed.is_empty() { head.to_string() } else { trimmed.to_string() }
        }
    }
}

/// A column value as Python's sqlite3 gives it, compact (an int, a float, text or None).
#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Null,
    Int(i64),
    Real(f64),
    Text(Box<str>),
}

impl Cell {
    pub fn of(v: ValueRef<'_>) -> Cell {
        match v {
            ValueRef::Null => Cell::Null,
            ValueRef::Integer(i) => Cell::Int(i),
            ValueRef::Real(f) => Cell::Real(f),
            ValueRef::Text(t) | ValueRef::Blob(t) => Cell::Text(String::from_utf8_lossy(t).into()),
        }
    }

    pub fn json(&self) -> Value {
        match self {
            Cell::Null => Value::Null,
            Cell::Int(i) => json!(i),
            Cell::Real(f) => json!(f),
            Cell::Text(t) => Value::String(t.to_string()),
        }
    }

    /// Python's truthiness (None, 0, 0.0 and "" are false).
    fn truthy(&self) -> bool {
        match self {
            Cell::Null => false,
            Cell::Int(i) => *i != 0,
            Cell::Real(f) => *f != 0.0,
            Cell::Text(t) => !t.is_empty(),
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Cell::Text(t) => Some(t),
            _ => None,
        }
    }
}

/// The fields of a song after id and path, in the order the app gets them.
const TRACK_KEYS: [&str; 21] = ["fileName", "format", "size", "bitRate", "sampleRate", "title", "artist", "remixer", "album", "genre", "key", "bpm", "lengthMs", "addedAt", "comments", "grouping", "label", "color", "year", "plays", "lastPlayed"];
const FILE_NAME: usize = 0;
const CRATE_KEYS: [&str; 5] = ["parent", "name", "order", "color", "addedAt"];

/// A song of the Serato Library.
pub struct Track {
    pub id: i64,
    pub path: Box<str>,
    pub exists: bool,
    fields: [Cell; 21],
}

impl Track {
    pub fn file_name(&self) -> &str {
        self.fields[FILE_NAME].as_str().unwrap_or("")
    }

    fn json(&self) -> Value {
        let mut m = Map::new();
        m.insert("id".into(), json!(self.id));
        m.insert("path".into(), json!(self.path.as_ref()));
        for (k, c) in TRACK_KEYS.iter().zip(&self.fields) {
            m.insert((*k).into(), c.json());
        }
        m.insert("exists".into(), json!(self.exists));
        Value::Object(m)
    }
}

/// The library read from the snapshot: crates, songs and crate memberships.
pub struct Library {
    root_id: Cell,
    crates: Vec<(i64, [Cell; 5])>,
    pub tracks: Vec<Track>,
    memberships: Vec<(i64, Cell)>,
    /// song id -> its place in `tracks`
    by_id: HashMap<i64, usize>,
}

impl Library {
    /// The file of a library song.
    pub fn path_of(&self, id: i64) -> Option<&str> {
        self.by_id.get(&id).map(|&i| self.tracks[i].path.as_ref())
    }

    /// Whether some library song uses this file.
    pub fn has_path(&self, path: &str) -> bool {
        self.tracks.iter().any(|t| t.path.as_ref() == path)
    }

    /// The files of the library's songs (only those that exist, or all).
    pub fn paths(&self, existing_only: bool) -> Vec<String> {
        self.tracks.iter().filter(|t| !existing_only || t.exists).map(|t| t.path.to_string()).collect()
    }

    /// {rootId, crates, tracks, memberships} as the app gets it.
    pub fn to_json(&self) -> Map<String, Value> {
        let crates = self.crates.iter().map(|(id, cells)| {
            let mut m = Map::new();
            m.insert("id".into(), json!(id));
            for (k, c) in CRATE_KEYS.iter().zip(cells) {
                m.insert((*k).into(), c.json());
            }
            Value::Object(m)
        });
        let mut out = Map::new();
        out.insert("rootId".into(), self.root_id.json());
        out.insert("crates".into(), Value::Array(crates.collect()));
        out.insert("tracks".into(), Value::Array(self.tracks.iter().map(Track::json).collect()));
        out.insert("memberships".into(), Value::Array(self.memberships.iter().map(|(c, a)| json!([c, a.json()])).collect()));
        out
    }
}

pub fn load(snapshot: &Path) -> Result<Library, String> {
    let con = open_snapshot(snapshot).map_err(|e| e.to_string())?;
    read(&con).map_err(|e| e.to_string())?.ok_or_else(|| t("snapshot.noLibrary"))
}

fn read(con: &Connection) -> rusqlite::Result<Option<Library>> {
    let Some(space_id): Option<i64> = con.query_row("SELECT id FROM space WHERE name = ?", [LIBRARY_SPACE], |r| r.get(0)).ok() else {
        return Ok(None);
    };
    let root: rusqlite::types::Value = con.query_row("SELECT id FROM container WHERE space_id = ? AND type = 0", [space_id], |r| r.get(0))?;
    let root_id = Cell::of(ValueRef::from(&root));

    let mut locations: HashMap<i64, String> = HashMap::new();
    {
        let mut st = con.prepare("SELECT id, path FROM location")?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let path: Option<String> = r.get(1)?;
            locations.insert(r.get(0)?, path.filter(|p| !p.is_empty()).unwrap_or_else(|| "/".into()));
        }
    }

    let mut crates = Vec::new();
    let mut crate_ids: IndexSet<i64> = IndexSet::new();
    {
        let mut st = con.prepare(
            "SELECT c.id, c.parent_id, c.name, c.list_order, c.color, c.time_added FROM container c WHERE c.space_id = ? AND c.type = ? \
             AND c.id NOT IN (SELECT container_id FROM smart_crate_rules) ORDER BY c.parent_id, c.list_order, c.id",
        )?;
        let mut rows = st.query([space_id, CRATE_TYPE])?;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            crate_ids.insert(id);
            crates.push((id, [Cell::of(r.get_ref(1)?), Cell::of(r.get_ref(2)?), Cell::of(r.get_ref(3)?), Cell::of(r.get_ref(4)?), Cell::of(r.get_ref(5)?)]));
        }
    }

    let mut plays: HashMap<i64, (Cell, Cell)> = HashMap::new();
    {
        let mut st = con.prepare("SELECT asset_id, COUNT(*) AS n, MAX(start_time) AS last FROM history_entry WHERE played = 1 AND asset_id > 0 GROUP BY asset_id")?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            plays.insert(r.get(0)?, (Cell::of(r.get_ref(1)?), Cell::of(r.get_ref(2)?)));
        }
    }

    let mut tracks = Vec::new();
    {
        let mut st = con.prepare("SELECT a.* FROM asset a JOIN space_asset sa ON sa.asset_id = a.id WHERE sa.space_id = ?")?;
        let names: Vec<String> = st.column_names().into_iter().map(str::to_string).collect();
        let at = |k: &str| names.iter().position(|n| n == k);
        let cols: Vec<Option<usize>> = ["id", "location_id", "portable_id", "file_name", "format", "file_size", "file_bit_rate", "file_sample_rate", "name", "artist", "remixer", "album", "genre", "key", "bpm", "length_ms", "length_sec", "time_added", "comments", "grouping", "label", "color", "year"]
            .iter()
            .map(|k| at(k))
            .collect();
        let mut rows = st.query([space_id])?;
        while let Some(r) = rows.next()? {
            let col = |k: usize| -> rusqlite::Result<Cell> { cols[k].map_or(Ok(Cell::Null), |i| r.get_ref(i).map(Cell::of)) };
            let id = match col(0)? {
                Cell::Int(i) => i,
                _ => 0,
            };
            let location = match col(1)? {
                Cell::Int(l) => locations.get(&l).map_or("/", String::as_str),
                _ => "/",
            };
            let path = path_join(location, col(2)?.as_str().unwrap_or(""));
            let file_name = match col(3)? {
                c if c.truthy() => c,
                _ => Cell::Text(basename(&path).into()),
            };
            let length = match col(15)? {
                c if c.truthy() => c,
                _ => match col(16)? {
                    Cell::Int(n) if n != 0 => Cell::Int(n * 1000),
                    Cell::Real(f) if f != 0.0 => Cell::Real(f * 1000.0),
                    _ => Cell::Null,
                },
            };
            let (n_plays, last_play) = plays.get(&id).cloned().unwrap_or((Cell::Int(0), Cell::Null));
            let exists = Path::new(&path).exists();
            let fields = [
                file_name, col(4)?, col(5)?, col(6)?, col(7)?, col(8)?, col(9)?, col(10)?, col(11)?, col(12)?, col(13)?, col(14)?, length, col(17)?, col(18)?, col(19)?, col(20)?, col(21)?, col(22)?, n_plays, last_play,
            ];
            tracks.push(Track { id, path: path.into(), exists, fields });
        }
    }

    let mut memberships = Vec::new();
    {
        let mut st = con.prepare(
            "SELECT lc.container_id, ca.asset_id FROM container_asset ca JOIN location_container lc ON lc.id = ca.location_container_id \
             ORDER BY lc.container_id, ca.list_order",
        )?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let cid: Option<i64> = r.get(0)?;
            if let Some(c) = cid.filter(|c| crate_ids.contains(c)) {
                memberships.push((c, Cell::of(r.get_ref(1)?)));
            }
        }
    }
    let by_id = tracks.iter().enumerate().map(|(i, t)| (t.id, i)).collect();
    Ok(Some(Library { root_id, crates, tracks, memberships, by_id }))
}

/// Audio files under `roots`, by lower-cased file name, for relocating missing songs:
/// name -> [{path, size, modifiedAt}].
pub fn scan_audio_files(roots: &[std::path::PathBuf]) -> IndexMap<String, Vec<Value>> {
    let mut index: IndexMap<String, Vec<Value>> = IndexMap::new();
    for root in roots {
        if !root.is_dir() {
            continue;
        }
        super::walk::walk(root, &mut |dirpath, dirnames, filenames| {
            dirnames.retain(|d| !d.starts_with('.') && d != "_Serato_");
            for name in filenames.iter() {
                if !is_audio_name(name) {
                    continue;
                }
                let full = path_join(dirpath, name);
                let Ok(m) = std::fs::metadata(&full) else { continue };
                let modified = super::snapshot::mtime_ns(&m).div_euclid(1_000_000_000) as i64;
                index.entry(name.to_lowercase()).or_default().push(json!({"path": full, "size": m.len(), "modifiedAt": modified}));
            }
        });
    }
    index
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_helpers_match_python() {
        assert_eq!(path_join("/", "Users/a.mp3"), "/Users/a.mp3");
        assert_eq!(path_join("/Volumes/X", "Music/a.mp3"), "/Volumes/X/Music/a.mp3");
        assert_eq!(path_join("/x", "/abs"), "/abs");
        assert_eq!(dirname("/Users/a/b.mp3"), "/Users/a");
        assert_eq!(dirname("/b.mp3"), "/");
        assert_eq!(dirname("b.mp3"), "");
        assert_eq!(ext_lower("A.MP3").as_deref(), Some("mp3"));
        assert_eq!(ext_lower(".hidden"), None);
        assert_eq!(ext_lower("..x.wav").as_deref(), Some("wav"));
        assert_eq!(ext_lower("noext"), None);
        assert!(is_audio_name("x.Aiff") && !is_audio_name("x.txt"));
        assert_eq!(casefold("Straße ΣΑΣ ﬁ"), "strasse σασ fi"); // "Straße ΣΑΣ ﬁ".casefold()
    }
}
