//! Apply to Serato sets a song's genre and comment (setTag) and color (setColor) in both files, and
//! changes nothing else about the song; colors also go into Serato's lists sorted by color. From
//! tests/test_tags.py and tests/test_colors.py.

use super::connect;
use super::text::NO_COLOR_SORT;
use crate::backend::testlib::*;
use rusqlite::types::Value as V;
use serde_json::{Value, json};
use std::path::PathBuf;

/// Columns master's after_asset_update trigger recomputes with our stand-ins for Serato's functions.
const DERIVED: &str = "name_norm, artist_norm, key_norm, key_value, file_name_norm";

fn row(lib: &std::path::Path, sql: &str, id: i64) -> Vec<(String, V)> {
    let con = connect(lib).unwrap();
    let mut st = con.prepare(sql).unwrap();
    let cols: Vec<String> = st.column_names().map(str::to_string).collect();
    st.query_row([id], |r| Ok(cols.iter().enumerate().map(|(i, c)| (c.clone(), r.get::<_, V>(i).unwrap())).collect())).unwrap()
}

fn get<'a>(row: &'a [(String, V)], col: &str) -> &'a V {
    &row.iter().find(|(c, _)| c == col).unwrap().1
}

fn text(t: &str) -> V {
    V::Text(t.into())
}

// ---------- setTag (test_tags.py) ----------

struct Song {
    _tmp: Tmp,
    lib: PathBuf,
    aid: i64,
    rasset: i64,
    derived: Vec<(String, V)>,
    revision: V,
}

/// (master row, root row, master's derived columns)
type Rows = (Vec<(String, V)>, Vec<(String, V)>, Vec<(String, V)>);

impl Song {
    fn new() -> Option<Song> {
        crate::i18n::set_zh(false);
        let tmp = tmp_dir("tags");
        let lib = tmp.join("lib");
        if !make_library(&lib) {
            return None;
        }
        let song = write_wav(&tmp.join("music").join("song.wav"), 1.0);
        let result = apply_to(&lib, &json!([{"id": "setup", "ops": [{"type": "importTrack", "id": "imp", "path": song.to_string_lossy()}]}])).unwrap();
        let aid = result["imported"]["imp"].as_i64().unwrap();
        // As Serato leaves an analysed song: its own search text and key number, which our stand-ins
        // would compute differently ("々" and an odd key number make that visible).
        let con = connect(&lib).unwrap();
        con.execute("UPDATE main.asset SET name = '東京々', artist = 'DJ', key = 'Fm', genre = 'house', comments = 'www.example.com' WHERE id = ?", [aid]).unwrap();
        con.execute("UPDATE main.asset SET name_norm = 'serato-own', key_value = 42 WHERE id = ?", [aid]).unwrap();
        let rasset: i64 = con.query_row("SELECT external_id FROM main.asset WHERE id = ?", [aid], |r| r.get(0)).unwrap();
        con.execute("UPDATE db1.asset SET name = '東京々', artist = 'DJ', key = 'Fm', genre = 'house', comments = 'www.example.com' WHERE id = ?", [rasset]).unwrap();
        let revision: V = con.query_row("SELECT revision FROM db1.serato", [], |r| r.get(0)).unwrap();
        drop(con);
        let derived = row(&lib, &format!("SELECT {DERIVED} FROM main.asset WHERE id = ?"), aid);
        Some(Song { _tmp: tmp, lib, aid, rasset, derived, revision })
    }

    fn rows(&self) -> Rows {
        (
            row(&self.lib, "SELECT * FROM main.asset WHERE id = ?", self.aid),
            row(&self.lib, "SELECT * FROM db1.asset WHERE id = ?", self.rasset),
            row(&self.lib, &format!("SELECT {DERIVED} FROM main.asset WHERE id = ?"), self.aid),
        )
    }

    fn apply(&self, ops: Value, dry_run: bool) -> Result<Value, super::AErr> {
        apply_with(&self.lib, &json!([{"id": "c", "ops": ops}]), dry_run)
    }

