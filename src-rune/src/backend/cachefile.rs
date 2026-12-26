//! audio_info.json and spectrum.json in memory: each file's [size, mtime, …result] kept compact
//! (afinfo's four values as a small struct, the band levels as floats) instead of as JSON values.
//! Read entry by entry (no JSON tree of the whole file) and written back in the Python layout. An
//! entry in any other shape is kept exactly as it was read.

use serde::de::{self, Deserializer, MapAccess, Visitor};
use serde::ser::{SerializeMap, SerializeSeq, Serializer};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use indexmap::IndexMap;

/// One file's cached result.
#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    /// Whole-number size and mtime, and a result in a known shape.
    Typed { size: u64, mtime: i64, result: Res },
    /// Anything else, as it was read.
    Raw(Box<[Value]>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Res {
    /// afinfo: [codec, bitsPerSecond, sampleRate, bitDepth].
    Audio { codec: Box<str>, bps: Option<i64>, rate: Option<i64>, bits: Option<i64> },
    /// The transcode check's band levels (empty: the file could not be decoded).
    Levels(Box<[f64]>),
}

fn whole(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) if !n.is_f64() => n.as_i64(),
        _ => None,
    }
}

fn int_or_null(v: &Value) -> Option<Option<i64>> {
    match v {
        Value::Null => Some(None),
        other => whole(other).map(Some),
    }
}

impl Entry {
    /// The entry for a list as read (or as probed): typed when it has a known shape.
    pub fn from_values(v: Vec<Value>) -> Entry {
        let typed = (|| {
            let size = match v.first()? {
                Value::Number(n) if !n.is_f64() => n.as_u64()?,
                _ => return None,
            };
            let mtime = whole(v.get(1)?)?;
            let rest = &v[2..];
            let result = if let [Value::String(codec), bps, rate, bits] = rest {
                Res::Audio { codec: codec.as_str().into(), bps: int_or_null(bps)?, rate: int_or_null(rate)?, bits: int_or_null(bits)? }
            } else if rest.iter().all(|x| matches!(x, Value::Number(n) if n.is_f64())) {
                Res::Levels(rest.iter().filter_map(Value::as_f64).collect())
            } else {
                return None;
            };
            Some(Entry::Typed { size, mtime, result })
        })();
        typed.unwrap_or_else(|| Entry::Raw(v.into_boxed_slice()))
    }

    pub fn size(&self) -> Option<u64> {
        match self {
            Entry::Typed { size, .. } => Some(*size),
            Entry::Raw(v) => v.first().and_then(Value::as_u64),
        }
    }

    pub fn mtime(&self) -> Option<i64> {
        match self {
            Entry::Typed { mtime, .. } => Some(*mtime),
            Entry::Raw(v) => v.get(1).and_then(Value::as_i64),
        }
    }

    /// How many values the list has (size and mtime included).
    pub fn len(&self) -> usize {
        match self {
            Entry::Typed { result: Res::Audio { .. }, .. } => 6,
            Entry::Typed { result: Res::Levels(l), .. } => 2 + l.len(),
            Entry::Raw(v) => v.len(),
        }
    }

    /// Python's cache[path][0:2] = [size, mtime] (the file changed, its content did not).
    pub fn set_stamp(&mut self, new_size: u64, new_mtime: i64) {
        match self {
            Entry::Typed { size, mtime, .. } => {
                *size = new_size;
                *mtime = new_mtime;
            }
            Entry::Raw(v) => {
                let mut list = v.to_vec();
                if list.len() >= 2 {
                    list[0] = Value::from(new_size);
                    list[1] = Value::from(new_mtime);
                }
                *self = Entry::from_values(list);
            }
        }
    }

    /// The numbers after size and mtime (the band levels).
    pub fn levels(&self) -> Vec<f64> {
        match self {
            Entry::Typed { result: Res::Levels(l), .. } => l.to_vec(),
            Entry::Typed { result: Res::Audio { .. }, .. } => Vec::new(),
            Entry::Raw(v) => v.get(2..).unwrap_or(&[]).iter().filter_map(Value::as_f64).collect(),
        }
    }

    /// The values after size and mtime, as JSON (cache[path][2:]).
    pub fn result_json(&self) -> Vec<Value> {
        match self {
            Entry::Typed { result: Res::Audio { codec, bps, rate, bits }, .. } => vec![Value::from(codec.as_ref()), Value::from(*bps), Value::from(*rate), Value::from(*bits)],
            Entry::Typed { result: Res::Levels(l), .. } => l.iter().map(|&x| Value::from(x)).collect(),
            Entry::Raw(v) => v.get(2..).unwrap_or(&[]).to_vec(),
        }
    }
}

impl Serialize for Entry {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Entry::Raw(v) => v.serialize(s),
            Entry::Typed { size, mtime, result } => {
                let mut seq = s.serialize_seq(Some(self.len()))?;
                seq.serialize_element(size)?;
                seq.serialize_element(mtime)?;
                match result {
                    Res::Audio { codec, bps, rate, bits } => {
                        seq.serialize_element(codec.as_ref())?;
                        seq.serialize_element(bps)?;
                        seq.serialize_element(rate)?;
                        seq.serialize_element(bits)?;
                    }
                    Res::Levels(l) => {
                        for x in l.iter() {
                            seq.serialize_element(x)?;
                        }
                    }
                }
                seq.end()
            }
        }
    }
}

