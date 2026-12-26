//! Apply to Serato writes genre, comment, color, hot cues and beatgrids into the music files too,
//! backs them up, and puts them back when the database write fails or the backup is restored. From
//! tests/test_apply_files.py, and the Apply parts of tests/test_cues.py and tests/test_grid.py.
//!
//! Each test works on a fresh library in a temporary folder (make_library); Serato's own files are
//! never opened.

use super::Backend;
use super::filetags::{self, CuesEdit, Edit, read_tags};
use super::testlib::*;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

struct Fixture {
    tmp: Tmp,
    lib: PathBuf,
    b: Backend,
    song: PathBuf,
    a: i64,
    original: Vec<u8>,
}

impl Fixture {
    /// A library with song.wav (with this ID3 chunk, Serato's default one when None) imported as
    /// `a`, and with plain.wav (no tag) too when asked. None without Serato DJ 4 on this Mac.
    fn new(tag: Option<Vec<u8>>, plain: bool) -> Option<(Fixture, Option<(PathBuf, i64)>)> {
        crate::i18n::set_zh(false);
        let tmp = tmp_dir("apply");
        let lib = tmp.join("lib");
        if !make_library(&lib) {
            return None;
        }
        let song = write_wav(&tmp.join("music").join("song.wav"), 0.5);
        add_id3_chunk(&song, tag);
        let mut ops = vec![json!({"type": "importTrack", "id": "a", "path": song.to_string_lossy()})];
        let plain_path = plain.then(|| write_wav(&tmp.join("music").join("plain.wav"), 0.5)); // no tag to write into
        if let Some(p) = &plain_path {
            ops.push(json!({"type": "importTrack", "id": "b", "path": p.to_string_lossy()}));
        }
        let result = apply_to(&lib, &json!([{"id": "setup", "ops": ops}])).unwrap();
        let a = result["imported"]["a"].as_i64().unwrap();
        let plain = plain_path.map(|p| (p, result["imported"]["b"].as_i64().unwrap()));
        let original = std::fs::read(&song).unwrap();
        let b = Backend::for_library(tmp.join("data"), lib.clone(), tmp.join("backups"), false);
        assert!(b.ensure_library(false).is_ok());
        Some((Fixture { tmp, lib, b, song, a, original }, plain))
    }

    fn song(&self) -> String {
        self.song.to_string_lossy().into_owned()
    }

    fn bytes(&self) -> Vec<u8> {
        std::fs::read(&self.song).unwrap()
    }

    fn apply(&self, ops: Vec<Value>) -> Value {
        self.b.apply(&[json!({"id": "c", "ops": ops})], &Map::new(), None).unwrap_or_else(|e| panic!("{}", e.message()))
    }

    fn restore(&self, result: &Value) -> Value {
        let restored = self.b.restore_route(&json!({"backup": result["backup"]}));
        assert_eq!(restored["ok"], json!(true), "{restored}");
        restored
    }

    fn cues(&self, asset: i64) -> Value {
        self.b.cues(asset)
    }
}

// ---------- genre, comment and color (test_apply_files.py) ----------

fn tag_ops(a: i64, b: i64) -> Vec<Value> {
    vec![
        json!({"type": "setTag", "asset": a, "field": "genre", "value": "Tech House", "was": ""}),
        json!({"type": "setTag", "asset": a, "field": "comments", "value": "", "was": ""}),
        json!({"type": "setColor", "asset": a, "value": 0xFF9999, "was": null}),
        json!({"type": "setTag", "asset": b, "field": "genre", "value": "Techno", "was": ""}),
    ]
}

#[test]
fn tags_go_into_the_file_and_the_backup_restores_them() {
    let Some((f, Some((plain, b)))) = Fixture::new(None, true) else { return };
    let result = f.apply(tag_ops(f.a, b));
    assert_eq!(read_tags(&f.song()).unwrap(), ("Tech House".into(), "".into(), Some(0xFF9999)));
    let files = &result["files"];
    assert_eq!(files["written"], json!(1));
    let not_written: Vec<&str> = files["notWritten"].as_array().unwrap().iter().map(|r| r["path"].as_str().unwrap()).collect();
    assert_eq!(not_written, [plain.to_string_lossy()]); // reported, not fatal
    let backup = PathBuf::from(result["backup"].as_str().unwrap());
    assert_eq!(std::fs::read(backup.join("files").join("00001.wav")).unwrap(), f.original);
    assert_eq!(f.restore(&result)["filesRestored"], json!(1));
    assert_eq!(f.bytes(), f.original);
}

