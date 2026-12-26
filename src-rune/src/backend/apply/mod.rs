//! Apply the plan to Serato DJ 4's library (only while Serato is closed).
//!
//! How Serato 4 stores the local drive's library:
//! - root.sqlite is the drive's own database. master.sqlite mirrors it as location_id = 1, and
//!   Serato opens master with root ATTACHed as "db1" (root's triggers are written against db1.*).
//!   We do the same, so both files change in one transaction and roll back together.
//! - Crates: master.container <-> location_container(location 1).external_container_id <->
//!   db1.container (ids differ between the files). Songs: master.asset.external_id = db1.asset.id.
//!   Crate membership is container_asset in both; each file keeps its own list_order numbering.
//! - db1 rows carry a revision: touched rows get the current db1.serato.revision and the counter
//!   is left alone (both sides are already identical, so Serato has nothing to re-sync).
//! - Master triggers write UI notification rows; they are empty while Serato is closed, so what our
//!   changes added is cleared.
//! - removeTrack does what Serato does on Cmd+Delete (verified by diffing the files): delete the
//!   song's space_asset rows in both files and let the triggers delete the asset; Serato's cached
//!   list tables (anonymous_table_*) lose the song too. importTrack writes what Serato's import
//!   writes; master's asset triggers call two functions that only exist inside Serato, so
//!   equivalents are registered (serato_str_norm, serato_raw_key_string_to_key_type).
//! - setTag / setColor change both files (master's trigger recomputes the search columns: Serato's
//!   own values are put back except the edited field's); setColor also updates the sort key of
//!   Serato's color-sorted cached lists. setCue / setGrid only live in the music file: checked here
//!   and handed on in fileTags. Each op's "was" guards against changes made in Serato meanwhile.
//!
//! Before committing: integrity and foreign-key checks, master and root mirror each other, and
//! every crate's contents equal what the app expected. If anything fails, nothing is written.

mod text;
mod writer;
#[cfg(test)]
mod plan_cases_tests;
#[cfg(test)]
mod tags_colors_tests;

use crate::i18n::{tr, trn};
use rusqlite::Connection;
use rusqlite::functions::FunctionFlags;
use rusqlite::types::{Value as V, ValueRef};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use text::py_list;
use writer::Writer;

use text::{serato_key_type, serato_str_norm};

pub const LOCAL: i64 = 1; // location id of the local drive (root.sqlite)
/// PRAGMA user_version this writer has been verified against (202 = Serato DJ Pro 4.0.x). A newer
/// Serato migrates the files on launch; writing waits until the new schema has been checked.
const KNOWN_SCHEMAS: [i64; 1] = [202];
const NOTIFY_TABLES: [&str; 8] = ["updated_container", "moved_container", "updated_container_tree", "updated_location", "removed_asset", "reordered_container_asset", "spaces_with_new_assets", "updated_container_asset_list_columns"];

/// An apply that stopped: why, for the person (nothing was written).
#[derive(Debug)]
pub enum AErr {
    Apply(String),
    Sql(rusqlite::Error),
}

impl From<rusqlite::Error> for AErr {
    fn from(e: rusqlite::Error) -> AErr {
        AErr::Sql(e)
    }
}

impl AErr {
    pub fn message(&self) -> String {
        match self {
            AErr::Apply(m) => m.clone(),
            AErr::Sql(e) => sql_text(e),
        }
    }
}

/// SQLite's own message (what Python's sqlite3 shows: "database is locked", …).
fn sql_text(e: &rusqlite::Error) -> String {
    match e {
        rusqlite::Error::SqliteFailure(f, Some(msg)) => {
            let _ = f;
            msg.clone()
        }
        other => other.to_string(),
    }
}

