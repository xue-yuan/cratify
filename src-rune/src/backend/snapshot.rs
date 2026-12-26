//! Take a consistent, private copy of Serato's library database.
//!
//! Serato DJ 4 keeps its library in master.sqlite (WAL mode). Even a "read-only" SQLite connection
//! writes read-marks into the -shm file, so Serato's files are never opened with SQLite here: only
//! their bytes are copied (the database and its write-ahead log), checked unchanged while copying,
//! and all SQLite work happens on the copy.

use super::{Fail, json as jfile};
use crate::i18n::tr;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// (size, mtime in ns) of each file, None for a missing one.
type Signature = Vec<Option<(u64, i128)>>;

fn signature(paths: &[PathBuf]) -> Signature {
    paths
        .iter()
        .map(|p| {
            let m = std::fs::metadata(p).ok()?;
            Some((m.len(), mtime_ns(&m)))
        })
        .collect()
}

pub fn mtime_ns(m: &std::fs::Metadata) -> i128 {
    match m.modified() {
        Ok(t) => match t.duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_nanos() as i128,
            Err(e) => -(e.duration().as_nanos() as i128),
        },
        Err(_) => 0,
    }
}

fn signature_json(sig: &Signature) -> Value {
    Value::Array(sig.iter().map(|x| x.map_or(Value::Null, |(size, ns)| json!([size, ns as i64]))).collect())
}

fn wal_of(source: &Path) -> PathBuf {
    let mut name = source.file_name().unwrap_or_default().to_os_string();
    name.push("-wal");
    source.with_file_name(name)
}

/// Size and modification time of master.sqlite and its WAL: changes whenever Serato writes.
pub fn source_signature(source: &Path) -> Value {
    signature_json(&signature(&[source.to_path_buf(), wal_of(source)]))
}

pub fn take(data_dir: &Path, source: &Path) -> Result<Value, Fail> {
    take_with(data_dir, source, 6)
}

fn take_with(data_dir: &Path, source: &Path, attempts: u32) -> Result<Value, Fail> {
    if !source.exists() {
        return Err(Fail::Unavailable(tr("snapshot.notFound", &[("path", &source.display())])));
    }
    let src_wal = wal_of(source);
    let work = data_dir.join("snapshot.tmp");
    std::fs::create_dir_all(data_dir).map_err(os)?;
    let mut last_problem = "unknown".to_string();
    for attempt in 0..attempts {
        let _ = std::fs::remove_dir_all(&work);
        std::fs::create_dir(&work).map_err(os)?;
        let copy_db = work.join("master.sqlite");
        let before = signature(&[source.to_path_buf(), src_wal.clone()]);
        std::fs::copy(source, &copy_db).map_err(os)?;
        if src_wal.exists() {
            std::fs::copy(&src_wal, work.join("master.sqlite-wal")).map_err(os)?;
        }
        let after = signature(&[source.to_path_buf(), src_wal.clone()]);
        if before != after {
            last_problem = tr("snapshot.changedWhileCopying", &[]);
            std::thread::sleep(Duration::from_secs_f64(0.4 * f64::from(attempt + 1)));
            continue;
        }
        // Everything below touches only the private copy in `work`.
        let check = settle(&copy_db).map_err(|e| Fail::Unavailable(tr("snapshot.integrityFailed", &[("result", &e)])))?;
        if check != "ok" {
            last_problem = tr("snapshot.integrityFailed", &[("result", &check)]);
            std::thread::sleep(Duration::from_secs_f64(0.4 * f64::from(attempt + 1)));
            continue;
        }
        std::fs::rename(&copy_db, data_dir.join("snapshot.sqlite")).map_err(os)?;
        let _ = std::fs::remove_dir_all(&work);
        let src_meta = std::fs::metadata(source).map_err(os)?;
        let meta = json!({
            "takenAt": iso_now(),
            "source": source.to_string_lossy(),
            "sourceModifiedAt": iso_from_float(mtime_ns(&src_meta)),
            "attempts": attempt + 1,
            // size + mtime of master.sqlite and its WAL, verified unchanged during the copy; the
            // watcher compares the live files against it (Backend::watch)
            "sourceSignature": signature_json(&before),
        });
        jfile::write_plain(&data_dir.join("snapshot.json"), &jfile::dumps(&meta, 2)).map_err(os)?;
        return Ok(meta);
    }
    let _ = std::fs::remove_dir_all(&work);
    Err(Fail::Unavailable(tr("snapshot.inconsistent", &[("problem", &last_problem)])))
}

/// Folds the copied WAL into the copy, leaves it a plain (non-WAL) database and returns its quick_check.
fn settle(copy_db: &Path) -> rusqlite::Result<String> {
    let con = rusqlite::Connection::open(copy_db)?;
    con.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    con.query_row("PRAGMA journal_mode=DELETE", [], |_| Ok(()))?;
    con.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))
}

fn os(e: std::io::Error) -> Fail {
    Fail::Os(e.to_string())
}

/// snapshot.json, or None while there is no snapshot.
pub fn load_meta(data_dir: &Path) -> Option<Value> {
    if !data_dir.join("snapshot.json").exists() || !data_dir.join("snapshot.sqlite").exists() {
        return None;
    }
    jfile::read(&data_dir.join("snapshot.json"))
}

// ---- times as Python's datetime.isoformat() writes them in UTC ----

fn iso_now() -> String {
    let d = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    iso_utc(d.as_secs() as i64, d.subsec_micros())
}

/// A file time as `datetime.fromtimestamp(st_mtime, timezone.utc)`: from the float seconds Python
/// sees, rounded to microseconds.
fn iso_from_float(ns: i128) -> String {
    let secs = ns.div_euclid(1_000_000_000) as i64;
    let f = secs as f64 + (ns.rem_euclid(1_000_000_000) as f64) * 1e-9;
    let whole = f.floor();
    let mut us = ((f - whole) * 1e6).round_ties_even() as i64;
    let mut s = whole as i64;
    if us >= 1_000_000 {
        s += 1;
        us -= 1_000_000;
    }
    iso_utc(s, us as u32)
}

/// "2026-12-26T01:17:03.123456+00:00" (no fraction when it is 0, like Python).
pub fn iso_utc(secs: i64, micros: u32) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let (hh, mm, ss) = (rem / 3600, rem % 3600 / 60, rem % 60);
    let frac = if micros == 0 { String::new() } else { format!(".{micros:06}") };
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}{frac}+00:00")
}

/// Days since 1970-01-01 → (year, month, day) (Howard Hinnant's algorithm).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_times() {
        assert_eq!(iso_utc(0, 0), "1970-01-01T00:00:00+00:00");
        assert_eq!(iso_utc(1_798_247_823, 123_456), "2026-12-26T01:17:03.123456+00:00");
        assert_eq!(iso_utc(951_782_400, 5), "2000-02-29T00:00:00.000005+00:00");
        // datetime.fromtimestamp(1700000000.5, timezone.utc).isoformat()
        assert_eq!(iso_from_float(1_700_000_000_500_000_000), "2023-11-14T22:13:20.500000+00:00");
    }
}
