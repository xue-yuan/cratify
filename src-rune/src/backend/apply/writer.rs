//! The plan's operations on Serato's two databases (master.sqlite with root.sqlite attached as db1,
//! as Serato opens them), and the checks before committing. See apply/mod.rs for how Serato 4
//! stores the library.

use super::super::filetags::serato::{CUE_SLOTS, Cue, Marker, same_cue, same_grid};
use super::super::filetags::{cue_json, grid_json};
use super::super::library::path_key;
use super::text::{self, clean_cue, clean_grid, clean_tag, color_sort, file_cue, name_key, py_int, py_str, serato_str_norm, settable_color, truthy};
use super::{AErr, LOCAL};
use crate::i18n::tr;
use indexmap::IndexMap;
use rusqlite::types::Value as V;
use rusqlite::{Connection, params_from_iter};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};

const LIBRARY: &str = "Serato Library";
const TAG_FIELDS: [&str; 2] = ["genre", "comments"];
const TAG_MAX: usize = 1000;
/// master.asset columns that after_asset_update recomputes.
const DERIVED: [&str; 13] = ["file_name_norm", "name_norm", "artist_norm", "album_norm", "genre_norm", "comments_norm", "label_norm", "remixer_norm", "grouping_norm", "composer_norm", "year_norm", "key_norm", "key_value"];
const SORT_SLOTS: [(&str, &str); 8] = [
    ("primary_sort_column", "primary_sort"),
    ("secondary_sort_column", "secondary_sort"),
    ("fallback_1_sort_column", "fallback_1_sort"),
    ("fallback_2_sort_column", "fallback_2_sort"),
    ("fallback_3_sort_column", "fallback_3_sort"),
    ("fallback_4_sort_column", "fallback_4_sort"),
    ("fallback_5_sort_column", "fallback_5_sort"),
    ("fallback_6_sort_column", "fallback_6_sort"),
];

fn ae(m: String) -> AErr {
    AErr::Apply(m)
}

fn int(v: &V) -> Option<i64> {
    match v {
        V::Integer(i) => Some(*i),
        V::Real(f) => Some(*f as i64),
        _ => None,
    }
}

fn s(x: &str) -> V {
    V::Text(x.to_string())
}

fn i(x: i64) -> V {
    V::Integer(x)
}

/// A column value as JSON (as Python's sqlite3 gives it).
fn json_of(v: &V) -> Value {
    match v {
        V::Null => Value::Null,
        V::Integer(i) => json!(i),
        V::Real(f) => json!(f),
        V::Text(t) => json!(t),
        V::Blob(b) => json!(String::from_utf8_lossy(b)),
    }
}

pub struct Writer<'c> {
    pub con: &'c Connection,
    mspace: i64,
    rspace: i64,
    pub mroot: i64,
    rroot: i64,
    rev: V,
    pub now: i64,
    /// The plan's "new-…" ids -> master container ids.
    pub new_ids: IndexMap<String, i64>,
    /// Songs removed by removeTrack: {asset, path, deleteFile}.
    pub removed: Vec<Value>,
    /// importTrack: plan id (or path) -> new master asset id.
    pub imported: IndexMap<String, i64>,
    known_paths: Option<HashSet<String>>,
    tag_was: HashMap<(i64, String), String>,
    pub tagged: IndexMap<(i64, String), String>,
    derived: IndexMap<i64, Vec<(&'static str, V)>>,
    color_was: HashMap<i64, Option<i64>>,
    pub colored: IndexMap<i64, Option<i64>>,
    color_lists: Option<Vec<(String, String)>>,
    pub cued: BTreeMap<(i64, i64), Option<Cue>>,
    cue_was: HashMap<(i64, i64), Option<Cue>>,
    pub gridded: IndexMap<i64, Vec<Marker>>,
    grid_was: HashMap<i64, Vec<Marker>>,
    list_caches: Vec<String>,
}

impl<'c> Writer<'c> {
    pub fn new(con: &'c Connection, now: i64) -> Result<Writer<'c>, AErr> {
        let first = |sql: &str, args: Vec<V>| -> Result<V, AErr> {
            con.query_row(sql, params_from_iter(args), |r| r.get::<_, V>(0)).map_err(AErr::from)
        };
        let mspace = int(&first("SELECT id FROM main.space WHERE name = ?", vec![s(LIBRARY)])?).unwrap_or(0);
        let rspace = int(&first("SELECT id FROM db1.space WHERE name = ?", vec![s(LIBRARY)])?).unwrap_or(0);
        let mroot = int(&first("SELECT id FROM main.container WHERE space_id = ? AND type = 0", vec![i(mspace)])?).unwrap_or(0);
        let rev = first("SELECT revision FROM db1.serato", vec![])?;
        let mut w = Writer {
            con,
            mspace,
            rspace,
            mroot,
            rroot: 0,
            rev,
            now,
            new_ids: IndexMap::new(),
            removed: Vec::new(),
            imported: IndexMap::new(),
            known_paths: None,
            tag_was: HashMap::new(),
            tagged: IndexMap::new(),
            derived: IndexMap::new(),
            color_was: HashMap::new(),
            colored: IndexMap::new(),
            color_lists: None,
            cued: BTreeMap::new(),
            cue_was: HashMap::new(),
            gridded: IndexMap::new(),
            grid_was: HashMap::new(),
            list_caches: Vec::new(),
        };
        w.rroot = w.root_of(mroot)?;
        // Serato's cached asset lists ("All…", search results): anonymous_table_N with an asset_id column.
        let tables = w.rows("SELECT name FROM main.sqlite_master WHERE type = 'table' AND name LIKE 'anonymous\\_table\\_%' ESCAPE '\\'", vec![])?;
        for t in tables {
            let name = match &t[0] {
                V::Text(n) => n.clone(),
                _ => continue,
            };
            if w.columns(&name)?.iter().any(|c| c == "asset_id") {
                w.list_caches.push(name);
            }
        }
        Ok(w)
    }

    // -- lookups --

    pub fn one(&self, sql: &str, args: Vec<V>) -> Result<Option<V>, AErr> {
        let mut st = self.con.prepare(sql)?;
        let mut rows = st.query(params_from_iter(args))?;
        Ok(match rows.next()? {
            Some(r) => Some(r.get::<_, V>(0)?),
            None => None,
        })
    }

    /// The first column of the first row as a number (None: no row, or NULL).
    pub fn one_i(&self, sql: &str, args: Vec<V>) -> Result<Option<i64>, AErr> {
        Ok(self.one(sql, args)?.as_ref().and_then(int))
    }

    pub fn rows(&self, sql: &str, args: Vec<V>) -> Result<Vec<Vec<V>>, AErr> {
        let mut st = self.con.prepare(sql)?;
        let n = st.column_count();
        let mut rows = st.query(params_from_iter(args))?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push((0..n).map(|k| r.get::<_, V>(k)).collect::<Result<Vec<_>, _>>()?);
        }
        Ok(out)
    }

    pub fn exec(&self, sql: &str, args: Vec<V>) -> Result<usize, AErr> {
        Ok(self.con.execute(sql, params_from_iter(args))?)
    }