fn text_arg(v: ValueRef<'_>) -> Option<String> {
    match v {
        ValueRef::Null => None,
        ValueRef::Text(t) | ValueRef::Blob(t) => Some(String::from_utf8_lossy(t).into_owned()),
        ValueRef::Integer(i) => Some(i.to_string()),
        ValueRef::Real(f) => Some(py_float(f)),
    }
}

/// Python's str(float).
fn py_float(f: f64) -> String {
    let s = serde_json::Number::from_f64(f).map_or_else(|| f.to_string(), |n| n.to_string());
    if s.contains('.') || s.contains('e') || s.contains("inf") || s.contains("NaN") { s } else { format!("{s}.0") }
}

/// Opens master.sqlite with root.sqlite attached as db1, foreign keys on and Serato's functions.
pub fn connect(lib_dir: &Path) -> rusqlite::Result<Connection> {
    let con = Connection::open(lib_dir.join("master.sqlite"))?;
    con.execute_batch("PRAGMA foreign_keys = ON")?;
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    con.create_scalar_function("serato_str_norm", 1, flags, |ctx| Ok(text_arg(ctx.get_raw(0)).map(|s| serato_str_norm(&s))))?;
    con.create_scalar_function("serato_raw_key_string_to_key_type", 1, flags, |ctx| {
        let v = ctx.get_raw(0);
        // str(value or ""): None, 0 and "" are all ""
        let s = match v {
            ValueRef::Integer(0) => String::new(),
            ValueRef::Real(f) if f == 0.0 => String::new(),
            other => text_arg(other).unwrap_or_default(),
        };
        Ok(serato_key_type(&s))
    })?;
    con.execute("ATTACH DATABASE ? AS db1", [lib_dir.join("root.sqlite").to_string_lossy().into_owned()])?;
    Ok(con)
}

pub struct Options<'a> {
    /// crate path (names joined with U+0000) -> song ids (or the plan's "imp-…" ids) expected after.
    pub expected: Option<&'a Map<String, Value>>,
    /// crate path -> child crate names in the expected order.
    pub expected_order: Option<&'a Map<String, Value>>,
    pub dry_run: bool,
    /// Songs whose file was rewritten with another size: (asset, size).
    pub file_sizes: &'a [(i64, u64)],
    /// The time written as time_added (seconds).
    pub now: i64,
    /// Reads what Serato's import stores about a file (afinfo, the title tag).
    pub details: &'a dyn Fn(&str) -> Result<Value, String>,
}

pub fn apply_changes(lib_dir: &Path, changes: &[Value], opts: &Options) -> Result<Value, AErr> {
    let con = connect(lib_dir).map_err(|e| AErr::Apply(tr("applyError.database", &[("error", &sql_text(&e))])))?;
    let result = run(&con, changes, opts);
    if result.is_err() && !con.is_autocommit() {
        let _ = con.execute_batch("ROLLBACK");
    }
    result.map_err(|e| match e {
        // e.g. "database is locked" when Serato starts meanwhile: nothing was written
        AErr::Sql(s) => AErr::Apply(tr("applyError.database", &[("error", &sql_text(&s))])),
        other => other,
    })
}

