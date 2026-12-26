//! Move files to the macOS Trash (never deletes outright), and bring them back.
//!
//! Uses NSFileManager.trashItemAtURL through JavaScript for Automation (osascript): no Finder
//! automation permission is needed and no trash sound plays. Finder's "Put Back" may not know about
//! these items, so every move is logged to trash_log.jsonl with its original path and size, and
//! restore() uses that log to move files back.

use super::{clock, json as jfile, proc};
use crate::i18n::t;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

const JXA: &str = r"
ObjC.import('Foundation');
function run(argv) {
  const fm = $.NSFileManager.defaultManager;
  const out = [];
  for (const p of argv) {
    // The resulting-URL out-parameter crashes osascript, so it is not requested.
    const err = $();
    const ok = fm.trashItemAtURLResultingItemURLError($.NSURL.fileURLWithPath(p), null, err);
    out.push(ok ? { path: p, ok: true } : { path: p, ok: false, error: err.isNil() ? 'unknown error' : ObjC.unwrap(err.localizedDescription) });
  }
  return JSON.stringify(out);
}
";
const BATCH: usize = 100;

unsafe extern "C" {
    fn getuid() -> u32;
}

fn home() -> PathBuf {
    crate::server::home()
}

/// Where macOS puts `path` when it is trashed: the drive's own .Trashes/<uid> for a file on another
/// drive, else the home Trash (both for a file on a drive, the drive's first).
fn trash_dirs(path: &str) -> Vec<PathBuf> {
    trash_dirs_in(path, &home().join(".Trash"), is_mount)
}

/// trash_dirs with the home Trash and the mount check given (tests use their own).
fn trash_dirs_in(path: &str, home_trash: &Path, is_mount: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() >= 2 && parts[0] == "Volumes" {
        let drive = PathBuf::from(format!("/Volumes/{}", parts[1]));
        if is_mount(&drive) {
            // SAFETY: getuid has no preconditions.
            dirs.push(drive.join(".Trashes").join(unsafe { getuid() }.to_string()));
        }
    }
    dirs.push(home_trash.to_path_buf());
    dirs
}

/// Path.is_mount(): on another device than its parent.
fn is_mount(p: &Path) -> bool {
    match (std::fs::metadata(p), p.parent().map(std::fs::metadata)) {
        (Ok(a), Some(Ok(b))) => a.dev() != b.dev() || a.ino() == b.ino(),
        _ => false,
    }
}

pub fn move_to_trash(paths: &[String], log_path: &Path, sizes: &HashMap<String, u64>) -> Vec<Value> {
    let mut results: Vec<Value> = Vec::new();
    for batch in paths.chunks(BATCH) {
        let mut args: Vec<&str> = vec!["-l", "JavaScript", "-e", JXA];
        args.extend(batch.iter().map(String::as_str));
        let (parsed, error) = match proc::run_args("osascript", &args, Duration::from_secs(120)) {
            Ok(out) => {
                let parsed = if out.status.success() { serde_json::from_slice::<Value>(&out.stdout).ok().and_then(|v| v.as_array().cloned()) } else { None };
                let err = out.stderr_text().trim().to_string();
                (parsed, if err.is_empty() { format!("osascript exit {}", out.status.code().unwrap_or(-1)) } else { err })
            }
            Err(e) => (None, e.to_string()),
        };
        results.extend(parsed.unwrap_or_else(|| batch.iter().map(|p| json!({"path": p, "ok": false, "error": error})).collect()));
    }
    for r in &mut results {
        let size = r.get("path").and_then(Value::as_str).and_then(|p| sizes.get(p)).copied();
        r["size"] = json!(size);
    }
    log(log_path, "trash", &results);
    results
}

fn log(log_path: &Path, action: &str, results: &[Value]) {
    let at = clock::log_stamp();
    let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log_path) else { return };
    for r in results {
        let mut line = Map::new();
        line.insert("at".into(), json!(at));
        line.insert("action".into(), json!(action));
        for (k, v) in r.as_object().into_iter().flatten() {
            line.insert(k.clone(), v.clone());
        }
        let _ = writeln!(f, "{}", jfile::dumps(&Value::Object(line), 0));
    }
}