    /// Inserts and returns the new row's id.
    fn insert(&self, sql: &str, args: Vec<V>) -> Result<i64, AErr> {
        self.exec(sql, args)?;
        Ok(self.con.last_insert_rowid())
    }

    fn columns(&self, table: &str) -> Result<Vec<String>, AErr> {
        Ok(self.rows(&format!("PRAGMA main.table_info('{table}')"), vec![])?.into_iter().filter_map(|r| match r.get(1) {
            Some(V::Text(n)) => Some(n.clone()),
            _ => None,
        }).collect())
    }

    fn root_of(&self, mid: i64) -> Result<i64, AErr> {
        self.one_i("SELECT external_container_id FROM main.location_container WHERE container_id = ? AND location_id = ?", vec![i(mid), i(LOCAL)])?
            .ok_or_else(|| ae(tr("applyError.crateNotInRoot", &[("id", &mid)])))
    }

    fn lc(&self, mid: i64) -> Result<V, AErr> {
        Ok(self.one("SELECT id FROM main.location_container WHERE container_id = ? AND location_id = ?", vec![i(mid), i(LOCAL)])?.unwrap_or(V::Null))
    }

    /// A crate by its id or the plan's "new-…" id.
    pub fn crate_ref(&self, r: Option<&Value>, allow_root: bool) -> Result<i64, AErr> {
        let mid = match r {
            Some(Value::String(id)) => self.new_ids.get(id).copied(),
            Some(Value::Number(n)) => n.as_i64(),
            _ => None,
        };
        let Some(mid) = mid else {
            return Err(ae(tr("applyError.crateNotFound", &[("ref", &py_str(r))])));
        };
        let row = self.rows("SELECT space_id, type FROM main.container WHERE id = ?", vec![i(mid)])?;
        let ok = row.first().is_some_and(|r| int(&r[0]) == Some(self.mspace) && (int(&r[1]) == Some(1) || (allow_root && mid == self.mroot)));
        if !ok {
            return Err(ae(tr("applyError.crateGone", &[("id", &mid)])));
        }
        Ok(mid)
    }

    /// (root asset id, master space_asset id, root space_asset id) for a library song.
    fn asset(&self, aid: i64) -> Result<(i64, i64, i64), AErr> {
        let rasset = self.one_i("SELECT external_id FROM main.asset WHERE id = ? AND location_id = ?", vec![i(aid), i(LOCAL)])?;
        let msa = self.one_i("SELECT id FROM main.space_asset WHERE asset_id = ? AND space_id = ?", vec![i(aid), i(self.mspace)])?;
        let rsa = match rasset {
            Some(r) => self.one_i("SELECT id FROM db1.space_asset WHERE asset_id = ? AND space_id = ?", vec![i(r), i(self.rspace)])?,
            None => None,
        };
        match (rasset, msa, rsa) {
            (Some(a), Some(b), Some(c)) => Ok((a, b, c)),
            _ => Err(ae(tr("applyError.songNotInLibrary", &[("id", &aid)]))),
        }
    }

    fn asset_id(&self, op: &Map<String, Value>) -> Result<i64, AErr> {
        py_int(op.get("asset")).ok_or_else(|| ae(format!("invalid asset: {}", py_str(op.get("asset")))))
    }

    /// The crate under `mparent` with this name, compared as the app compares names.
    fn sibling_named(&self, mparent: i64, name: &str, except: Option<i64>) -> Result<Option<i64>, AErr> {
        let key = name_key(name);
        for r in self.rows("SELECT id, name FROM main.container WHERE parent_id = ? AND type = 1", vec![i(mparent)])? {
            let (cid, cname) = (int(&r[0]), match &r[1] {
                V::Text(t) => t.clone(),
                _ => String::new(),
            });
            if cid != except && name_key(&cname) == key {
                return Ok(cid);
            }
        }
        Ok(None)
    }

    fn name_taken(&self, mparent: i64, name: &str, except: Option<i64>) -> Result<bool, AErr> {
        Ok(self.sibling_named(mparent, name, except)?.is_some())
    }

    fn next_order(&self, schema: &str, parent: i64) -> Result<i64, AErr> {
        Ok(self.one_i(&format!("SELECT MAX(list_order) FROM {schema}.container WHERE parent_id = ?"), vec![i(parent)])?.filter(|&x| x != 0).unwrap_or(0) + 1)
    }

    fn subtree(&self, mid: i64) -> Result<Vec<i64>, AErr> {
        let (mut out, mut todo) = (Vec::new(), vec![mid]);
        while let Some(cur) = todo.pop() {
            out.push(cur);
            todo.extend(self.rows("SELECT id FROM main.container WHERE parent_id = ?", vec![i(cur)])?.iter().filter_map(|r| int(&r[0])));
        }
        Ok(out)
    }

    fn members(&self, mid: i64) -> Result<Vec<i64>, AErr> {
        let lc = self.lc(mid)?;
        Ok(self.rows("SELECT asset_id FROM main.container_asset WHERE location_container_id = ? ORDER BY list_order", vec![lc])?.iter().filter_map(|r| int(&r[0])).collect())
    }

    fn parent_of(&self, mid: i64) -> Result<Option<i64>, AErr> {
        self.one_i("SELECT parent_id FROM main.container WHERE id = ?", vec![i(mid)])
    }

    fn name_of(&self, mid: i64) -> Result<String, AErr> {
        Ok(match self.one("SELECT name FROM main.container WHERE id = ?", vec![i(mid)])? {
            Some(V::Text(t)) => t,
            _ => String::new(),
        })
    }

    // -- operations --

    fn create(&mut self, op: &Map<String, Value>) -> Result<(), AErr> {
        let mparent = self.crate_ref(op.get("parent"), true)?;
        let name = super::super::filetags::py_strip(&py_str(op.get("name"))).to_string();
        if name.is_empty() {
            return Err(ae(tr("applyError.emptyName", &[])));
        }
        if self.name_taken(mparent, &name, None)? {
            return Err(ae(tr("applyError.nameTakenNamed", &[("name", &name)])));
        }
        let rparent = self.root_of(mparent)?;
        let r_order = self.next_order("db1", rparent)?;
        let rid = self.insert(
            "INSERT INTO db1.container (revision, parent_id, name, type, list_order, space_id, time_added, expanded, portable_id, color) VALUES (?, ?, ?, 1, ?, ?, ?, 0, '', 0)",
            vec![self.rev.clone(), i(rparent), s(&name), i(r_order), i(self.rspace), i(self.now)],
        )?;
        let m_order = self.next_order("main", mparent)?;
        let mid = self.insert(
            "INSERT INTO main.container (parent_id, name, type, list_order, space_id, time_added, expanded, portable_id, color) VALUES (?, ?, 1, ?, ?, ?, 0, '', 0)",
            vec![i(mparent), s(&name), i(m_order), i(self.mspace), i(self.now)],
        )?;
        self.exec("INSERT INTO main.location_container (container_id, location_id, external_container_id) VALUES (?, ?, ?)", vec![i(mid), i(LOCAL), i(rid)])?;
        self.new_ids.insert(py_str(op.get("id")), mid);
        Ok(())
    }

