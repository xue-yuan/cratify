//! The shared plan cases (tests/cases/plan_cases.json), as tests/js/plan_cases.test.mjs runs them
//! through the web model and tests/test_plan_cases.py through Apply.

use super::analysis::{color_of, tag_of};
use super::grid::grid_to_value;
use super::{Id, apply_plan, build_base};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};

const ROOT: i64 = 0;

struct Lib {
    base: super::Base,
    crate_ids: HashMap<String, i64>,
    song_ids: HashMap<String, i64>,
}

fn setup(cases: &Value) -> Lib {
    let s = &cases["setup"];
    let crates: Vec<String> = s["crates"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    let songs: Vec<String> = s["songs"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    let crate_ids: HashMap<String, i64> = crates.iter().enumerate().map(|(i, p)| (p.clone(), 101 + i as i64)).collect();
    let song_ids: HashMap<String, i64> = songs.iter().enumerate().map(|(i, s)| (s.clone(), i as i64 + 1)).collect();
    let tracks: Vec<Value> = songs
        .iter()
        .map(|s| json!({ "id": song_ids[s], "title": s, "artist": "", "fileName": format!("{s}.wav"), "path": format!("/music/{s}.wav") }))
        .collect();
    let crate_list: Vec<Value> = crates
        .iter()
        .enumerate()
        .map(|(i, path)| {
            let (parent, name) = match path.rfind('/') {
                Some(cut) => (crate_ids[&path[..cut]], &path[cut + 1..]),
                None => (ROOT, path.as_str()),
            };
            json!({ "id": crate_ids[path], "name": name, "parent": parent, "order": i + 1 })
        })
        .collect();
    let mut memberships = Vec::new();
    for (c, list) in s["members"].as_object().unwrap() {
        for song in list.as_array().unwrap() {
            memberships.push(json!([crate_ids[c], song_ids[song.as_str().unwrap()]]));
        }
    }
    let lib = json!({ "rootId": ROOT, "tracks": tracks, "crates": crate_list, "memberships": memberships, "snapshot": {} });
    Lib { base: build_base(&lib), crate_ids, song_ids }
}

fn translate(op: &Value, lib: &Lib) -> Value {
    let mut out = op.as_object().unwrap().clone();
    for field in ["crate", "parent", "from", "into", "before"] {
        if let Some(v) = out.get(field).cloned() {
            let mapped = match &v {
                Value::Null => Value::Null,
                Value::String(s) if s.starts_with("new-") => v.clone(),
                Value::String(s) if s.is_empty() => json!(ROOT),
                Value::String(s) => json!(lib.crate_ids[s]),
                other => other.clone(),
            };
            out.insert(field.into(), mapped);
        }
    }
    if let Some(Value::String(a)) = out.get("asset").cloned() {
        out.insert("asset".into(), json!(lib.song_ids[&a]));
    }
    if let Some(Value::String(file)) = out.remove("file") {
        out.insert("path".into(), json!(format!("/music/{file}.wav")));
    }
    Value::Object(out)
}

#[test]
fn shared_plan_cases() {
    crate::i18n::set_zh(false);
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/cases/plan_cases.json")).unwrap();
    let cases: Value = serde_json::from_str(&text).unwrap();
    let mut failures = Vec::new();
    for c in cases["cases"].as_array().unwrap() {
        let name = c["name"].as_str().unwrap_or("?");
        let lib = setup(&cases);
        let ops: Vec<Value> = c["ops"].as_array().unwrap().iter().map(|o| translate(o, &lib)).collect();
        let eff = apply_plan(&lib.base, &[json!({ "id": "case", "ops": ops })]);
        if c.get("error").is_some_and(|e| !e.is_null() && e != &json!(false)) {
            if eff.issues.is_empty() {
                failures.push(format!("{name}: the plan should be refused"));
            }
            continue;
        }
        if !eff.issues.is_empty() {
            failures.push(format!("{name}: issues {:?}", eff.issues.iter().map(|i| &i.message).collect::<Vec<_>>()));
            continue;
        }
        let names: HashMap<i64, &String> = lib.song_ids.iter().map(|(s, id)| (*id, s)).collect();
        let path = |id: &Id| {
            let mut parts = Vec::new();
            let mut cur = eff.crates.get(id);
            while let Some(cr) = cur {
                parts.push(cr.name.clone());
                cur = eff.crates.get(&cr.parent);
            }
            parts.reverse();
            parts.join("/")
        };
        if let Some(tree) = c.get("tree").and_then(Value::as_object) {
            let mut got: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for id in eff.crates.keys() {
                let mut songs: Vec<String> = eff.members_of(id).iter().map(|a| names[a].clone()).collect();
                songs.sort();
                got.insert(path(id), songs);
            }
            let want: BTreeMap<String, Vec<String>> = tree
                .iter()
                .map(|(k, v)| {
                    let mut l: Vec<String> = v.as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_string()).collect();
                    l.sort();
                    (k.clone(), l)
                })
                .collect();
            if got != want {
                failures.push(format!("{name}: tree {got:?} != {want:?}"));
            }
        }
        if let Some(order) = c.get("order").and_then(Value::as_object) {
            for (level, children) in order {
                let parent = if level.is_empty() { Id::Num(ROOT) } else { eff.crates.keys().find(|id| path(id) == *level).cloned().unwrap_or(Id::Num(-1)) };
                let got: Vec<String> = eff.children_of(&parent).iter().map(|c| eff.crates[c].name.clone()).collect();
                let want: Vec<String> = children.as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_string()).collect();
                if got != want {
                    failures.push(format!("{name}: order of {level:?}: {got:?} != {want:?}"));
                }
            }
        }
        for (song, fields) in c.get("tags").and_then(Value::as_object).unwrap_or(&Map::new()) {
            let t = &lib.base.tracks[&lib.song_ids[song]];
            let got = json!({ "genre": tag_of(&eff, t, "genre"), "comments": tag_of(&eff, t, "comments") });
            if &got != fields {
                failures.push(format!("{name}: tags of {song}: {got} != {fields}"));
            }
        }
        for (song, color) in c.get("colors").and_then(Value::as_object).unwrap_or(&Map::new()) {
            let t = &lib.base.tracks[&lib.song_ids[song]];
            let got = color_of(&eff, t).map_or(Value::Null, |c| json!(c));
            if &got != color {
                failures.push(format!("{name}: color of {song}: {got} != {color}"));
            }
        }
        for (song, cues) in c.get("cues").and_then(Value::as_object).unwrap_or(&Map::new()) {
            let mut got = Map::new();
            for (slot, cue) in eff.cues.get(&lib.song_ids[song]).cloned().unwrap_or_default() {
                got.insert(slot.to_string(), cue.map_or(Value::Null, |c| c.to_value()));
            }
            if &Value::Object(got.clone()) != cues {
                failures.push(format!("{name}: cues of {song}: {} != {cues}", Value::Object(got)));
            }
        }
        for (song, grid) in c.get("grids").and_then(Value::as_object).unwrap_or(&Map::new()) {
            let got = eff.grids.get(&lib.song_ids[song]).map_or(Value::Null, |g| grid_to_value(g));
            if &got != grid {
                failures.push(format!("{name}: grid of {song}: {got} != {grid}"));
            }
        }
    }
    assert!(failures.is_empty(), "{} case(s) failed:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn norm_matches_the_web_version() {
    use super::norm;
    assert_eq!(norm("Beat Go Bump (Original Mix).mp3"), "beat go bump");
    assert_eq!(norm("  ＡＢＣ　Dance / Bass "), "abc dance bass");
    assert_eq!(norm("Song [ Original ]"), "song");
    assert_eq!(norm("Café del Mar"), "café del mar");
}
