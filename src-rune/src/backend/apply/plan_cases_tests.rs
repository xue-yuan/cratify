//! The shared plan cases (tests/cases/plan_cases.json) applied by Apply to Serato to a fresh library,
//! from tests/test_plan_cases.py.

use super::writer::Writer;
use super::connect;
use crate::backend::testlib::*;
use rusqlite::types::Value as V;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

const ROOT: i64 = 5; // the Serato Library root crate in a fresh library (make_library)

struct Fixture {
    _tmp: Tmp,
    template: PathBuf,
    files: HashMap<String, String>,
    crates: HashMap<String, i64>,
    songs: HashMap<String, i64>,
}

fn cases() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/cases/plan_cases.json");
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn names(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().map(|s| s.as_str().unwrap().to_string()).collect()
}

impl Fixture {
    fn new(setup: &Value) -> Option<Fixture> {
        let tmp = tmp_dir("plan");
        let template = tmp.join("template");
        if !make_library(&template) {
            return None;
        }
        let files: HashMap<String, String> = names(&setup["songs"]).into_iter().chain(names(&setup["files"])).map(|s| {
            let p = write_wav(&tmp.join("music").join(format!("{s}.wav")), 1.0);
            (s, p.to_string_lossy().into_owned())
        }).collect();
        let mut ops: Vec<Value> = names(&setup["crates"]).iter().map(|path| {
            let parent = path.rsplit_once('/').map_or(json!(ROOT), |(p, _)| json!(format!("new-{p}")));
            json!({"type": "createCrate", "id": format!("new-{path}"), "name": path.rsplit('/').next().unwrap(), "parent": parent})
        }).collect();
        ops.extend(names(&setup["songs"]).iter().map(|s| json!({"type": "importTrack", "id": format!("imp-{s}"), "path": files[s]})));
        let result = apply_to(&template, &json!([{"id": "setup", "ops": ops}])).unwrap();
        let crates: HashMap<String, i64> = names(&setup["crates"]).into_iter().map(|p| {
            let id = result["newIds"][format!("new-{p}")].as_i64().unwrap();
            (p, id)
        }).collect();
        let songs: HashMap<String, i64> = names(&setup["songs"]).into_iter().map(|s| {
            let id = result["imported"][format!("imp-{s}")].as_i64().unwrap();
            (s, id)
        }).collect();
        let adds: Vec<Value> = setup["members"].as_object().unwrap().iter().flat_map(|(c, ss)| names(ss).into_iter().map(|s| json!({"type": "add", "crate": crates[c], "asset": songs[&s]})).collect::<Vec<_>>()).collect();
        apply_to(&template, &json!([{"id": "members", "ops": adds}])).unwrap();
        Some(Fixture { _tmp: tmp, template, files, crates, songs })
    }

    fn crate_ref(&self, r: &Value) -> Value {
        match r {
            Value::String(s) if s.starts_with("new-") => r.clone(),
            Value::String(s) if s.is_empty() => json!(ROOT),
            Value::String(s) => json!(self.crates[s.as_str()]),
            other => other.clone(),
        }
    }

    fn translate(&self, op: &Value) -> Value {
        let mut out = op.as_object().unwrap().clone();
        for field in ["crate", "parent", "from", "into", "before"] {
            if let Some(v) = out.get(field).cloned() {
                out.insert(field.into(), self.crate_ref(&v));
            }
        }
        if let Some(s) = out.get("asset").and_then(Value::as_str).map(str::to_string) {
            out.insert("asset".into(), json!(self.songs[&s]));
        }
        if let Some(f) = out.remove("file") {
            out.insert("path".into(), json!(self.files[f.as_str().unwrap()]));
        }
        Value::Object(out)
    }

    /// (crate path -> song names, crate path -> child names in order), paths joined with "/".
    fn result(&self, lib: &Path) -> (BTreeMap<String, Vec<String>>, HashMap<String, Vec<String>>) {
        let names: HashMap<i64, &str> = self.songs.iter().map(|(k, v)| (*v, k.as_str())).collect();
        let con = connect(lib).unwrap();
        let w = Writer::new(&con, 0).unwrap();
        let tree: BTreeMap<String, Vec<String>> = w.actual_tree().unwrap().into_iter().map(|(path, ids)| {
            let mut songs: Vec<String> = ids.iter().map(|a| names[a].to_string()).collect();
            songs.sort();
            (path.replace('\u{0}', "/"), songs)
        }).collect();
        let mut order = HashMap::new();
        for path in std::iter::once(String::new()).chain(tree.keys().cloned()) {
            let mid = w.by_path(&path.replace('/', "\u{0}")).unwrap();
            let mut st = con.prepare("SELECT name FROM main.container WHERE parent_id = ? AND type = 1 ORDER BY list_order, id").unwrap();
            let children: Vec<String> = st.query_map([mid], |r| r.get::<_, String>(0)).unwrap().map(Result::unwrap).collect();
            order.insert(path, children);
        }
        (tree, order)
    }

