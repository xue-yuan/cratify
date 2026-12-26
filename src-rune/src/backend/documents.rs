//! JSON files in the data folder that the app edits as a whole: the plan, screening marks, notes,
//! unsorted-crate rules and marks (files marked genuine, dismissed duplicate groups, pinned crates).
//!
//! Each file carries a revision number. A write must name the revision it was based on; if the file
//! changed in the meantime, the write is refused with a conflict instead of silently overwriting
//! changes the writer has not seen.

use super::{Fail, json as jfile};
use crate::i18n::t;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

type Clean = fn(Map<String, Value>) -> Result<Map<String, Value>, Fail>;

pub struct Document {
    path: PathBuf,
    default: Value,
    clean: Clean,
    /// Copy the file to <name>.prev.json before each write, in case of a mistake.
    keep_previous: bool,
    lock: Mutex<()>,
}

impl Document {
    /// The stored document (or the default when there is no file), with its "rev". A file that is
    /// not a JSON object is an error, so it is never overwritten unseen.
    pub fn read(&self) -> Result<Value, Fail> {
        let mut data = if self.path.exists() {
            let bytes = std::fs::read(&self.path).map_err(|e| Fail::Os(e.to_string()))?;
            serde_json::from_slice::<Value>(&bytes).map_err(|e| Fail::Os(format!("{}: {e}", self.path.display())))?
        } else {
            self.default.clone()
        };
        let Some(m) = data.as_object_mut() else {
            return Err(Fail::Os(format!("{}: not a JSON object", self.path.display())));
        };
        if !m.contains_key("rev") {
            m.insert("rev".into(), json!(0));
        }
        Ok(data)
    }

    /// Stores `body` if its "rev" is the current revision; returns the new revision.
    pub fn write(&self, body: &Value) -> Result<i64, Fail> {
        let Some(body) = body.as_object() else {
            return Err(Fail::BadRequest(t("request.invalidBody")));
        };
        let _held = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let current = self.read()?.get("rev").and_then(Value::as_i64).unwrap_or(0);
        if body.get("rev").and_then(Value::as_i64) != Some(current) {
            return Err(Fail::Conflict { message: t("request.conflict"), rev: current });
        }
        let mut data = (self.clean)(body.iter().filter(|(k, _)| *k != "rev").map(|(k, v)| (k.clone(), v.clone())).collect())?;
        data.insert("rev".into(), json!(current + 1));
        if self.keep_previous && self.path.exists() {
            let stem = self.path.file_stem().and_then(|s| s.to_str()).unwrap_or("document");
            let _ = std::fs::copy(&self.path, self.path.with_file_name(format!("{stem}.prev.json")));
        }
        jfile::write_atomic(&self.path, &jfile::dumps(&Value::Object(data), 1)).map_err(|e| Fail::Os(e.to_string()))?;
        Ok(current + 1)
    }
}

