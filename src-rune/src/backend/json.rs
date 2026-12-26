//! JSON as the Python server wrote its data files (json.dumps with ensure_ascii=False): the same
//! layout, so files written by either version read the same and diff cleanly.

use serde::Serialize;
use serde_json::Value;
use std::io::Write;
use std::path::Path;

/// `json.dumps(value, ensure_ascii=False, indent=n)`: n spaces per level; 0 is one line with
/// Python's default separators (", " and ": ").
pub fn dumps(value: &Value, indent: usize) -> String {
    let mut out = Vec::new();
    if indent == 0 {
        let mut ser = serde_json::Serializer::with_formatter(&mut out, OneLine);
        value.serialize(&mut ser).expect("a JSON value always serializes");
    } else {
        let pad = vec![b' '; indent];
        let fmt = serde_json::ser::PrettyFormatter::with_indent(&pad);
        let mut ser = serde_json::Serializer::with_formatter(&mut out, fmt);
        value.serialize(&mut ser).expect("a JSON value always serializes");
    }
    String::from_utf8(out).expect("serde_json writes UTF-8")
}

/// `dumps(value, 0)` for anything serializable (written without building a JSON tree first).
pub fn dumps_ser<T: Serialize>(value: &T) -> String {
    let mut out = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut out, OneLine);
    value.serialize(&mut ser).expect("cache data always serializes");
    String::from_utf8(out).expect("serde_json writes UTF-8")
}

/// Python's one-line layout: `{"a": [1, 2]}`.
struct OneLine;

impl serde_json::ser::Formatter for OneLine {
    fn begin_array_value<W: ?Sized + Write>(&mut self, w: &mut W, first: bool) -> std::io::Result<()> {
        if first { Ok(()) } else { w.write_all(b", ") }
    }
    fn begin_object_key<W: ?Sized + Write>(&mut self, w: &mut W, first: bool) -> std::io::Result<()> {
        if first { Ok(()) } else { w.write_all(b", ") }
    }
    fn begin_object_value<W: ?Sized + Write>(&mut self, w: &mut W) -> std::io::Result<()> {
        w.write_all(b": ")
    }
}

/// Writes `text` to `path` through a temporary file next to it (`<name>.json.tmp`, as the Python
/// server did), so a reader never sees half a file.
pub fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(text.as_bytes())?;
    }
    std::fs::rename(&tmp, path)
}

/// Writes `text` to `path` directly (Python's write_text, for files that were not written atomically).
pub fn write_plain(path: &Path, text: &str) -> std::io::Result<()> {
    std::fs::write(path, text)
}

/// The file's JSON, or None when it is missing or not JSON.
pub fn read(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn layout_matches_python() {
        // json.dumps({"version": 1, "changes": [], "a": {"b": "é"}}, ensure_ascii=False, indent=1)
        let v = json!({"version": 1, "changes": [], "a": {"b": "é", "c": [1, 2.5]}});
        assert_eq!(dumps(&v, 1), "{\n \"version\": 1,\n \"changes\": [],\n \"a\": {\n  \"b\": \"é\",\n  \"c\": [\n   1,\n   2.5\n  ]\n }\n}");
        assert_eq!(dumps(&json!({"lang": "zh"}), 2), "{\n  \"lang\": \"zh\"\n}");
        assert_eq!(dumps(&json!({"a": [1, null], "b": "x"}), 0), "{\"a\": [1, null], \"b\": \"x\"}");
    }
}