    fn set_tag(&self, field: &str, value: &str, was: &str) -> Value {
        json!({"type": "setTag", "asset": self.aid, "field": field, "value": value, "was": was})
    }
}

#[test]
fn genre_and_comment_are_written_to_both_files() {
    let Some(s) = Song::new() else { return };
    let result = s.apply(json!([s.set_tag("genre", "Tech House", "house"), s.set_tag("comments", "", "www.example.com")]), false).unwrap();
    let (m, r, derived) = s.rows();
    for (side, row) in [("master", &m), ("root", &r)] {
        assert_eq!((get(row, "genre"), get(row, "comments")), (&text("Tech House"), &text("")), "{side}");
    }
    assert_eq!(get(&m, "genre_norm"), &text("tech house"));
    assert_eq!(get(&m, "comments_norm"), &text(""));
    assert_eq!(get(&r, "revision"), &s.revision); // stamped with the current revision
    assert_eq!(derived, s.derived, "Serato's own search text and key number are kept");
    assert!(result["checks"].as_array().unwrap().iter().any(|c| c.as_str().unwrap().contains('1')));
}

#[test]
fn an_edit_made_when_serato_had_another_value_writes_nothing() {
    let Some(s) = Song::new() else { return };
    let before = s.rows();
    let e = s.apply(json!([s.set_tag("comments", "ok", "www.example.com"), s.set_tag("genre", "Techno", "Deep House")]), false).unwrap_err();
    assert!(e.message().contains("house"), "{}", e.message()); // names the value Serato has now
    assert_eq!(s.rows(), before);
}

#[test]
fn a_field_edited_twice_compares_each_edit_with_seratos_value() {
    let Some(s) = Song::new() else { return };
    s.apply(json!([s.set_tag("genre", "Techno", "house"), s.set_tag("genre", "Melodic Techno", "house")]), false).unwrap();
    assert_eq!(get(&s.rows().1, "genre"), &text("Melodic Techno"));
}

#[test]
fn a_rehearsal_writes_nothing() {
    let Some(s) = Song::new() else { return };
    let before = s.rows();
    s.apply(json!([s.set_tag("genre", "Techno", "house")]), true).unwrap();
    assert_eq!(s.rows(), before);
}

#[test]
fn other_columns_cannot_be_edited() {
    let Some(s) = Song::new() else { return };
    for field in ["artist", "genre_norm", "genre; DROP TABLE asset"] {
        assert!(s.apply(json!([{"type": "setTag", "asset": s.aid, "field": field, "value": "x"}]), false).is_err(), "{field}");
    }
}

// ---------- setColor (test_colors.py) ----------

const CACHE: &str = "CREATE TABLE anonymous_table_90 (container_asset_id INTEGER NOT NULL, asset_id INTEGER NOT NULL, primary_sort BLOB,
    secondary_sort BLOB, fallback_1_sort BLOB, fallback_2_sort BLOB, fallback_3_sort BLOB, fallback_4_sort BLOB,
    fallback_5_sort BLOB, fallback_6_sort BLOB, is_visible INTEGER, list_order INTEGER, PRIMARY KEY (asset_id))";

struct Colors {
    _tmp: Tmp,
    lib: PathBuf,
    a: i64,
    b: i64,
}