/// A cache file as read: version, files, and (spectrum.json) prints and lastRun.
#[derive(Default)]
pub struct Stored {
    pub version: Option<i64>,
    pub files: IndexMap<String, Entry>,
    /// path -> audio fingerprint (only when "prints" is an object, as Python kept it).
    pub prints: IndexMap<String, Value>,
    pub last_run: Option<f64>,
}

struct Files(IndexMap<String, Entry>);

impl<'de> Deserialize<'de> for Files {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Files, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Files;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a map of files")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Files, A::Error> {
                let mut out = IndexMap::new();
                while let Some(path) = map.next_key::<String>()? {
                    // one entry's values at a time (a short list), turned into the compact form at once
                    match map.next_value::<Value>()? {
                        Value::Array(list) => {
                            out.insert(path, Entry::from_values(list));
                        }
                        _ => return Err(de::Error::custom("an entry is not a list")),
                    }
                }
                Ok(Files(out))
            }
        }
        d.deserialize_map(V)
    }
}

impl<'de> Deserialize<'de> for Stored {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Stored, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Stored;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a cache file")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Stored, A::Error> {
                let mut out = Stored::default();
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "files" => out.files = map.next_value::<Files>()?.0,
                        "version" => out.version = whole(&map.next_value::<Value>()?),
                        "prints" => {
                            if let Value::Object(p) = map.next_value::<Value>()? {
                                out.prints = p.into_iter().collect();
                            }
                        }
                        "lastRun" => out.last_run = map.next_value::<Value>()?.as_f64(),
                        _ => {
                            map.next_value::<de::IgnoredAny>()?;
                        }
                    }
                }
                Ok(out)
            }
        }
        d.deserialize_map(V)
    }
}

/// Reads a cache file; None when it is missing or not readable as one (Python then started empty).
pub fn read(path: &std::path::Path) -> Option<Stored> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice::<Stored>(&bytes).ok()
}

/// The file's text, as Python's json.dumps({"version", "files", …}) wrote it (one line).
pub fn dumps(version: i64, files: &IndexMap<String, Entry>, spectrum: Option<(&IndexMap<String, Value>, Option<f64>)>) -> String {
    struct View<'a> {
        version: i64,
        files: &'a IndexMap<String, Entry>,
        spectrum: Option<(&'a IndexMap<String, Value>, Option<f64>)>,
    }
    struct FilesView<'a>(&'a IndexMap<String, Entry>);
    impl Serialize for FilesView<'_> {
        fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            let mut m = s.serialize_map(Some(self.0.len()))?;
            for (k, v) in self.0 {
                m.serialize_entry(k, v)?;
            }
            m.end()
        }
    }
    struct PrintsView<'a>(&'a IndexMap<String, Value>);
    impl Serialize for PrintsView<'_> {
        fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            let mut m = s.serialize_map(Some(self.0.len()))?;
            for (k, v) in self.0 {
                m.serialize_entry(k, v)?;
            }
            m.end()
        }
    }
    impl Serialize for View<'_> {
        fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            let mut m = s.serialize_map(None)?;
            m.serialize_entry("version", &self.version)?;
            m.serialize_entry("files", &FilesView(self.files))?;
            if let Some((prints, last)) = self.spectrum {
                m.serialize_entry("prints", &PrintsView(prints))?;
                m.serialize_entry("lastRun", &last)?;
            }
            m.end()
        }
    }
    super::json::dumps_ser(&View { version, files, spectrum })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn round_trips_like_the_values() {
        let text = r#"{"version": 2, "files": {"/a.mp3": [100, 1700000000, "mp3", 320000, 44100, null], "/b.wav": [5, -3, "lpcm", null, 48000, 24], "/c": [7, 8, -23.4, -150.0, 0.1], "/d": [7, 8], "/odd": [1.5, 2, "x"], "/e": [1, 2, -20, -30.5]}, "prints": {"/c": "abc"}, "lastRun": 1798250000.123456}"#;
        let stored: Stored = serde_json::from_str(text).unwrap();
        assert!(matches!(stored.files["/a.mp3"], Entry::Typed { result: Res::Audio { .. }, .. }));
        assert!(matches!(stored.files["/c"], Entry::Typed { result: Res::Levels(_), .. }));
        assert!(matches!(stored.files["/d"], Entry::Typed { result: Res::Levels(_), .. }));
        assert!(matches!(stored.files["/odd"], Entry::Raw(_)));
        assert!(matches!(stored.files["/e"], Entry::Raw(_))); // an int among the levels: kept as read
        let out = dumps(2, &stored.files, Some((&stored.prints, stored.last_run)));
        let as_values: Value = serde_json::from_str(text).unwrap();
        assert_eq!(out, super::super::json::dumps(&as_values, 0));
        assert_eq!(stored.files["/a.mp3"].result_json(), vec![json!("mp3"), json!(320000), json!(44100), Value::Null]);
        assert_eq!(stored.files["/c"].levels(), vec![-23.4, -150.0, 0.1]);
        assert_eq!(stored.files["/c"].len(), 5);
    }
}