/// Makes a folder read-only until dropped.
struct ReadOnly(PathBuf);

impl ReadOnly {
    fn new(dir: &Path) -> ReadOnly {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        ReadOnly(dir.to_path_buf())
    }
}

impl Drop for ReadOnly {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
    }
}

#[test]
fn files_go_back_when_the_database_write_fails() {
    let Some((f, Some((_, b)))) = Fixture::new(None, true) else { return };
    // The rehearsal works on a copy; the real write fails because SQLite cannot make its journal in
    // the library folder (the Python test replaced apply_changes with one that fails there).
    let err = {
        let _locked = ReadOnly::new(&f.lib);
        f.b.apply(&[json!({"id": "c", "ops": tag_ops(f.a, b)})], &Map::new(), None).err()
    };
    assert!(err.is_some(), "the database write should fail");
    // It got as far as backing the file up to write it (so the rehearsal passed) …
    let backups: Vec<PathBuf> = std::fs::read_dir(f.tmp.join("backups")).unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(backups.len(), 1);
    assert_eq!(std::fs::read(backups[0].join("files").join("00001.wav")).unwrap(), f.original);
    // … and the file is as it was.
    assert_eq!(f.bytes(), f.original);
}

// ---------- hot cues (test_cues.py ApplyWritesCues) ----------

const RED: i64 = 0xCC0000;
const ORANGE: i64 = 0xCC8800;

fn set_cue(a: i64, slot: i64, value: Value, was: Value) -> Value {
    json!({"type": "setCue", "asset": a, "slot": slot, "value": value, "was": was})
}

fn fixture_cue() -> Value {
    json!({"ms": 0, "color": 0, "name": ""}) // the empty cue in slot 0 of Serato's default block
}

#[test]
fn the_backend_reads_a_songs_cues() {
    let Some((f, _)) = Fixture::new(None, false) else { return };
    assert_eq!(f.cues(f.a)["cues"], json!([{"slot": 0, "ms": 0, "color": 0, "name": ""}]));
    assert!(f.cues(999_999).get("error").is_some());
}

#[test]
fn cues_go_into_the_file_and_the_backup_restores_it() {
    let Some((f, _)) = Fixture::new(None, false) else { return };
    let drop = |ms: i64| json!({"ms": ms, "color": ORANGE, "name": "Drop"});
    let result = f.apply(vec![set_cue(f.a, 1, drop(1234), Value::Null), set_cue(f.a, 1, drop(2345), Value::Null), set_cue(f.a, 0, Value::Null, fixture_cue())]);
    assert_eq!(result["files"]["written"], json!(1));
    assert_eq!(f.cues(f.a)["cues"], json!([{"slot": 1, "ms": 2345, "color": ORANGE, "name": "Drop"}]));
    f.restore(&result);
    assert_eq!(f.bytes(), f.original);
}

#[test]
fn a_cue_serato_changed_meanwhile_leaves_the_file_alone() {
    let Some((f, _)) = Fixture::new(None, false) else { return };
    let result = f.apply(vec![set_cue(f.a, 0, json!({"ms": 5000, "color": RED, "name": ""}), json!({"ms": 7, "color": RED, "name": ""}))]);
    assert_eq!(result["files"]["written"], json!(0));
    assert_eq!(result["files"]["notWritten"].as_array().unwrap().len(), 1);
    assert_eq!(f.bytes(), f.original);
}