impl Colors {
    fn new() -> Option<Colors> {
        crate::i18n::set_zh(false);
        let tmp = tmp_dir("colors");
        let lib = tmp.join("lib");
        if !make_library(&lib) {
            return None;
        }
        let ops: Vec<Value> = ["a", "b"].iter().enumerate().map(|(i, n)| json!({"type": "importTrack", "id": format!("imp{i}"), "path": write_wav(&tmp.join("music").join(format!("{n}.wav")), 1.0).to_string_lossy()})).collect();
        let result = apply_to(&lib, &json!([{"id": "setup", "ops": ops}])).unwrap();
        let (a, b) = (result["imported"]["imp0"].as_i64().unwrap(), result["imported"]["imp1"].as_i64().unwrap());
        let con = connect(&lib).unwrap();
        con.execute("UPDATE main.asset SET color = ? WHERE id = ?", [0x99FFFF, a]).unwrap();
        let ra: i64 = con.query_row("SELECT external_id FROM main.asset WHERE id = ?", [a], |r| r.get(0)).unwrap();
        con.execute("UPDATE db1.asset SET color = ? WHERE id = ?", [0x99FFFF, ra]).unwrap();
        // A list Serato shows sorted by color (cyan = 12), and one sorted by name that must stay as it is.
        con.execute_batch(CACHE).unwrap();
        con.execute_batch(&CACHE.replace("anonymous_table_90", "anonymous_table_91")).unwrap();
        for (table, column) in [("anonymous_table_90", "color"), ("anonymous_table_91", "name")] {
            con.execute("INSERT INTO main.assetlist_context (source_type, source_table, primary_sort_column, is_primary_sort_ascending) VALUES (5, ?, ?, 1)", [table, column]).unwrap();
            let key = if column == "color" { V::Integer(12) } else { text("a") };
            con.execute(&format!("INSERT INTO {table} (container_asset_id, asset_id, primary_sort, list_order) VALUES (1, ?, ?, 1)"), rusqlite::params![a, key]).unwrap();
        }
        drop(con);
        Some(Colors { _tmp: tmp, lib, a, b })
    }

    /// (master color, root color, [sort key in the color list, in the name list])
    fn row(&self, aid: i64) -> (V, V, Vec<Option<V>>) {
        let con = connect(&self.lib).unwrap();
        let (ext, m): (i64, V) = con.query_row("SELECT external_id, color FROM main.asset WHERE id = ?", [aid], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        let r: V = con.query_row("SELECT color FROM db1.asset WHERE id = ?", [ext], |r| r.get(0)).unwrap();
        let keys = ["anonymous_table_90", "anonymous_table_91"].iter().map(|t| con.query_row(&format!("SELECT primary_sort FROM {t} WHERE asset_id = ?"), [aid], |r| r.get::<_, V>(0)).ok()).collect();
        (m, r, keys)
    }

    fn apply(&self, ops: Value) -> Result<Value, super::AErr> {
        apply_to(&self.lib, &json!([{"id": "c", "ops": ops}]))
    }
}

#[test]
fn color_is_written_to_both_files_and_the_color_sorted_list() {
    let Some(c) = Colors::new() else { return };
    let result = c.apply(json!([{"type": "setColor", "asset": c.a, "value": 0xFF9999, "was": 0x99FFFF}, {"type": "setColor", "asset": c.b, "value": 0xBBFF99, "was": null}])).unwrap();
    // red is 3rd in the picker; the name list is left alone
    assert_eq!(c.row(c.a), (V::Integer(0xFF9999), V::Integer(0xFF9999), vec![Some(V::Integer(3)), Some(text("a"))]));
    let (m, r, _) = c.row(c.b);
    assert_eq!((m, r), (V::Integer(0xBBFF99), V::Integer(0xBBFF99)));
    assert!(result["checks"].as_array().unwrap().iter().any(|x| x.as_str().unwrap().contains('2')));
}

#[test]
fn no_color_sorts_last() {
    let Some(c) = Colors::new() else { return };
    c.apply(json!([{"type": "setColor", "asset": c.a, "value": null, "was": 0x99FFFF}])).unwrap();
    assert_eq!(c.row(c.a), (V::Null, V::Null, vec![Some(V::Integer(NO_COLOR_SORT)), Some(text("a"))]));
}

#[test]
fn an_edit_made_when_serato_had_another_color_writes_nothing() {
    let Some(c) = Colors::new() else { return };
    let before = c.row(c.a);
    assert!(c.apply(json!([{"type": "setColor", "asset": c.a, "value": 0xFF9999, "was": null}])).is_err());
    assert_eq!(c.row(c.a), before);
}

#[test]
fn only_colors_of_the_picker() {
    let Some(c) = Colors::new() else { return };
    for value in [json!(0x123456), json!(0x999999), json!("red"), json!(true), json!(-1)] {
        assert!(c.apply(json!([{"type": "setColor", "asset": c.a, "value": value}])).is_err(), "{value}");
    }
}