    fn rename(&mut self, op: &Map<String, Value>) -> Result<(), AErr> {
        let mid = self.crate_ref(op.get("crate"), false)?;
        let name = super::super::filetags::py_strip(&py_str(op.get("name"))).to_string();
        if name.is_empty() {
            return Err(ae(tr("applyError.emptyName", &[])));
        }
        let mparent = self.parent_of(mid)?.unwrap_or(-1);
        if self.name_taken(mparent, &name, Some(mid))? {
            return Err(ae(tr("applyError.nameTakenAtLevel", &[("name", &name)])));
        }
        self.exec("UPDATE main.container SET name = ? WHERE id = ?", vec![s(&name), i(mid)])?;
        let rid = self.root_of(mid)?;
        self.exec("UPDATE db1.container SET name = ?, revision = ? WHERE id = ?", vec![s(&name), self.rev.clone(), i(rid)])?;
        Ok(())
    }

    fn move_crate(&mut self, op: &Map<String, Value>) -> Result<(), AErr> {
        let mid = self.crate_ref(op.get("crate"), false)?;
        let mparent = self.crate_ref(op.get("parent"), true)?;
        if self.subtree(mid)?.contains(&mparent) {
            return Err(ae(tr("applyError.cannotMoveIntoItself", &[])));
        }
        let name = self.name_of(mid)?;
        if self.name_taken(mparent, &name, Some(mid))? {
            return Err(ae(tr("applyError.nameTakenInTarget", &[("name", &name)])));
        }
        let (rid, rparent) = (self.root_of(mid)?, self.root_of(mparent)?);
        if !op.contains_key("before") {
            // plans from before crates could be placed: to the end of the level, as always
            let r_order = self.next_order("db1", rparent)?;
            self.exec("UPDATE db1.container SET parent_id = ?, list_order = ?, revision = ? WHERE id = ?", vec![i(rparent), i(r_order), self.rev.clone(), i(rid)])?;
            let m_order = self.next_order("main", mparent)?;
            self.exec("UPDATE main.container SET parent_id = ?, list_order = ? WHERE id = ?", vec![i(mparent), i(m_order), i(mid)])?;
            return Ok(());
        }
        // Placed just before the sibling `before` (None or no longer a sibling: last). Each file
        // renumbers that level 1..N on its own; only a crate that changes parent gets a new revision.
        let mut mbefore = None;
        if op.get("before").is_some_and(|b| !b.is_null()) {
            mbefore = self.crate_ref(op.get("before"), false).ok();
            if let Some(b) = mbefore
                && (b == mid || self.parent_of(b)? != Some(mparent))
            {
                mbefore = None;
            }
        }
        if self.parent_of(mid)? != Some(mparent) {
            self.exec("UPDATE db1.container SET parent_id = ?, revision = ? WHERE id = ?", vec![i(rparent), self.rev.clone(), i(rid)])?;
            self.exec("UPDATE main.container SET parent_id = ? WHERE id = ?", vec![i(mparent), i(mid)])?;
        }
        self.place("main", mid, mparent, mbefore)?;
        let mut rbefore = None;
        if let Some(b) = mbefore {
            // a crate with no root counterpart (only songs from other drives): placed last in root
            rbefore = self.one_i("SELECT external_container_id FROM main.location_container WHERE container_id = ? AND location_id = ?", vec![i(b), i(LOCAL)])?;
        }
        self.place("db1", rid, rparent, rbefore)
    }

    /// Renumbers the children of `parent` 1..N with `cid` just before `before` (None: last).
    fn place(&self, schema: &str, cid: i64, parent: i64, before: Option<i64>) -> Result<(), AErr> {
        let mut rest: Vec<i64> = self.rows(&format!("SELECT id FROM {schema}.container WHERE parent_id = ? AND id != ? ORDER BY list_order, id"), vec![i(parent), i(cid)])?.iter().filter_map(|r| int(&r[0])).collect();
        let at = before.and_then(|b| rest.iter().position(|&x| x == b)).unwrap_or(rest.len());
        rest.insert(at, cid);
        for (n, x) in rest.iter().enumerate() {
            let n = n as i64 + 1;
            self.exec(&format!("UPDATE {schema}.container SET list_order = ? WHERE id = ? AND list_order IS NOT ?"), vec![i(n), i(*x), i(n)])?;
        }
        Ok(())
    }

    fn delete(&mut self, mid: i64) -> Result<(), AErr> {
        let mids = self.subtree(mid)?;
        let rids = mids.iter().map(|&x| self.root_of(x)).collect::<Result<Vec<_>, _>>()?;
        // Foreign keys cascade to location_container, container_asset, keep-alive and metadata rows.
        let marks = |n: usize| vec!["?"; n].join(",");
        self.exec(&format!("DELETE FROM db1.container WHERE id IN ({})", marks(rids.len())), rids.iter().map(|&x| i(x)).collect())?;
        self.exec(&format!("DELETE FROM main.container WHERE id IN ({})", marks(mids.len())), mids.iter().map(|&x| i(x)).collect())?;
        Ok(())
    }

    fn merge(&mut self, op: &Map<String, Value>) -> Result<(), AErr> {
        let (src, dst) = (self.crate_ref(op.get("from"), false)?, self.crate_ref(op.get("into"), false)?);
        if self.subtree(src)?.contains(&dst) {
            // itself or one of its child crates: merging would delete the target
            return Err(ae(tr("applyError.cannotMergeIntoItself", &[])));
        }
        self.merge_into(src, dst)
    }

    fn merge_into(&mut self, src: i64, dst: i64) -> Result<(), AErr> {
        let mut have: HashSet<i64> = self.members(dst)?.into_iter().collect();
        for aid in self.members(src)? {
            if have.insert(aid) {
                self.add_to(dst, aid)?;
            }
        }
        for r in self.rows("SELECT id, name FROM main.container WHERE parent_id = ? AND type = 1", vec![i(src)])? {
            let child = int(&r[0]).unwrap_or(0);
            let name = match &r[1] {
                V::Text(t) => t.clone(),
                _ => String::new(),
            };
            match self.sibling_named(dst, &name, None)? {
                Some(clash) => self.merge_into(child, clash)?,
                None => {
                    let mut op = Map::new();
                    op.insert("crate".into(), json!(child));
                    op.insert("parent".into(), json!(dst));
                    self.move_crate(&op)?;
                }
            }
        }
        self.delete(src)
    }

    fn add(&mut self, op: &Map<String, Value>) -> Result<(), AErr> {
        let mid = self.crate_ref(op.get("crate"), false)?;
        let aid = self.asset_id(op)?;
        self.add_to(mid, aid)
    }