#[test]
fn a_cue_keeps_a_color_from_outside_seratos_picker() {
    let Some((f, _)) = Fixture::new(None, false) else { return };
    // black, which Serato's picker does not have
    let result = f.apply(vec![set_cue(f.a, 0, json!({"ms": 500, "color": 0, "name": ""}), fixture_cue())]);
    assert_eq!(result["files"]["written"], json!(1));
    assert_eq!(f.cues(f.a)["cues"], json!([{"slot": 0, "ms": 500, "color": 0, "name": ""}]));
}

#[test]
fn a_cue_named_with_spaces_around_it_can_be_edited() {
    let Some((f, _)) = Fixture::new(None, false) else { return };
    // "was" is compared with the file as it is, not trimmed like a new name
    let spaced = filetags::serato::Cue { ms: 0, color: RED, name: " Drop ".into() };
    let edit = Edit { cues: Some(CuesEdit { edits: [(0, Some(spaced))].into_iter().collect(), ..CuesEdit::default() }), ..Edit::default() };
    filetags::write(&filetags::plan_edit(&f.song(), &edit).unwrap()).unwrap();
    let result = f.apply(vec![set_cue(f.a, 0, json!({"ms": 900, "color": RED, "name": "Drop"}), json!({"ms": 0, "color": RED, "name": " Drop "}))]);
    assert_eq!(result["files"]["written"], json!(1));
    assert_eq!(f.cues(f.a)["cues"], json!([{"slot": 0, "ms": 900, "color": RED, "name": "Drop"}]));
}

#[test]
fn a_cue_conflict_still_writes_the_files_genre() {
    let Some((f, _)) = Fixture::new(None, false) else { return };
    let result = f.apply(vec![
        json!({"type": "setTag", "asset": f.a, "field": "genre", "value": "Tech House", "was": ""}),
        set_cue(f.a, 0, json!({"ms": 5000, "color": RED, "name": ""}), json!({"ms": 7, "color": RED, "name": ""})), // Serato changed it
    ]);
    assert_eq!(result["files"]["written"], json!(1));
    let skipped = result["files"]["notWritten"].as_array().unwrap();
    assert_eq!(skipped.len(), 1);
    assert_eq!(skipped[0]["asset"], json!(f.a));
    assert_eq!(read_tags(&f.song()).unwrap().0, "Tech House");
    assert_eq!(f.cues(f.a)["cues"], json!([{"slot": 0, "ms": 0, "color": 0, "name": ""}])); // left alone
}

#[test]
fn a_cue_back_to_what_the_file_has_writes_nothing() {
    let Some((f, _)) = Fixture::new(None, false) else { return };
    let ops = [set_cue(f.a, 2, json!({"ms": 1, "color": RED, "name": ""}), Value::Null), set_cue(f.a, 2, Value::Null, Value::Null)];
    let result = apply_to(&f.lib, &json!([{"id": "c", "ops": ops}])).unwrap();
    assert_eq!(result["fileTags"], json!([]));
}

#[test]
fn unusable_cue_ops_are_refused() {
    let Some((f, _)) = Fixture::new(None, false) else { return };
    let mut unknown = set_cue(f.a, 0, Value::Null, Value::Null);
    unknown["asset"] = json!(999_999);
    for op in [
        set_cue(f.a, 8, Value::Null, Value::Null),
        set_cue(f.a, 0, json!({"ms": 1, "color": 0x1000000, "name": ""}), Value::Null),
        set_cue(f.a, 0, json!({"ms": 1.5, "color": RED, "name": ""}), Value::Null),
        unknown,
    ] {
        assert!(apply_to(&f.lib, &json!([{"id": "c", "ops": [op]}])).is_err(), "{op}");
    }
}

// ---------- beatgrids (test_grid.py ApplyMovesGrids) ----------

/// A library whose song has an empty Markers2 block and a beatgrid at 0.029 s, 126 BPM; and the
/// grid as the backend reads it.
fn grid_fixture() -> Option<(Fixture, Value)> {
    let m = mp3(Some(&blob(&payload(&[], 0xFFFFFF, true), false)), None, Some(&grid_data(0.029, 126.0)), 1500);
    let tag = m[..m.len() - audio().len()].to_vec();
    let (f, _) = Fixture::new(Some(tag), false)?;
    let was = f.cues(f.a)["grid"].clone();
    Some((f, was))
}