    /// The song's (genre, comments, color), the same in master and root.
    fn tags(&self, lib: &Path, aid: i64) -> (String, String, V) {
        let con = connect(lib).unwrap();
        let m: (V, V, V, i64) = con.query_row("SELECT genre, comments, color, external_id FROM main.asset WHERE id = ?", [aid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap();
        let r: (V, V, V) = con.query_row("SELECT genre, comments, color FROM db1.asset WHERE id = ?", [m.3], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
        assert_eq!((&m.0, &m.1, &m.2), (&r.0, &r.1, &r.2), "master and root differ");
        let text = |v: &V| match v {
            V::Text(t) => t.clone(),
            _ => String::new(),
        };
        (text(&m.0), text(&m.1), m.2)
    }
}

fn file_tag<'a>(result: &'a Value, asset: i64) -> Option<&'a Map<String, Value>> {
    result["fileTags"].as_array().into_iter().flatten().filter_map(Value::as_object).find(|i| i.get("asset").and_then(Value::as_i64) == Some(asset))
}

#[test]
fn the_shared_plan_cases() {
    crate::i18n::set_zh(false);
    let cases = cases();
    let Some(f) = Fixture::new(&cases["setup"]) else { return };
    let lib = f.template.parent().unwrap().join("case");
    let mut ran = 0;
    for case in cases["cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        copy_dir(&f.template, &lib);
        let ops: Vec<Value> = case["ops"].as_array().unwrap().iter().map(|op| f.translate(op)).collect();
        let changes = json!([{"id": "case", "ops": ops}]);
        if case["error"].as_bool().unwrap_or(false) || case["error"].is_string() {
            assert!(apply_to(&lib, &changes).is_err(), "{name}: should be refused");
            ran += 1;
            continue;
        }
        let result = apply_to(&lib, &changes).unwrap_or_else(|e| panic!("{name}: {}", e.message()));
        let (tree, order) = f.result(&lib);
        if let Some(want) = case["tree"].as_object() {
            let want: BTreeMap<String, Vec<String>> = want.iter().map(|(k, v)| {
                let mut songs = names(v);
                songs.sort();
                (k.clone(), songs)
            }).collect();
            assert_eq!(tree, want, "{name}: crates");
        }
        for (level, children) in case["order"].as_object().into_iter().flatten() {
            assert_eq!(order[level], names(children), "{name}: order of {}", if level.is_empty() { "the top level" } else { level });
        }
        for (song, fields) in case["tags"].as_object().into_iter().flatten() {
            let (genre, comments, _) = f.tags(&lib, f.songs[song]);
            assert_eq!(json!({"genre": genre, "comments": comments}), *fields, "{name}: genre and comment of {song}");
        }
        for (song, color) in case["colors"].as_object().into_iter().flatten() {
            let got = match f.tags(&lib, f.songs[song]).2 {
                V::Integer(n) => json!(n),
                V::Null => Value::Null,
                other => panic!("{name}: color of {song} is {other:?}"),
            };
            assert_eq!(got, *color, "{name}: color of {song}");
        }
        for (song, cues) in case["cues"].as_object().into_iter().flatten() {
            // hot cues go into the file: see fileTags
            let item = file_tag(&result, f.songs[song]);
            let got: Map<String, Value> = item.and_then(|i| i.get("cues")).and_then(Value::as_array).into_iter().flatten().map(|c| (c["slot"].to_string(), c["cue"].clone())).collect();
            assert_eq!(Value::Object(got), *cues, "{name}: hot cues of {song}");
        }
        for (song, grid) in case["grids"].as_object().into_iter().flatten() {
            // so does the beatgrid
            let item = file_tag(&result, f.songs[song]);
            assert_eq!(item.and_then(|i| i.get("grid")).unwrap_or(&Value::Null), grid, "{name}: beatgrid of {song}");
        }
        ran += 1;
    }
    assert_eq!(ran, cases["cases"].as_array().unwrap().len());
}

#[test]
fn another_spelling_of_a_used_file_is_refused() {
    // macOS finds "é" written as one code point or as e + accent as the same file; so must Apply.
    use unicode_normalization::UnicodeNormalization;
    let tmp = tmp_dir("spelling");
    let lib = tmp.join("lib");
    if !make_library(&lib) {
        return;
    }
    let used = write_wav(&tmp.join("music").join("Café.wav".nfc().collect::<String>()), 1.0);
    let other = write_wav(&tmp.join("music").join("other.wav"), 1.0);
    let result = apply_to(&lib, &json!([{"id": "setup", "ops": [
        {"type": "importTrack", "id": "imp-used", "path": used.to_string_lossy()},
        {"type": "importTrack", "id": "imp-other", "path": other.to_string_lossy()},
    ]}])).unwrap();
    let same_file: String = used.to_string_lossy().nfd().collect();
    if !Path::new(&same_file).is_file() {
        eprintln!("skipped: this file system tells the two spellings apart");
        return;
    }
    let op = json!({"type": "relocate", "asset": result["imported"]["imp-other"], "path": same_file});
    assert!(apply_to(&lib, &json!([{"id": "c", "ops": [op]}])).is_err());
}