    fn add_to(&mut self, mid: i64, aid: i64) -> Result<(), AErr> {
        let (_, msa, rsa) = self.asset(aid)?;
        let (rid, lc) = (self.root_of(mid)?, self.lc(mid)?);
        if self.one("SELECT id FROM db1.container_asset WHERE container_id = ? AND space_asset_id = ?", vec![i(rid), i(rsa)])?.is_some() {
            return Ok(()); // already in the crate
        }
        let r_order = self.one_i("SELECT MAX(list_order) FROM db1.container_asset WHERE container_id = ?", vec![i(rid)])?.filter(|&x| x != 0).unwrap_or(0) + 1;
        let rca = self.insert("INSERT INTO db1.container_asset (revision, container_id, space_asset_id, list_order, time_added) VALUES (?, ?, ?, ?, ?)", vec![self.rev.clone(), i(rid), i(rsa), i(r_order), i(self.now)])?;
        let m_order = self.one_i("SELECT MAX(list_order) FROM main.container_asset WHERE location_container_id = ?", vec![lc.clone()])?.filter(|&x| x != 0).unwrap_or(0) + 1;
        self.exec(
            "INSERT INTO main.container_asset (asset_id, location_container_id, space_asset_id, external_container_asset_id, list_order, time_added) VALUES (?, ?, ?, ?, ?, ?)",
            vec![i(aid), lc, i(msa), i(rca), i(m_order), i(self.now)],
        )?;
        Ok(())
    }

    /// Adds a file to the local Serato Library like Serato's import, minus what its analysis fills in.
    fn import_track(&mut self, op: &Map<String, Value>, details: &dyn Fn(&str) -> Result<Value, String>) -> Result<(), AErr> {
        let path = py_str(op.get("path"));
        if !path.starts_with('/') || path.starts_with("/Volumes/") {
            return Err(ae(tr("applyError.importInternalOnly", &[("path", &path)])));
        }
        let Ok(meta) = std::fs::metadata(&path) else {
            return Err(ae(tr("applyError.fileNotFound", &[("path", &path)])));
        };
        let mut op = op.clone();
        if !op.contains_key("fileSize") {
            // from the app: read the details now (same numbers in the rehearsal and the real write)
            let d = details(&path).map_err(ae)?;
            for (k, v) in d.as_object().into_iter().flatten() {
                op.insert(k.clone(), v.clone());
            }
        }
        let mtime = super::super::snapshot::mtime_ns(&meta).div_euclid(1_000_000_000) as i64;
        if Some(meta.len() as i64) != py_int(op.get("fileSize")) || Some(mtime) != py_int(op.get("mtime")) {
            return Err(ae(tr("applyError.fileChanged", &[("path", &path)])));
        }
        let pid = path[1..].to_string();
        // The unique indexes compare bytes (ignoring case only); compare normalised as well.
        if self.known_paths.is_none() {
            let mut known: HashSet<String> = HashSet::new();
            for r in self.rows("SELECT portable_id FROM db1.asset", vec![])?.iter().chain(self.rows("SELECT portable_id FROM main.asset WHERE location_id = ?", vec![i(LOCAL)])?.iter()) {
                if let V::Text(p) = &r[0] {
                    known.insert(path_key(p));
                }
            }
            self.known_paths = Some(known);
        }
        if self.known_paths.as_ref().is_some_and(|k| k.contains(&path_key(&pid))) {
            return Err(ae(tr("applyError.alreadyInSerato", &[("path", &path)])));
        }
        let base = super::super::library::basename(&path).to_string();
        let ext = super::super::library::ext_lower(&base).unwrap_or_default();
        let stem = if ext.is_empty() { base.clone() } else { base[..base.len() - ext.len() - 1].to_string() };
        let float_or_null = |v: Option<&Value>| if truthy(v) { v.and_then(Value::as_f64).map_or(V::Null, V::Real) } else { V::Null };
        let length = if truthy(op.get("lengthMs")) { py_int(op.get("lengthMs")).map_or(V::Null, V::Integer) } else { V::Null };
        let name = if truthy(op.get("name")) { py_str(op.get("name")) } else { stem };
        let values: Vec<(&str, V)> = vec![
            ("portable_id", s(&pid)),
            ("file_name", s(&base)),
            ("file_size", i(meta.len() as i64)),
            ("file_bit_rate", float_or_null(op.get("bitRate"))),
            ("file_sample_rate", float_or_null(op.get("sampleRate"))),
            ("type", s("audio")),
            ("format", s(if ext == "aif" { "aiff" } else { &ext })),
            ("name", s(&name)),
            ("length_ms", length),
            ("time_added", i(self.now)),
            ("time_modified", i(self.now)), // Serato's import stores the import time here, not the file's date
        ];
        let cols = values.iter().map(|(c, _)| *c).collect::<Vec<_>>().join(", ");
        let marks = vec!["?"; values.len()].join(", ");
        let args: Vec<V> = values.iter().map(|(_, v)| v.clone()).collect();
        let rasset = self.insert(&format!("INSERT INTO db1.asset (revision, {cols}) VALUES (?, {marks})"), std::iter::once(self.rev.clone()).chain(args.clone()).collect())?;
        self.exec("INSERT INTO db1.space_asset (asset_id, space_id) VALUES (?, ?)", vec![i(rasset), i(self.rspace)])?;
        let mid = self.insert(&format!("INSERT INTO main.asset (external_id, location_id, {cols}) VALUES (?, ?, {marks})"), [i(rasset), i(LOCAL)].into_iter().chain(args).collect())?;
        self.exec("INSERT INTO main.space_asset (asset_id, space_id) VALUES (?, ?)", vec![i(mid), i(self.mspace)])?;
        let key = if truthy(op.get("id")) { py_str(op.get("id")) } else { path.clone() };
        self.imported.insert(key, mid);
        if let Some(k) = self.known_paths.as_mut() {
            k.insert(path_key(&pid));
        }
        if op.get("crate").is_some_and(|c| !c.is_null()) {
            let c = self.crate_ref(op.get("crate"), false)?;
            self.add_to(c, mid)?;
        }
        Ok(())
    }

    fn remove(&mut self, op: &Map<String, Value>) -> Result<(), AErr> {
        let mid = self.crate_ref(op.get("crate"), false)?;
        let aid = self.asset_id(op)?;
        let (_, msa, rsa) = self.asset(aid)?;
        let rid = self.root_of(mid)?;
        self.exec("DELETE FROM db1.container_asset WHERE container_id = ? AND space_asset_id = ?", vec![i(rid), i(rsa)])?;
        let lc = self.lc(mid)?;
        self.exec("DELETE FROM main.container_asset WHERE location_container_id = ? AND space_asset_id = ?", vec![lc, i(msa)])?;
        Ok(())
    }