/// The documents by the name used in their URL (/api/<name>).
pub struct Documents(Vec<(&'static str, Document)>);

impl Documents {
    pub fn new(data_dir: &Path) -> Documents {
        let doc = |file: &str, default: Value, clean: Clean, keep_previous: bool| Document { path: data_dir.join(file), default, clean, keep_previous, lock: Mutex::new(()) };
        Documents(vec![
            ("plan", doc("plan.json", json!({"version": 1, "changes": []}), clean_plan, false)),
            ("screen", doc("screen.json", json!({"reject": [], "keep": []}), clean_screen, false)),
            ("notes", doc("notes.json", json!({"version": 1, "notes": []}), clean_notes, true)),
            ("rules", doc("rules.json", json!({"overrides": {}, "saved": false}), clean_rules, false)),
            ("marks", doc("marks.json", json!({"genuine": [], "dismissedDuplicates": [], "pinnedCrates": []}), clean_marks, false)),
        ])
    }

    pub fn get(&self, name: &str) -> Option<&Document> {
        self.0.iter().find(|(n, _)| *n == name).map(|(_, d)| d)
    }
}

// ---- what each document may contain ----

fn invalid(key: &str) -> Fail {
    Fail::BadRequest(t(key))
}

fn clean_plan(body: Map<String, Value>) -> Result<Map<String, Value>, Fail> {
    if !body.get("changes").is_some_and(Value::is_array) {
        return Err(invalid("request.invalidPlan"));
    }
    Ok(body)
}

fn clean_screen(body: Map<String, Value>) -> Result<Map<String, Value>, Fail> {
    let (Some(reject @ Value::Array(_)), Some(keep @ Value::Array(_))) = (body.get("reject"), body.get("keep")) else {
        return Err(invalid("request.invalidScreen"));
    };
    Ok(obj(json!({"reject": reject, "keep": keep})))
}

fn clean_notes(body: Map<String, Value>) -> Result<Map<String, Value>, Fail> {
    let ok = body.get("notes").and_then(Value::as_array).is_some_and(|notes| notes.iter().all(|n| n.get("id").is_some_and(Value::is_string) && n.get("text").is_some_and(Value::is_string)));
    if !ok {
        return Err(invalid("request.invalidNotes"));
    }
    Ok(obj(json!({"version": 1, "notes": body["notes"]})))
}

fn clean_rules(body: Map<String, Value>) -> Result<Map<String, Value>, Fail> {
    let ok = body.get("overrides").and_then(Value::as_object).is_some_and(|o| o.values().all(|v| matches!(v.as_str(), Some("count" | "skip"))));
    if !ok {
        return Err(invalid("request.invalidRules"));
    }
    Ok(obj(json!({"overrides": body["overrides"], "saved": true})))
}

fn clean_marks(body: Map<String, Value>) -> Result<Map<String, Value>, Fail> {
    let strings = |k: &str| body.get(k).and_then(Value::as_array).is_some_and(|a| a.iter().all(Value::is_string));
    // Pinned crates: numbers (crate ids) or strings (crates the plan creates); never booleans.
    let pinned = body.get("pinnedCrates").and_then(Value::as_array).is_some_and(|a| a.iter().all(|x| x.is_i64() || x.is_u64() || x.is_string()));
    if !(strings("genuine") && strings("dismissedDuplicates") && pinned) {
        return Err(invalid("request.invalidMarks"));
    }
    Ok(obj(json!({"genuine": body["genuine"], "dismissedDuplicates": body["dismissedDuplicates"], "pinnedCrates": body["pinnedCrates"]})))
}

fn obj(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("cratify-docs-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn revisions_and_conflicts() {
        let dir = tmp();
        let docs = Documents::new(&dir);
        let plan = docs.get("plan").unwrap();
        assert_eq!(plan.read().unwrap(), json!({"version": 1, "changes": [], "rev": 0}));
        assert_eq!(plan.write(&json!({"rev": 0, "version": 1, "changes": [{"id": "a"}]})).unwrap(), 1);
        assert_eq!(plan.read().unwrap(), json!({"version": 1, "changes": [{"id": "a"}], "rev": 1}));
        assert_eq!(std::fs::read_to_string(dir.join("plan.json")).unwrap(), "{\n \"version\": 1,\n \"changes\": [\n  {\n   \"id\": \"a\"\n  }\n ],\n \"rev\": 1\n}");
        match plan.write(&json!({"rev": 0, "changes": []})) {
            Err(Fail::Conflict { rev, .. }) => assert_eq!(rev, 1),
            _ => panic!("expected a conflict"),
        }
        assert!(matches!(plan.write(&json!({"rev": 1})), Err(Fail::BadRequest(_))));
        let marks = docs.get("marks").unwrap();
        assert!(matches!(marks.write(&json!({"rev": 0, "genuine": [], "dismissedDuplicates": [], "pinnedCrates": [true]})), Err(Fail::BadRequest(_))));
        assert_eq!(marks.write(&json!({"rev": 0, "genuine": ["x"], "dismissedDuplicates": [], "pinnedCrates": [3, "new-1"], "extra": 1})).unwrap(), 1);
        assert_eq!(marks.read().unwrap(), json!({"genuine": ["x"], "dismissedDuplicates": [], "pinnedCrates": [3, "new-1"], "rev": 1}));
        let notes = docs.get("notes").unwrap();
        notes.write(&json!({"rev": 0, "notes": [{"id": "n", "text": "t"}]})).unwrap();
        notes.write(&json!({"rev": 1, "notes": []})).unwrap();
        assert!(dir.join("notes.prev.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
    // ---- from tests/test_documents.py ----

    use crate::backend::testlib::tmp_dir;

    fn conflict_rev(r: Result<i64, Fail>) -> i64 {
        match r {
            Err(Fail::Conflict { rev, .. }) => rev,
            other => panic!("expected a conflict, got {other:?}"),
        }
    }

    #[test]
    fn a_missing_file_reads_as_the_default_at_revision_0() {
        let dir = tmp_dir("docs");
        let docs = Documents::new(&dir);
        assert_eq!(docs.get("plan").unwrap().read().unwrap(), json!({"version": 1, "changes": [], "rev": 0}));
        assert!(!dir.join("plan.json").exists());
    }

    #[test]
    fn each_write_raises_the_revision() {
        let dir = tmp_dir("docs");
        let docs = Documents::new(&dir);
        let plan = docs.get("plan").unwrap();
        assert_eq!(plan.write(&json!({"rev": 0, "version": 1, "changes": [{"id": "a", "ops": []}]})).unwrap(), 1);
        assert_eq!(plan.write(&json!({"rev": 1, "version": 1, "changes": []})).unwrap(), 2);
        let stored: Value = serde_json::from_slice(&std::fs::read(dir.join("plan.json")).unwrap()).unwrap();
        assert_eq!(stored["rev"], json!(2));
    }

    #[test]
    fn a_write_based_on_an_old_revision_is_refused() {
        let dir = tmp_dir("docs");
        let docs = Documents::new(&dir);
        let marks = docs.get("marks").unwrap();
        marks.write(&json!({"rev": 0, "genuine": ["/a.mp3"], "dismissedDuplicates": [], "pinnedCrates": []})).unwrap();
        assert_eq!(conflict_rev(marks.write(&json!({"rev": 0, "genuine": [], "dismissedDuplicates": [], "pinnedCrates": []}))), 1);
        assert_eq!(marks.read().unwrap()["genuine"], json!(["/a.mp3"])); // the earlier write is kept
    }

    #[test]
    fn a_write_without_a_revision_is_refused_once_the_file_exists() {
        let dir = tmp_dir("docs");
        let docs = Documents::new(&dir);
        let screen = docs.get("screen").unwrap();
        screen.write(&json!({"rev": 0, "reject": [], "keep": []})).unwrap();
        conflict_rev(screen.write(&json!({"reject": ["/x.mp3"], "keep": []})));
    }

    #[test]
    fn invalid_contents_are_refused() {
        let dir = tmp_dir("docs");
        let docs = Documents::new(&dir);
        let bad = [
            ("rules", json!({"rev": 0, "overrides": {"5": "maybe"}})),
            ("marks", json!({"rev": 0, "genuine": [1], "dismissedDuplicates": [], "pinnedCrates": []})),
            ("marks", json!({"rev": 0, "genuine": [], "dismissedDuplicates": [], "pinnedCrates": [true]})),
            ("notes", json!({"rev": 0, "notes": [{"id": 1, "text": "x"}]})),
        ];
        for (name, body) in bad {
            assert!(matches!(docs.get(name).unwrap().write(&body), Err(Fail::BadRequest(_))), "{name}: {body}");
        }
        assert_eq!(std::fs::read_dir(&*dir).unwrap().count(), 0);
    }

    #[test]
    fn notes_keep_the_previous_version() {
        let dir = tmp_dir("docs");
        let docs = Documents::new(&dir);
        let notes = docs.get("notes").unwrap();
        notes.write(&json!({"rev": 0, "notes": [{"id": "a", "text": "first"}]})).unwrap();
        notes.write(&json!({"rev": 1, "notes": [{"id": "a", "text": "second"}]})).unwrap();
        let previous: Value = serde_json::from_slice(&std::fs::read(dir.join("notes.prev.json")).unwrap()).unwrap();
        assert_eq!(previous["notes"][0]["text"], json!("first"));
    }

    #[test]
    fn only_the_known_fields_are_stored() {
        let dir = tmp_dir("docs");
        let docs = Documents::new(&dir);
        let screen = docs.get("screen").unwrap();
        screen.write(&json!({"rev": 0, "reject": ["/a.mp3"], "keep": [], "extra": 1})).unwrap();
        assert_eq!(screen.read().unwrap(), json!({"reject": ["/a.mp3"], "keep": [], "rev": 1}));
    }
}