fn set_grid(a: i64, pos: f64, was: &Value) -> Value {
    json!({"type": "setGrid", "asset": a, "value": [{"pos": pos, "bpm": 126.0}], "was": was})
}

#[test]
fn the_grid_goes_into_the_file_and_the_backup_restores_it() {
    let Some((f, was)) = grid_fixture() else { return };
    let result = f.apply(vec![set_grid(f.a, 0.035, &was), set_grid(f.a, 0.041, &was)]);
    assert_eq!(result["files"]["written"], json!(1));
    assert_eq!(f.cues(f.a)["grid"], json!([{"pos": f32_of(0.041), "bpm": 126.0}]));
    assert!(result["checks"].as_array().unwrap().iter().any(|c| c.as_str().unwrap().contains("beatgrid")), "{}", result["checks"]);
    f.restore(&result);
    assert_eq!(f.bytes(), f.original);
}

#[test]
fn a_grid_serato_changed_meanwhile_leaves_the_file_alone() {
    let Some((f, _)) = grid_fixture() else { return };
    let result = f.apply(vec![set_grid(f.a, 0.041, &json!([{"pos": 0.5, "bpm": 126.0}]))]);
    assert_eq!(result["files"]["written"], json!(0));
    assert_eq!(result["files"]["notWritten"].as_array().unwrap().len(), 1);
    assert_eq!(f.bytes(), f.original);
}

#[test]
fn a_grid_back_to_what_the_file_has_writes_nothing() {
    let Some((f, was)) = grid_fixture() else { return };
    let back = was[0]["pos"].as_f64().unwrap();
    let result = apply_to(&f.lib, &json!([{"id": "g", "ops": [set_grid(f.a, 0.041, &was), set_grid(f.a, back, &was)]}])).unwrap();
    assert_eq!(result["fileTags"], json!([]));
}

#[test]
fn a_grid_locked_in_serato_is_refused() {
    let Some((f, was)) = grid_fixture() else { return };
    let con = rusqlite::Connection::open(f.lib.join("master.sqlite")).unwrap(); // the test's own library
    con.execute("UPDATE asset SET is_beatgrid_locked = 1 WHERE id = ?", [f.a]).unwrap();
    drop(con);
    assert!(apply_to(&f.lib, &json!([{"id": "g", "ops": [set_grid(f.a, 0.041, &was)]}])).is_err());
}

#[test]
fn a_grid_with_a_tempo_change_goes_into_the_file() {
    let Some((f, was)) = grid_fixture() else { return };
    let mut op = set_grid(f.a, 0.029, &was);
    op["value"] = json!([{"pos": 0.029, "beats": 32}, {"pos": 15.3, "bpm": 126.0}]);
    let result = f.apply(vec![op]);
    assert_eq!(result["files"]["written"], json!(1));
    assert_eq!(f.cues(f.a)["grid"], json!([{"pos": f32_of(0.029), "beats": 32}, {"pos": f32_of(15.3), "bpm": 126.0}]));
    f.restore(&result);
    assert_eq!(f.bytes(), f.original);
}

#[test]
fn unusable_grid_ops_are_refused() {
    let Some((f, was)) = grid_fixture() else { return };
    let with = |key: &str, v: Value| {
        let mut op = set_grid(f.a, 0.041, &was);
        op[key] = v;
        op
    };
    for op in [
        with("value", json!([{"pos": 2.0, "beats": 4}, {"pos": 1.0, "bpm": 126.0}])), // not rising
        with("value", json!([{"pos": 0.041, "beats": 0}, {"pos": 1.0, "bpm": 126.0}])),
        with("value", json!([{"pos": "0.041", "bpm": 126.0}])),
        with("value", json!([{"pos": 0.041, "bpm": 500.0}])),
        with("value", json!([])),
        with("was", Value::Null),
        with("asset", json!(999_999)),
    ] {
        assert!(apply_to(&f.lib, &json!([{"id": "g", "ops": [op]}])).is_err(), "{op}");
    }
}