    fn relocate(&mut self, op: &Map<String, Value>) -> Result<(), AErr> {
        let aid = self.asset_id(op)?;
        let path = py_str(op.get("path"));
        if !path.starts_with('/') || path.starts_with("/Volumes/") {
            return Err(ae(tr("applyError.relocateLocalOnly", &[("path", &path)])));
        }
        if !std::path::Path::new(&path).is_file() {
            return Err(ae(tr("applyError.relocateMissing", &[("path", &path)])));
        }
        let (rasset, _, _) = self.asset(aid)?;
        let pid = path[1..].to_string();
        // Another record on the same file, also when it spells the path in another Unicode form or case.
        let key = path_key(&pid);
        let taken = self.rows("SELECT portable_id FROM db1.asset WHERE id <> ?", vec![i(rasset)])?.iter().any(|r| matches!(&r[0], V::Text(p) if path_key(p) == key));
        if taken {
            return Err(ae(tr("applyError.relocateTaken", &[("path", &path)])));
        }
        self.exec("UPDATE main.asset SET portable_id = ? WHERE id = ? AND location_id = ?", vec![s(&pid), i(aid), i(LOCAL)])?;
        self.exec("UPDATE db1.asset SET portable_id = ?, revision = ? WHERE id = ?", vec![s(&pid), self.rev.clone(), i(rasset)])?;
        if let Some(k) = self.known_paths.as_mut() {
            k.insert(key); // a song added later in the plan must not take this file either
        }
        Ok(())
    }

    fn remove_track(&mut self, op: &Map<String, Value>) -> Result<(), AErr> {
        let aid = self.asset_id(op)?;
        let (rasset, _, _) = self.asset(aid)?; // must be a song of the local Serato Library
        let pid = match self.one("SELECT portable_id FROM main.asset WHERE id = ?", vec![i(aid)])? {
            Some(V::Text(p)) => p,
            _ => String::new(),
        };
        // Every space the song is in, so the triggers delete the asset itself.
        self.exec("DELETE FROM db1.space_asset WHERE asset_id = ?", vec![i(rasset)])?;
        self.exec("DELETE FROM main.space_asset WHERE asset_id = ?", vec![i(aid)])?;
        for t in self.list_caches.clone() {
            self.exec(&format!("DELETE FROM main.'{t}' WHERE asset_id = ?"), vec![i(aid)])?;
        }
        let left = self.one_i("SELECT COUNT(*) FROM main.asset WHERE id = ?", vec![i(aid)])?.unwrap_or(0) + self.one_i("SELECT COUNT(*) FROM db1.asset WHERE id = ?", vec![i(rasset)])?.unwrap_or(0);
        if left != 0 {
            return Err(ae(tr("applyError.removeIncomplete", &[("id", &aid)])));
        }
        self.removed.push(json!({"asset": aid, "path": format!("/{pid}"), "deleteFile": truthy(op.get("deleteFile"))}));
        Ok(())
    }

    /// Takes a song out of the Serato Library but keeps it where else Serato has it.
    fn leave_library(&mut self, op: &Map<String, Value>) -> Result<(), AErr> {
        let aid = self.asset_id(op)?;
        let (rasset, msa, rsa) = self.asset(aid)?;
        if self.one_i("SELECT COUNT(*) FROM main.space_asset WHERE asset_id = ? AND id != ?", vec![i(aid), i(msa)])?.unwrap_or(0) == 0 {
            return Err(ae(tr("applyError.libraryOnlySong", &[("id", &aid)])));
        }
        self.exec("DELETE FROM db1.space_asset WHERE id = ?", vec![i(rsa)])?;
        self.exec("DELETE FROM main.space_asset WHERE id = ?", vec![i(msa)])?;
        for t in self.list_caches.clone() {
            self.exec(&format!("DELETE FROM main.'{t}' WHERE asset_id = ?"), vec![i(aid)])?;
        }
        if self.one_i("SELECT COUNT(*) FROM main.asset WHERE id = ?", vec![i(aid)])?.unwrap_or(0) == 0 || self.one_i("SELECT COUNT(*) FROM db1.asset WHERE id = ?", vec![i(rasset)])?.unwrap_or(0) == 0 {
            return Err(ae(tr("applyError.wouldDelete", &[("id", &aid)])));
        }
        Ok(())
    }

    pub fn song_label(&self, aid: i64) -> Result<String, AErr> {
        let row = self.rows("SELECT artist, name, file_name FROM main.asset WHERE id = ?", vec![i(aid)])?;
        let Some(r) = row.first() else { return Ok(format!("#{aid}")) };
        let text = |v: &V| match v {
            V::Text(t) if !t.is_empty() => Some(t.clone()),
            _ => None,
        };
        let title = text(&r[1]).or_else(|| text(&r[2])).unwrap_or_else(|| format!("#{aid}"));
        Ok(match text(&r[0]) {
            Some(artist) => format!("{artist} – {title}"),
            None => title,
        })
    }

    /// Sets a song's genre or comment in both files.
    fn set_tag(&mut self, op: &Map<String, Value>) -> Result<(), AErr> {
        let field = match op.get("field").and_then(Value::as_str) {
            Some(f) if TAG_FIELDS.contains(&f) => f.to_string(),
            _ => return Err(ae(tr("applyError.tagField", &[("field", &py_str(op.get("field")))]))),
        };
        let aid = self.asset_id(op)?;
        let (rasset, _, _) = self.asset(aid)?;
        let value = clean_tag(op.get("value"));
        if value.chars().count() > TAG_MAX {
            return Err(ae(tr("applyError.tagTooLong", &[("n", &TAG_MAX)])));
        }
        let key = (aid, field.clone());
        if !self.tag_was.contains_key(&key) {
            let was = match self.one(&format!("SELECT {field} FROM main.asset WHERE id = ?"), vec![i(aid)])? {
                Some(V::Text(t)) => t,
                _ => String::new(),
            };
            self.tag_was.insert(key.clone(), was);
        }
        if op.contains_key("was") {
            let seen = match op.get("was") {
                v if !truthy(v) => Some(String::new()),
                Some(Value::String(s)) => Some(s.clone()),
                _ => None,
            };
            let now = self.tag_was[&key].clone();
            if seen.as_deref() != Some(now.as_str()) {
                let song = self.song_label(aid)?;
                let k = if field == "genre" { "applyError.tagChanged" } else { "applyError.commentChanged" };
                return Err(ae(tr(k, &[("song", &song), ("now", &now)])));
            }
        }
        if !self.derived.contains_key(&aid) {
            // Serato's own values, read before this plan touched the song
            let row = self.rows(&format!("SELECT {} FROM main.asset WHERE id = ?", DERIVED.join(", ")), vec![i(aid)])?;
            let row = row.into_iter().next().unwrap_or_default();
            self.derived.insert(aid, DERIVED.iter().copied().zip(row).collect());
        }
        self.exec(&format!("UPDATE main.asset SET {field} = ? WHERE id = ?"), vec![s(&value), i(aid)])?;
        self.tagged.insert(key, value.clone());
        // The trigger recomputed all of them; Serato's are put back, except the search text of the edited fields.
        let keep = self.kept_columns(aid);
        let before = &self.derived[&aid];
        let sets = keep.iter().map(|c| format!("{c} = ?")).collect::<Vec<_>>().join(", ");
        let mut args: Vec<V> = keep.iter().map(|c| before.iter().find(|(k, _)| k == c).map_or(V::Null, |(_, v)| v.clone())).collect();
        args.push(i(aid));
        self.exec(&format!("UPDATE main.asset SET {sets} WHERE id = ?"), args)?;
        self.exec(&format!("UPDATE db1.asset SET {field} = ?, revision = ? WHERE id = ?"), vec![s(&value), self.rev.clone(), i(rasset)])?;
        Ok(())
    }