/// The latest successful trash entry per original path (dropped again once restored).
fn trashed_entries(log_path: &Path) -> HashMap<String, Value> {
    let mut latest = HashMap::new();
    let Ok(text) = std::fs::read_to_string(log_path) else { return latest };
    for line in text.lines() {
        let Ok(e) = serde_json::from_str::<Value>(line) else { continue };
        if e.get("ok") != Some(&json!(true)) && !e.get("ok").is_some_and(|v| v.as_bool() == Some(true) || v.as_i64().is_some_and(|n| n != 0)) {
            continue;
        }
        let Some(path) = e.get("path").and_then(Value::as_str).map(str::to_string) else { continue };
        match e.get("action").and_then(Value::as_str).unwrap_or("trash") {
            "trash" => {
                latest.insert(path, e);
            }
            "restore" => {
                latest.remove(&path);
            }
            _ => {}
        }
    }
    latest
}

enum Find {
    Found(PathBuf),
    NotThere,
    NoPermission,
}

fn find_in_trash(dirs: Vec<PathBuf>, path: &str, size: Option<u64>) -> Find {
    for trash in dirs {
        match find_in(&trash, path, size) {
            Ok(Some(p)) => return Find::Found(p),
            Ok(None) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {} // a drive that never had anything trashed
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return Find::NoPermission,
            Err(_) => {}
        }
    }
    Find::NotThere
}