fn run(con: &Connection, changes: &[Value], opts: &Options) -> Result<Value, AErr> {
    let version = |schema: &str| con.query_row(&format!("PRAGMA {schema}.user_version"), [], |r| r.get::<_, i64>(0));
    let (main_v, root_v) = (version("main")?, version("db1")?);
    if !KNOWN_SCHEMAS.contains(&main_v) || !KNOWN_SCHEMAS.contains(&root_v) {
        let known = KNOWN_SCHEMAS.iter().map(i64::to_string).collect::<Vec<_>>().join(", ");
        return Err(AErr::Apply(tr("check.unknownVersion", &[("main", &main_v), ("root", &root_v), ("known", &known)])));
    }
    con.execute_batch("BEGIN IMMEDIATE")?;
    let mut w = Writer::new(con, opts.now)?;
    let mut before = Vec::new();
    for t in NOTIFY_TABLES {
        before.push((t, w.one_i(&format!("SELECT COUNT(*) FROM main.{t}"), vec![])?.unwrap_or(0)));
    }
    let history_before = w.one_i("SELECT COUNT(*) FROM main.history_entry", vec![])?.unwrap_or(0);
    let mut applied = 0;
    for change in changes {
        for op in change.get("ops").and_then(Value::as_array).into_iter().flatten() {
            let Some(op) = op.as_object() else { continue };
            if let Err(e) = w.run(op, opts.details) {
                let action = op.get("text").filter(|v| text::truthy(Some(v))).or_else(|| op.get("type"));
                return Err(match e {
                    AErr::Apply(m) => AErr::Apply(tr("applyError.actionError", &[("action", &text::py_str(action)), ("error", &m)])),
                    sql => sql,
                });
            }
            applied += 1;
        }
    }
    if !opts.file_sizes.is_empty() {
        w.set_file_sizes(opts.file_sizes)?;
    }
    for (t, n) in &before {
        if *n == 0 {
            con.execute_batch(&format!("DELETE FROM main.{t}"))?; // UI notifications Serato would consume while running
        }
    }

    let mut checks: Vec<String> = Vec::new();
    for schema in ["main", "db1"] {
        let res: String = con.query_row(&format!("PRAGMA {schema}.integrity_check"), [], |r| r.get(0))?;
        if res != "ok" {
            return Err(AErr::Apply(tr("check.integrityFailed", &[("schema", &schema), ("result", &res)])));
        }
    }
    let fk = w.rows("PRAGMA foreign_key_check", vec![])?;
    if !fk.is_empty() {
        let shown: Vec<String> = fk.iter().take(3).map(|r| format!("({})", r.iter().map(py_value).collect::<Vec<_>>().join(", "))).collect();
        return Err(AErr::Apply(tr("check.foreignKeys", &[("rows", &format!("[{}]", shown.join(", ")))])));
    }
    checks.push(tr("check.integrityPassed", &[]));
    if w.one_i("SELECT COUNT(*) FROM main.history_entry", vec![])?.unwrap_or(0) != history_before {
        return Err(AErr::Apply(tr("check.historyChanged", &[])));
    }
    if !w.removed.is_empty() {
        checks.push(trn(w.removed.len() as i64, "check.removedKeptHistory", &[("history", &history_before)]));
    }
    let semi = tr("sep.semicolon", &[]);
    let problems = w.mirror_problems()?;
    if !problems.is_empty() {
        return Err(AErr::Apply(tr("check.mirrorDiffers", &[("problems", &problems.join(&semi))])));
    }
    checks.push(tr("check.mirrorPassed", &[]));
    if !w.tagged.is_empty() {
        let problems = w.tag_problems()?;
        if !problems.is_empty() {
            return Err(AErr::Apply(tr("check.tagsDiffer", &[("problems", &problems.join(&semi))])));
        }
        let songs: std::collections::HashSet<i64> = w.tagged.keys().map(|(a, _)| *a).collect();
        checks.push(trn(songs.len() as i64, "check.tagsPassed", &[]));
    }
    if !w.colored.is_empty() {
        let problems = w.color_problems()?;
        if !problems.is_empty() {
            return Err(AErr::Apply(tr("check.colorsDiffer", &[("problems", &problems.join(&semi))])));
        }
        checks.push(trn(w.colored.len() as i64, "check.colorsPassed", &[]));
    }
    if !w.cued.is_empty() {
        let songs: std::collections::HashSet<i64> = w.cued.keys().map(|(a, _)| *a).collect();
        checks.push(trn(songs.len() as i64, "check.cuesPassed", &[]));
    }
    if !w.gridded.is_empty() {
        checks.push(trn(w.gridded.len() as i64, "check.gridsPassed", &[]));
    }
    if let Some(expected) = opts.expected {
        let actual = w.actual_tree()?;
        // Songs the plan added are listed by their plan id ("imp-…"): the id they got is used.
        let want: Map<String, Value> = expected
            .iter()
            .map(|(k, v)| {
                let mut ids: Vec<Value> = v.as_array().into_iter().flatten().map(|x| match x.as_str() {
                    Some(s) => w.imported.get(s).map_or_else(|| x.clone(), |id| json!(id)),
                    None => x.clone(),
                }).collect();
                ids.sort_by(|a, b| match (a.as_str(), b.as_str()) {
                    (None, None) => a.as_f64().unwrap_or(0.0).total_cmp(&b.as_f64().unwrap_or(0.0)),
                    (None, Some(_)) => std::cmp::Ordering::Less,
                    (Some(_), None) => std::cmp::Ordering::Greater,
                    (Some(x), Some(y)) => x.cmp(y),
                });
                ids.dedup();
                (k.clone(), Value::Array(ids))
            })
            .collect();
        let show = |keys: Vec<&String>| -> Vec<String> { keys.into_iter().map(|k| k.replace('\u{0}', " › ")).collect() };
        let mut missing: Vec<&String> = want.keys().filter(|k| !actual.contains_key(*k)).collect();
        let mut extra: Vec<&String> = actual.keys().filter(|k| !want.contains_key(*k)).collect();
        let mut wrong: Vec<&String> = want.keys().filter(|k| actual.get(*k).is_some_and(|a| Some(&Value::Array(a.iter().map(|x| json!(x)).collect())) != want.get(*k))).collect();
        missing.sort();
        extra.sort();
        wrong.sort();
        if !(missing.is_empty() && extra.is_empty() && wrong.is_empty()) {
            let five = |v: Vec<String>| v.into_iter().take(5).collect::<Vec<_>>();
            let parts: Vec<String> = [
                (!missing.is_empty()).then(|| tr("check.missing", &[("names", &py_list(&five(show(missing.clone()))))])),
                (!extra.is_empty()).then(|| tr("check.extra", &[("names", &py_list(&five(show(extra.clone()))))])),
                (!wrong.is_empty()).then(|| tr("check.different", &[("names", &py_list(&five(show(wrong.clone()))))])),
            ]
            .into_iter()
            .flatten()
            .collect();
            return Err(AErr::Apply(tr("check.cratesDiffer", &[("details", &parts.join(&semi))])));
        }
        checks.push(tr("check.cratesPassed", &[("n", &actual.len())]));
    }
    if let Some(order) = opts.expected_order.filter(|o| !o.is_empty()) {
        let problems = w.order_problems(order)?;
        if !problems.is_empty() {
            return Err(AErr::Apply(tr("check.orderDiffers", &[("problems", &problems.join(&semi))])));
        }
        checks.push(trn(order.len() as i64, "check.orderPassed", &[]));
    }
    if opts.dry_run {
        con.execute_batch("ROLLBACK")?;
    } else {
        con.execute_batch("COMMIT")?;
        // leave the files as a cleanly closed Serato would (committed all the same if this fails)
        let _ = con.query_row("PRAGMA main.wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
    }
    if !w.imported.is_empty() {
        checks.push(trn(w.imported.len() as i64, "check.imported", &[]));
    }
    Ok(json!({
        "ok": true,
        "applied": applied,
        "checks": checks,
        "newIds": ids(&w.new_ids),
        "removed": w.removed,
        "imported": ids(&w.imported),
        "fileTags": w.file_tags()?,
        "dryRun": opts.dry_run,
    }))
}

fn ids(m: &indexmap::IndexMap<String, i64>) -> Value {
    Value::Object(m.iter().map(|(k, v)| (k.clone(), json!(v))).collect())
}

/// Python's repr() of a column value (for the foreign-key message).
fn py_value(v: &V) -> String {
    match v {
        V::Null => "None".into(),
        V::Integer(i) => i.to_string(),
        V::Real(f) => py_float(*f),
        V::Text(t) => py_list(std::slice::from_ref(t)).trim_start_matches('[').trim_end_matches(']').to_string(),
        V::Blob(b) => format!("{b:?}"),
    }
}

// ---------- backups of Serato's databases ----------

/// Copies Serato's database files into a new "<time> <label>" folder (checked byte for byte) with a
/// note on how to put them back.
pub fn backup(lib_dir: &Path, backups_root: &Path, label: &str) -> Result<PathBuf, AErr> {
    let dest = backups_root.join(format!("{} {label}", super::clock::folder_stamp()));
    let os = |e: std::io::Error| AErr::Apply(tr("applyError.fileError", &[("error", &e)]));
    std::fs::create_dir_all(backups_root).map_err(os)?;
    std::fs::create_dir(&dest).map_err(os)?;
    for name in ["master.sqlite", "master.sqlite-wal", "master.sqlite-shm", "root.sqlite", "root.sqlite-journal", "root.sqlite-wal"] {
        let src = lib_dir.join(name);
        if src.exists() {
            copy_with_times(&src, &dest.join(name)).map_err(os)?;
            if !same(&src, &dest.join(name)).map_err(os)? {
                return Err(AErr::Apply(tr("backup.copyMismatch", &[("name", &name)])));
            }
        }
    }
    let readme = dest.join(tr("backup.readmeName", &[]));
    std::fs::write(readme, tr("backup.readme", &[("lib_dir", &lib_dir.display())])).map_err(os)?;
    Ok(dest)
}

/// shutil.copy2: the bytes, permissions and modification time.
fn copy_with_times(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::copy(src, dst)?;
    let meta = std::fs::metadata(src)?;
    if let Ok(t) = meta.modified() {
        std::fs::File::options().write(true).open(dst)?.set_modified(t)?;
    }
    Ok(())
}

fn same(a: &Path, b: &Path) -> std::io::Result<bool> {
    use std::io::Read;
    if std::fs::metadata(a)?.len() != std::fs::metadata(b)?.len() {
        return Ok(false);
    }
    let (mut fa, mut fb) = (std::fs::File::open(a)?, std::fs::File::open(b)?);
    let (mut x, mut y) = (vec![0u8; 1 << 20], vec![0u8; 1 << 20]);
    loop {
        let n = fa.read(&mut x)?;
        let mut m = 0;
        while m < n {
            let k = fb.read(&mut y[m..n])?;
            if k == 0 {
                return Ok(false);
            }
            m += k;
        }
        if n == 0 {
            return Ok(fb.read(&mut y[..1])? == 0);
        }
        if x[..n] != y[..n] {
            return Ok(false);
        }
    }
}

/// Puts a backup's databases back (the caller has checked that Serato is closed).
pub fn restore(lib_dir: &Path, backup_dir: &Path) -> Result<(), AErr> {
    if !backup_dir.join("master.sqlite").exists() || !backup_dir.join("root.sqlite").exists() {
        return Err(AErr::Apply(tr("backup.noDatabase", &[])));
    }
    let os = |e: std::io::Error| AErr::Apply(tr("applyError.fileError", &[("error", &e)]));
    for name in ["master.sqlite-wal", "master.sqlite-shm", "root.sqlite-journal", "root.sqlite-wal"] {
        match std::fs::remove_file(lib_dir.join(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(os(e)),
            _ => {}
        }
    }
    for name in ["master.sqlite", "master.sqlite-wal", "master.sqlite-shm", "root.sqlite"] {
        let src = backup_dir.join(name);
        if src.exists() {
            let tmp = lib_dir.join(format!(".{name}.restore"));
            copy_with_times(&src, &tmp).map_err(os)?;
            std::fs::rename(&tmp, lib_dir.join(name)).map_err(os)?;
        }
    }
    Ok(())
}