    fn kept_columns(&self, aid: i64) -> Vec<&'static str> {
        let edited: HashSet<String> = self.tagged.keys().filter(|(a, _)| *a == aid).map(|(_, f)| format!("{f}_norm")).collect();
        DERIVED.iter().copied().filter(|c| !edited.contains(*c)).collect()
    }

    /// Every edited song has the new value in both files, its search text for it, and nothing else changed.
    pub fn tag_problems(&self) -> Result<Vec<String>, AErr> {
        let mut problems = Vec::new();
        for ((aid, field), value) in &self.tagged {
            let row = self.rows(&format!("SELECT external_id, {field}, {field}_norm FROM main.asset WHERE id = ?"), vec![i(*aid)])?;
            let Some(r) = row.first() else { continue }; // removed later in the plan
            let rvalue = self.one(&format!("SELECT {field} FROM db1.asset WHERE id = ?"), vec![r[0].clone()])?;
            if r[1] != s(value) || rvalue != Some(s(value)) || r[2] != s(&serato_str_norm(value)) {
                problems.push(tr("check.tagDiffers", &[("song", &self.song_label(*aid)?)]));
            }
        }
        for (aid, before) in &self.derived {
            let keep = self.kept_columns(*aid);
            let row = self.rows(&format!("SELECT {} FROM main.asset WHERE id = ?", keep.join(", ")), vec![i(*aid)])?;
            if let Some(r) = row.first() {
                let want: Vec<V> = keep.iter().map(|c| before.iter().find(|(k, _)| k == c).map_or(V::Null, |(_, v)| v.clone())).collect();
                if *r != want {
                    problems.push(tr("check.tagSideEffect", &[("song", &self.song_label(*aid)?)]));
                }
            }
        }
        problems.truncate(20);
        Ok(problems)
    }

    /// Serato's cached lists that sort by color: (table, its sort column for the color).
    fn color_lists(&mut self) -> Result<Vec<(String, String)>, AErr> {
        if let Some(c) = &self.color_lists {
            return Ok(c.clone());
        }
        let mut found = Vec::new();
        let ctx: HashSet<String> = self.columns("assetlist_context")?.into_iter().collect();
        if ctx.contains("source_table") {
            let present: Vec<&str> = SORT_SLOTS.iter().map(|(c, _)| *c).filter(|c| ctx.contains(*c)).collect();
            // (Python zipped these with the full slot list, so a missing column shifts the pairing; kept.)
            for row in self.rows(&format!("SELECT source_table, {} FROM main.assetlist_context", present.join(", ")), vec![])? {
                let V::Text(table) = &row[0] else { continue };
                let digits = table.strip_prefix("anonymous_table_").is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()));
                if table.is_empty() || !digits {
                    continue;
                }
                let have: HashSet<String> = self.columns(table)?.into_iter().collect();
                for ((_, slot), column) in SORT_SLOTS.iter().zip(&row[1..]) {
                    if matches!(column, V::Text(c) if c == "color") && have.contains(*slot) && have.contains("asset_id") {
                        found.push((table.clone(), slot.to_string()));
                    }
                }
            }
        }
        self.color_lists = Some(found.clone());
        Ok(found)
    }

    /// Sets a song's color in both files and in Serato's lists sorted by color.
    fn set_color(&mut self, op: &Map<String, Value>) -> Result<(), AErr> {
        let aid = self.asset_id(op)?;
        let (rasset, _, _) = self.asset(aid)?;
        let value = match op.get("value") {
            None | Some(Value::Null) => None,
            Some(v) if (v.is_i64() || v.is_u64()) && v.as_i64().is_some_and(settable_color) => v.as_i64(),
            other => return Err(ae(tr("applyError.colorUnknown", &[("value", &py_str(other))]))),
        };
        if !self.color_was.contains_key(&aid) {
            let was = self.one_i("SELECT color FROM main.asset WHERE id = ?", vec![i(aid)])?;
            self.color_was.insert(aid, was);
        }
        if op.contains_key("was") {
            let seen = match op.get("was") {
                None | Some(Value::Null) => Some(None),
                Some(v) if v.is_i64() || v.is_u64() => Some(v.as_i64()),
                _ => None,
            };
            let now = self.color_was[&aid];
            if seen != Some(now) {
                let shown = now.map_or("–".to_string(), |c| format!("#{c:06X}"));
                return Err(ae(tr("applyError.colorChanged", &[("song", &self.song_label(aid)?), ("now", &shown)])));
            }
        }
        let v = value.map_or(V::Null, V::Integer);
        self.exec("UPDATE main.asset SET color = ? WHERE id = ?", vec![v.clone(), i(aid)])?;
        self.exec("UPDATE db1.asset SET color = ?, revision = ? WHERE id = ?", vec![v, self.rev.clone(), i(rasset)])?;
        let key = color_sort(value);
        for (table, slot) in self.color_lists()? {
            self.exec(&format!("UPDATE main.'{table}' SET {slot} = ? WHERE asset_id = ?"), vec![i(key), i(aid)])?;
        }
        self.colored.insert(aid, value);
        Ok(())
    }

    /// Every recolored song has its color in both files and the matching sort key in Serato's lists.
    pub fn color_problems(&mut self) -> Result<Vec<String>, AErr> {
        let mut problems = Vec::new();
        let lists = self.color_lists()?;
        for (aid, value) in self.colored.clone() {
            let row = self.rows("SELECT external_id, color FROM main.asset WHERE id = ?", vec![i(aid)])?;
            let Some(r) = row.first() else { continue }; // removed later in the plan
            let key = color_sort(value);
            let mut stale = false;
            for (t, slot) in &lists {
                if self.one_i(&format!("SELECT COUNT(*) FROM main.'{t}' WHERE asset_id = ? AND {slot} IS NOT ?"), vec![i(aid), i(key)])?.unwrap_or(0) != 0 {
                    stale = true;
                }
            }
            let v = value.map_or(V::Null, V::Integer);
            let rcolor = self.one("SELECT color FROM db1.asset WHERE id = ?", vec![r[0].clone()])?.unwrap_or(V::Null);
            if r[1] != v || rcolor != v || stale {
                problems.push(tr("check.colorDiffers", &[("song", &self.song_label(aid)?)]));
            }
        }
        problems.truncate(20);
        Ok(problems)
    }

    /// Sets or removes one hot cue of a song: checked here, written into the file later.
    fn set_cue(&mut self, op: &Map<String, Value>) -> Result<(), AErr> {
        let aid = self.asset_id(op)?;
        self.asset(aid)?; // must be a song of the local Serato Library
        let slot = op.get("slot").filter(|v| v.is_i64() || v.is_u64()).and_then(Value::as_i64).filter(|s| (0..CUE_SLOTS).contains(s));
        let Some(slot) = slot else {
            return Err(ae(tr("applyError.cueSlot", &[("slot", &py_str(op.get("slot")))])));
        };
        let value = op.get("value");
        let cue = clean_cue(value);
        if value.is_some_and(|v| !v.is_null()) && cue.is_none() {
            return Err(ae(tr("applyError.cueInvalid", &[("slot", &(slot + 1))])));
        }
        let key = (aid, slot);
        if !self.cue_was.contains_key(&key) && op.contains_key("was") {
            self.cue_was.insert(key, file_cue(op.get("was")));
        }
        self.cued.insert(key, cue);
        Ok(())
    }

    /// Sets a song's beatgrid: checked here, written into the file later.
    fn set_grid(&mut self, op: &Map<String, Value>) -> Result<(), AErr> {
        let aid = self.asset_id(op)?;
        self.asset(aid)?;
        let (grid, was) = (clean_grid(op.get("value")), clean_grid(op.get("was")));
        let (Some(grid), Some(was)) = (grid, was) else {
            return Err(ae(tr("applyError.gridInvalid", &[("song", &self.song_label(aid)?)])));
        };
        self.grid_was.entry(aid).or_insert(was);
        if self.one_i("SELECT is_beatgrid_locked FROM main.asset WHERE id = ?", vec![i(aid)])?.unwrap_or(0) != 0 {
            return Err(ae(tr("applyError.gridLocked", &[("song", &self.song_label(aid)?)])));
        }
        self.gridded.insert(aid, grid);
        Ok(())
    }

    /// What to write into the music files: {asset, path, song, genre?, comments?, color?, cues?,
    /// cuesWas?, trackColor?, grid?, gridWas?} with the final values.
    pub fn file_tags(&self) -> Result<Vec<Value>, AErr> {
        let mut out: IndexMap<i64, Map<String, Value>> = IndexMap::new();
        for ((aid, field), value) in &self.tagged {
            out.entry(*aid).or_default().insert(field.clone(), json!(value));
        }
        for (aid, value) in &self.colored {
            out.entry(*aid).or_default().insert("color".into(), json!(value));
        }
        for (&(aid, slot), cue) in &self.cued {
            let was = self.cue_was.get(&(aid, slot));
            if let Some(w) = was
                && same_cue(w.as_ref(), cue.as_ref())
            {
                continue; // back to what the file has: nothing to write
            }
            let track_color = self.one("SELECT color FROM main.asset WHERE id = ?", vec![i(aid)])?.map_or(Value::Null, |v| json_of(&v));
            let item = out.entry(aid).or_default();
            let cue_v = cue.as_ref().map_or(Value::Null, |c| cue_json(None, c));
            push(item, "cues", json!({"slot": slot, "cue": cue_v}));
            if let Some(w) = was {
                push(item, "cuesWas", json!({"slot": slot, "cue": w.as_ref().map_or(Value::Null, |c| cue_json(None, c))}));
            }
            item.insert("trackColor".into(), track_color);
        }
        for (aid, grid) in &self.gridded {
            let was = &self.grid_was[aid];
            if same_grid(Some(grid), Some(was)) {
                continue;
            }
            let item = out.entry(*aid).or_default();
            item.insert("grid".into(), grid_json(grid));
            item.insert("gridWas".into(), grid_json(was));
        }
        let mut items = Vec::new();
        for (aid, fields) in out {
            let pid = self.one("SELECT portable_id FROM main.asset WHERE id = ? AND location_id = ?", vec![i(aid), i(LOCAL)])?;
            if let Some(V::Text(pid)) = pid {
                // still in the library
                let mut m = Map::new();
                m.insert("asset".into(), json!(aid));
                m.insert("path".into(), json!(format!("/{pid}")));
                m.insert("song".into(), json!(self.song_label(aid)?));
                m.extend(fields);
                items.push(Value::Object(m));
            }
        }
        Ok(items)
    }

    /// Songs whose file grew or shrank because its tag was rewritten: the new size in both files.
    pub fn set_file_sizes(&self, sizes: &[(i64, u64)]) -> Result<(), AErr> {
        for &(aid, size) in sizes {
            let (rasset, _, _) = self.asset(aid)?;
            self.exec("UPDATE main.asset SET file_size = ? WHERE id = ?", vec![i(size as i64), i(aid)])?;
            self.exec("UPDATE db1.asset SET file_size = ?, revision = ? WHERE id = ?", vec![i(size as i64), self.rev.clone(), i(rasset)])?;
        }
        Ok(())
    }

    pub fn run(&mut self, op: &Map<String, Value>, details: &dyn Fn(&str) -> Result<Value, String>) -> Result<(), AErr> {
        match op.get("type").and_then(Value::as_str) {
            Some("createCrate") => self.create(op),
            Some("renameCrate") => self.rename(op),
            Some("moveCrate") => self.move_crate(op),
            Some("deleteCrate") => {
                let mid = self.crate_ref(op.get("crate"), false)?;
                self.delete(mid)
            }
            Some("mergeCrate") => self.merge(op),
            Some("add") => self.add(op),
            Some("remove") => self.remove(op),
            Some("relocate") => self.relocate(op),
            Some("removeTrack") => self.remove_track(op),
            Some("importTrack") => self.import_track(op, details),
            Some("leaveLibrary") => self.leave_library(op),
            Some("setTag") => self.set_tag(op),
            Some("setColor") => self.set_color(op),
            Some("setCue") => self.set_cue(op),
            Some("setGrid") => self.set_grid(op),
            _ => Err(ae(tr("applyError.unsupported", &[("kind", &py_str(op.get("type")))]))),
        }
    }

    // -- verification --

    /// Crate path (names joined with U+0000) -> sorted song ids, read from master like the app reads it.
    pub fn actual_tree(&self) -> Result<IndexMap<String, Vec<i64>>, AErr> {
        let rows = self.rows("SELECT id, parent_id, name FROM main.container WHERE space_id = ? AND type = 1 AND id NOT IN (SELECT container_id FROM main.smart_crate_rules)", vec![i(self.mspace)])?;
        let by_id: HashMap<i64, (Option<i64>, String)> = rows
            .iter()
            .filter_map(|r| Some((int(&r[0])?, (int(&r[1]), match &r[2] {
                V::Text(t) => t.clone(),
                _ => String::new(),
            }))))
            .collect();
        fn path(id: i64, by_id: &HashMap<i64, (Option<i64>, String)>) -> String {
            let (parent, name) = &by_id[&id];
            match parent {
                Some(p) if by_id.contains_key(p) => format!("{}\u{0}{name}", path(*p, by_id)),
                _ => name.clone(),
            }
        }
        let mut out: IndexMap<String, Vec<i64>> = IndexMap::new();
        for r in &rows {
            if let Some(id) = int(&r[0]) {
                out.entry(path(id, &by_id)).or_default();
            }
        }
        for r in self.rows("SELECT lc.container_id, ca.asset_id FROM main.container_asset ca JOIN main.location_container lc ON lc.id = ca.location_container_id", vec![])? {
            if let (Some(cid), Some(aid)) = (int(&r[0]), int(&r[1]))
                && by_id.contains_key(&cid)
            {
                out.entry(path(cid, &by_id)).or_default().push(aid);
            }
        }
        for v in out.values_mut() {
            v.sort_unstable();
            v.dedup();
        }
        Ok(out)
    }

    /// Master id of the crate at this path ("" is the top level).
    pub(super) fn by_path(&self, key: &str) -> Result<Option<i64>, AErr> {
        let mut mid = self.mroot;
        if key.is_empty() {
            return Ok(Some(mid));
        }
        for name in key.split('\u{0}') {
            match self.one_i(
                "SELECT id FROM main.container WHERE parent_id = ? AND name = ? AND space_id = ? AND type = 1 AND id NOT IN (SELECT container_id FROM main.smart_crate_rules)",
                vec![i(mid), s(name), i(self.mspace)],
            )? {
                Some(m) => mid = m,
                None => return Ok(None),
            }
        }
        Ok(Some(mid))
    }

    /// For each level the plan reordered: master lists the crates in the expected order, and root agrees.
    pub fn order_problems(&self, expected: &Map<String, Value>) -> Result<Vec<String>, AErr> {
        let mut problems = Vec::new();
        for (key, want) in expected {
            let label = if key.is_empty() { tr("check.topLevel", &[]) } else { key.replace('\u{0}', " › ") };
            let Some(mparent) = self.by_path(key)? else {
                problems.push(tr("check.levelMissing", &[("level", &label)]));
                continue;
            };
            let rows = self.rows(
                "SELECT c.id, c.name FROM main.container c WHERE c.parent_id = ? AND c.space_id = ? AND c.type = 1 AND c.id NOT IN (SELECT container_id FROM main.smart_crate_rules) ORDER BY c.list_order, c.id",
                vec![i(mparent), i(self.mspace)],
            )?;
            let names: Vec<Value> = rows.iter().map(|r| json_of(&r[1])).collect();
            if Some(&names) != want.as_array() {
                problems.push(tr("check.levelOrder", &[("level", &label)]));
                continue;
            }
            let mut r_orders: Vec<Option<i64>> = Vec::new();
            for r in &rows {
                let mid = int(&r[0]).unwrap_or(0);
                if let Some(rid) = self.one_i("SELECT external_container_id FROM main.location_container WHERE container_id = ? AND location_id = ?", vec![i(mid), i(LOCAL)])? {
                    r_orders.push(self.one_i("SELECT list_order FROM db1.container WHERE id = ?", vec![i(rid)])?);
                }
            }
            if r_orders.windows(2).any(|w| match (w[0], w[1]) {
                (Some(a), Some(b)) => b <= a,
                _ => true,
            }) {
                problems.push(tr("check.levelRootOrder", &[("level", &label)]));
            }
        }
        Ok(problems)
    }

    /// Master's view of the local drive must equal root.sqlite's.
    pub fn mirror_problems(&self) -> Result<Vec<String>, AErr> {
        let mut problems = Vec::new();
        let rows = self.rows(
            "SELECT c.id, c.parent_id, c.name, lc.id, lc.external_container_id FROM main.container c LEFT JOIN main.location_container lc ON lc.container_id = c.id AND lc.location_id = ? WHERE c.space_id = ? AND c.type = 1",
            vec![i(LOCAL), i(self.mspace)],
        )?;
        let mut mapped: Vec<i64> = Vec::new();
        for r in rows {
            let (mid, mparent, name, lc, rid) = (int(&r[0]).unwrap_or(0), int(&r[1]), json_of(&r[2]), r[3].clone(), int(&r[4]));
            let name_s = name.as_str().unwrap_or("").to_string();
            let Some(rid) = rid else { continue }; // crates that only hold songs from other drives
            mapped.push(rid);
            let rr = self.rows("SELECT parent_id, name, type, space_id FROM db1.container WHERE id = ?", vec![i(rid)])?;
            let Some(rr) = rr.first() else {
                problems.push(tr("check.rootCrateMissing", &[("mid", &mid), ("rid", &rid)]));
                continue;
            };
            if json_of(&rr[1]) != name || int(&rr[2]) != Some(1) || int(&rr[3]) != Some(self.rspace) {
                problems.push(tr("check.crateNameDiffers", &[("name", &name_s)]));
            }
            if (mparent != Some(self.mroot) || int(&rr[0]) != Some(self.rroot))
                && self.one_i("SELECT external_container_id FROM main.location_container WHERE container_id = ? AND location_id = ?", vec![mparent.map_or(V::Null, V::Integer), i(LOCAL)])? != int(&rr[0])
            {
                problems.push(tr("check.crateParentDiffers", &[("name", &name_s)]));
            }
            let m_set: HashSet<Option<i64>> = self.rows("SELECT a.external_id FROM main.container_asset ca JOIN main.asset a ON a.id = ca.asset_id WHERE ca.location_container_id = ?", vec![lc.clone()])?.iter().map(|x| int(&x[0])).collect();
            let r_set: HashSet<Option<i64>> = self.rows("SELECT sa.asset_id FROM db1.container_asset ca JOIN db1.space_asset sa ON sa.id = ca.space_asset_id WHERE ca.container_id = ?", vec![i(rid)])?.iter().map(|x| int(&x[0])).collect();
            if m_set != r_set {
                problems.push(tr("check.crateCountDiffers", &[("name", &name_s), ("m", &m_set.len()), ("r", &r_set.len())]));
            }
            let dangling = self
                .one_i(
                    "SELECT COUNT(*) FROM main.container_asset ca WHERE ca.location_container_id = ? AND ca.external_container_asset_id NOT IN (SELECT id FROM db1.container_asset WHERE container_id = ?)",
                    vec![lc, i(rid)],
                )?
                .unwrap_or(0);
            if dangling != 0 {
                problems.push(tr("check.crateRowsUnmatched", &[("name", &name_s), ("n", &dangling)]));
            }
        }
        let marks = if mapped.is_empty() { "NULL".to_string() } else { vec!["?"; mapped.len()].join(",") };
        let orphans = self.one_i(&format!("SELECT COUNT(*) FROM db1.container WHERE space_id = ? AND type = 1 AND id NOT IN ({marks})"), std::iter::once(i(self.rspace)).chain(mapped.iter().map(|&x| i(x))).collect())?.unwrap_or(0);
        if orphans != 0 {
            problems.push(tr("check.rootExtraCrates", &[("n", &orphans)]));
        }
        let m_assets: HashSet<Option<i64>> = self.rows("SELECT external_id FROM main.asset WHERE location_id = ?", vec![i(LOCAL)])?.iter().map(|x| int(&x[0])).collect();
        let r_assets: HashSet<Option<i64>> = self.rows("SELECT id FROM db1.asset", vec![])?.iter().map(|x| int(&x[0])).collect();
        if m_assets != r_assets {
            problems.push(tr("check.songListsDiffer", &[("m", &m_assets.difference(&r_assets).count()), ("r", &r_assets.difference(&m_assets).count())]));
        }
        problems.truncate(20);
        Ok(problems)
    }
}

fn push(item: &mut Map<String, Value>, key: &str, v: Value) {
    match item.get_mut(key) {
        Some(Value::Array(a)) => a.push(v),
        _ => {
            item.insert(key.into(), json!([v]));
        }
    }
}

#[allow(unused_imports)]
use text as _text;