fn find_in(trash: &Path, path: &str, size: Option<u64>) -> std::io::Result<Option<PathBuf>> {
    let name = super::library::basename(path);
    let exact = trash.join(name);
    if exact.is_file() && size.is_none_or(|s| std::fs::metadata(&exact).is_ok_and(|m| m.len() == s)) {
        return Ok(Some(exact));
    }
    // A same-named item was already in the Trash, so macOS renamed this one ("name 2.mp3", …).
    let (stem, ext) = match super::library::ext_lower(name) {
        Some(e) => (&name[..name.len() - e.len() - 1], &name[name.len() - e.len() - 1..]),
        None => (name, ""),
    };
    let mut candidates: Vec<(i128, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(trash)? {
        let Ok(entry) = entry else { continue };
        let n = entry.file_name().to_string_lossy().into_owned();
        let Ok(m) = std::fs::metadata(entry.path()) else { continue };
        if m.is_file() && n.starts_with(stem) && n.ends_with(ext) && size.is_none_or(|s| m.len() == s) {
            candidates.push((i128::from(m.ctime()) * 1_000_000_000 + i128::from(m.ctime_nsec()), entry.path()));
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    Ok(candidates.into_iter().next().map(|(_, p)| p))
}

pub fn restore(paths: &[String], log_path: &Path) -> Vec<Value> {
    restore_from(paths, log_path, &trash_dirs)
}

/// restore, looking in the Trash folders `dirs` gives for each file.
fn restore_from(paths: &[String], log_path: &Path, dirs: &dyn Fn(&str) -> Vec<PathBuf>) -> Vec<Value> {
    let trashed = trashed_entries(log_path);
    let mut results = Vec::new();
    for p in paths {
        let Some(entry) = trashed.get(p) else {
            results.push(json!({"path": p, "ok": false, "error": t("trash.noRecord")}));
            continue;
        };
        if Path::new(p).exists() {
            results.push(json!({"path": p, "ok": false, "error": t("trash.nameTaken")}));
            continue;
        }
        let found = match find_in_trash(dirs(p), p, entry.get("size").and_then(Value::as_u64)) {
            Find::Found(f) => f,
            Find::NoPermission => {
                results.push(json!({"path": p, "ok": false, "error": t("trash.noPermission")}));
                continue;
            }
            Find::NotThere => {
                results.push(json!({"path": p, "ok": false, "error": t("trash.notInTrash")}));
                continue;
            }
        };
        let moved = std::fs::create_dir_all(super::library::dirname(p)).and_then(|_| std::fs::rename(&found, p));
        results.push(match moved {
            Ok(()) => json!({"path": p, "ok": true}),
            Err(e) => json!({"path": p, "ok": false, "error": e.to_string()}),
        });
    }
    let ok: Vec<Value> = results.iter().filter(|r| r["ok"] == json!(true)).cloned().collect();
    log(log_path, "restore", &ok);
    results
}

#[cfg(test)]
mod tests {
    //! Putting trashed files back: from the home Trash, and from an external drive's own Trash
    //! (.Trashes/<uid>), from tests/test_trash.py (on folders of the test's own).

    use super::*;
    use crate::backend::testlib::tmp_dir;

    fn uid() -> String {
        // SAFETY: getuid has no preconditions.
        unsafe { getuid() }.to_string()
    }

    /// Pretends macOS moved `original` to `place` (renamed to `name` if given), logged as the app does.
    fn trashed(log_path: &Path, original: &Path, place: &Path, name: Option<&str>) {
        std::fs::create_dir_all(place).unwrap();
        let name = name.map_or_else(|| original.file_name().unwrap().to_string_lossy().into_owned(), str::to_string);
        std::fs::write(place.join(name), b"audio").unwrap();
        let mut text = std::fs::read_to_string(log_path).unwrap_or_default();
        text.push_str(&format!("{}\n", json!({"action": "trash", "path": original.to_string_lossy(), "ok": true, "size": 5})));
        std::fs::write(log_path, text).unwrap();
    }

    #[test]
    fn from_the_home_trash_also_when_macos_renamed_it() {
        let root = tmp_dir("trash");
        let (home_trash, log_path) = (root.join("home-trash"), root.join("trash_log.jsonl"));
        let song = root.join("music").join("a.mp3");
        trashed(&log_path, &song, &home_trash, Some("a 2.mp3"));
        let p = song.to_string_lossy().into_owned();
        assert_eq!(restore_from(&[p.clone()], &log_path, &|_| vec![home_trash.clone()]), vec![json!({"path": p, "ok": true})]);
        assert_eq!(std::fs::read(&song).unwrap(), b"audio");
    }

    #[test]
    fn from_an_external_drives_own_trash() {
        let root = tmp_dir("trash");
        let (home_trash, log_path) = (root.join("home-trash"), root.join("trash_log.jsonl"));
        std::fs::create_dir_all(&home_trash).unwrap();
        let drive = root.join("Volumes").join("DJ SSD");
        let song = drive.join("Music").join("b.mp3");
        let drive_trash = drive.join(".Trashes").join(uid());
        trashed(&log_path, &song, &drive_trash, None);
        let got = restore_from(&[song.to_string_lossy().into_owned()], &log_path, &|_| vec![drive_trash.clone(), home_trash.clone()]);
        assert_eq!(got[0]["ok"], json!(true), "{got:?}");
        assert_eq!(std::fs::read(&song).unwrap(), b"audio");
    }

    #[test]
    fn the_drives_trash_comes_first_for_a_file_on_a_drive() {
        let home_trash = PathBuf::from("/Users/x/.Trash");
        let mounted = |p: &Path| p == Path::new("/Volumes/DJ SSD");
        assert_eq!(trash_dirs_in("/Users/x/Music/a.mp3", &home_trash, mounted), vec![home_trash.clone()]);
        assert_eq!(trash_dirs_in("/Volumes/DJ SSD/Music/a.mp3", &home_trash, mounted), vec![PathBuf::from("/Volumes/DJ SSD/.Trashes").join(uid()), home_trash.clone()]);
        assert_eq!(trash_dirs_in("/Volumes/Gone/a.mp3", &home_trash, mounted), vec![home_trash.clone()]); // not a mounted drive
    }

    #[test]
    fn a_drive_that_never_trashed_anything_is_skipped() {
        let root = tmp_dir("trash");
        let (home_trash, log_path) = (root.join("home-trash"), root.join("trash_log.jsonl"));
        let song = root.join("music").join("c.mp3");
        trashed(&log_path, &song, &home_trash, None);
        let nowhere = root.join("nowhere").join(".Trashes").join("501");
        let got = restore_from(&[song.to_string_lossy().into_owned()], &log_path, &|_| vec![nowhere.clone(), home_trash.clone()]);
        assert_eq!(got[0]["ok"], json!(true), "{got:?}");
    }
}
