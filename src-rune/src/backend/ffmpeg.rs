//! Which ffmpeg to use: the one chosen in Settings (settings.json "ffmpegPath"), else one found on
//! its own (on PATH or in Homebrew's bin folders: an app started by Finder has a short PATH). It is
//! looked up on every use, so an ffmpeg installed while Cratify is open is found without restarting.
//!
//! A chosen path must answer `-version` as ffmpeg. Homebrew links bin/ffmpeg to
//! Cellar/ffmpeg/<version>/bin/ffmpeg and the file dialog can return the Cellar path, which `brew
//! upgrade` removes, so such a path is saved as the link.

use super::musicfolders::{applescript_quote, expanduser};
use super::{Fail, proc, settings};
use crate::i18n::tr;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::ffi::CString;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

const KEY: &str = "ffmpegPath";
const SEARCH_PATHS: &[&str] = &["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"];

pub struct Ffmpeg {
    chosen: Mutex<Option<String>>,
    /// (real path, mtime) -> version (None: not ffmpeg).
    versions: Mutex<HashMap<(String, i128), Option<String>>>,
    /// Finds an ffmpeg nobody chose (found; tests give their own).
    find: Box<dyn Fn() -> Option<String> + Send + Sync>,
}

unsafe extern "C" {
    fn access(path: *const std::ffi::c_char, mode: std::ffi::c_int) -> std::ffi::c_int;
}

/// os.access(path, os.X_OK)
fn executable(path: &str) -> bool {
    let Ok(c) = CString::new(path) else { return false };
    // SAFETY: `c` is a valid NUL-terminated string for the duration of the call.
    unsafe { access(c.as_ptr(), 1) == 0 }
}

pub fn runnable(path: &str) -> bool {
    Path::new(path).is_file() && executable(path)
}

/// shutil.which(name) on the process's PATH.
fn which(name: &str) -> Option<String> {
    let path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into());
    path.split(':').filter(|d| !d.is_empty()).map(|d| format!("{}/{name}", d.trim_end_matches('/'))).find(|p| runnable(p))
}

/// An ffmpeg found without being chosen: on PATH, else in Homebrew's bin folders.
pub fn found() -> Option<String> {
    which("ffmpeg").or_else(|| SEARCH_PATHS.iter().find(|p| runnable(p)).map(|p| p.to_string()))
}

impl Ffmpeg {
    pub fn load(data_dir: &Path) -> Ffmpeg {
        let chosen = settings::read(data_dir).get(KEY).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
        Ffmpeg { chosen: Mutex::new(chosen), versions: Mutex::new(HashMap::new()), find: Box::new(found) }
    }

    fn chosen(&self) -> Option<String> {
        self.chosen.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The ffmpeg to use now (None: there is none).
    pub fn current(&self) -> Option<String> {
        match self.chosen() {
            Some(c) if runnable(&c) => Some(c),
            _ => (self.find)(),
        }
    }

    /// ffmpeg's version ("9.0.2"), or None when `path` is not an ffmpeg that runs.
    pub fn version(&self, path: &str) -> Option<String> {
        let real = std::fs::canonicalize(path).ok()?.to_string_lossy().into_owned();
        let meta = std::fs::metadata(&real).ok()?;
        let key = (real, super::snapshot::mtime_ns(&meta));
        if let Some(v) = self.versions.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
            return v.clone();
        }
        // Not cached when it does not run: it may work next time.
        let out = proc::run_args(path, &["-hide_banner", "-version"], Duration::from_secs(10)).ok()?;
        let text = out.stdout_text();
        let v = text.strip_prefix("ffmpeg version ").and_then(|rest| rest.split_whitespace().next()).filter(|v| !v.is_empty()).map(str::to_string);
        self.versions.lock().unwrap_or_else(|e| e.into_inner()).insert(key, v.clone());
        v
    }

    pub fn status(&self) -> Value {
        let path = self.current();
        let chosen = self.chosen();
        let chosen_ok = chosen.is_some() && path == chosen;
        json!({
            "path": path,
            "version": path.as_deref().and_then(|p| self.version(p)),
            "source": path.as_ref().map(|_| if chosen_ok { "chosen" } else { "found" }),
            "chosen": chosen,
            "chosenMissing": chosen.is_some() && !chosen_ok,
        })
    }

    /// Uses `path` from now on (None: go back to finding ffmpeg on its own).
    pub fn choose(&self, data_dir: &Path, path: Option<&str>) -> Result<(), Fail> {
        let path = match path {
            None => None,
            Some(p) => {
                let p = expanduser(p.trim());
                if !p.starts_with('/') {
                    return Err(Fail::BadRequest(tr("ffmpeg.notFullPath", &[("path", &p)])));
                }
                if !runnable(&p) {
                    return Err(Fail::BadRequest(tr("ffmpeg.notFound", &[("path", &p)])));
                }
                if self.version(&p).is_none() {
                    return Err(Fail::BadRequest(tr("ffmpeg.notFfmpeg", &[("path", &p)])));
                }
                Some(stable(&p))
            }
        };
        settings::update(data_dir, &[(KEY, json!(path))]).map_err(|e| Fail::Os(e.to_string()))?;
        *self.chosen.lock().unwrap_or_else(|e| e.into_inner()) = path;
        Ok(())
    }
}

/// A Homebrew Cellar path as the link to it in the prefix's bin folder, which survives upgrades.
pub fn stable(path: &str) -> String {
    // (.+)/Cellar/<name>/<version>/bin/ffmpeg
    let Some(prefix_end) = path.rfind("/Cellar/") else { return path.to_string() };
    let (prefix, rest) = (&path[..prefix_end], &path[prefix_end + "/Cellar/".len()..]);
    let segs: Vec<&str> = rest.split('/').collect();
    if prefix.is_empty() || segs.len() != 4 || segs[0].is_empty() || segs[1].is_empty() || segs[2] != "bin" || segs[3] != "ffmpeg" {
        return path.to_string();
    }
    let link = format!("{prefix}/bin/ffmpeg");
    match (std::fs::canonicalize(&link), std::fs::canonicalize(path)) {
        (Ok(a), Ok(b)) if a == b => link,
        _ => path.to_string(),
    }
}

/// Asks with the macOS file dialog (osascript, so no extra permission). None when cancelled.
pub fn ask() -> Option<String> {
    let prompt = applescript_quote(&tr("ffmpeg.choosePrompt", &[]));
    let start = ["/opt/homebrew/bin", "/usr/local/bin"].into_iter().find(|d| Path::new(d).is_dir());
    let place = start.map(|s| format!(" default location (POSIX file \"{s}\")")).unwrap_or_default();
    let script = format!("POSIX path of (choose file with prompt {prompt}{place})");
    let done = proc::run_args("osascript", &["-e", "activate", "-e", &script], Duration::from_secs(900)).ok()?;
    let path = done.stdout_text().trim().to_string();
    (done.status.success() && !path.is_empty()).then_some(path)
}

#[cfg(test)]
mod tests {
    //! Which ffmpeg is used: chosen in Settings, else found on its own (with stand-in ffmpeg
    //! scripts), from tests/test_ffmpegpath.py.

    use super::*;
    use crate::backend::testlib::tmp_dir;
    use std::path::PathBuf;

    const FFMPEG: &str = "ffmpeg version 9.9-test Copyright (c) 2000-2026 the FFmpeg developers";

    fn fake_ffmpeg(path: &Path, first_line: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!("#!/bin/sh\necho '{first_line}'\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.to_path_buf()
    }

    fn text(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    /// Settings read from `data`, and no ffmpeg found otherwise (whatever this Mac has installed).
    fn ffmpeg(data: &Path) -> Ffmpeg {
        Ffmpeg { find: Box::new(|| None), ..Ffmpeg::load(data) }
    }

    fn saved(data: &Path) -> Value {
        let settings: Value = serde_json::from_slice(&std::fs::read(data.join("settings.json")).unwrap()).unwrap();
        settings.get(KEY).cloned().unwrap_or(Value::Null)
    }

    #[test]
    fn version() {
        let tmp = tmp_dir("ffmpeg");
        let f = ffmpeg(&tmp.join("data"));
        assert_eq!(f.version(&text(&fake_ffmpeg(&tmp.join("a/ffmpeg"), FFMPEG))).as_deref(), Some("9.9-test"));
        assert_eq!(f.version(&text(&fake_ffmpeg(&tmp.join("b/ffmpeg"), "ffprobe version 9.9"))), None);
        assert_eq!(f.version(&text(&tmp.join("missing"))), None);
    }

    #[test]
    fn choose_and_go_back() {
        let tmp = tmp_dir("ffmpeg");
        let data = tmp.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let f = ffmpeg(&data);
        let chosen = text(&fake_ffmpeg(&tmp.join("tools/ffmpeg"), FFMPEG));
        f.choose(&data, Some(&chosen)).unwrap();
        assert_eq!(saved(&data), json!(chosen));
        assert_eq!(f.current(), Some(chosen.clone()));
        let s = f.status();
        assert_eq!((&s["path"], &s["version"], &s["source"], &s["chosenMissing"]), (&json!(chosen), &json!("9.9-test"), &json!("chosen"), &json!(false)));
        f.choose(&data, None).unwrap();
        assert_eq!(saved(&data), Value::Null);
        assert_eq!(f.status(), json!({"path": null, "version": null, "source": null, "chosen": null, "chosenMissing": false}));
    }

    #[test]
    fn refuses_what_is_not_ffmpeg() {
        let tmp = tmp_dir("ffmpeg");
        let data = tmp.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let f = ffmpeg(&data);
        for path in [s("ffmpeg"), text(&tmp.join("missing/ffmpeg")), text(&fake_ffmpeg(&tmp.join("probe/ffprobe"), "ffprobe version 9.9"))] {
            assert!(matches!(f.choose(&data, Some(&path)), Err(Fail::BadRequest(_))), "{path}");
        }
        assert!(!data.join("settings.json").exists());
    }

    fn s(t: &str) -> String {
        t.to_string()
    }

    #[test]
    fn homebrew_cellar_path_is_saved_as_its_link() {
        let tmp = tmp_dir("ffmpeg");
        let data = tmp.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let f = ffmpeg(&data);
        let cellar = fake_ffmpeg(&tmp.join("brew/Cellar/ffmpeg/9.9/bin/ffmpeg"), FFMPEG);
        std::fs::create_dir_all(tmp.join("brew/bin")).unwrap();
        std::os::unix::fs::symlink("../Cellar/ffmpeg/9.9/bin/ffmpeg", tmp.join("brew/bin/ffmpeg")).unwrap();
        f.choose(&data, Some(&text(&cellar))).unwrap();
        assert_eq!(saved(&data), json!(text(&tmp.join("brew/bin/ffmpeg"))));
        // A Cellar path whose bin link points elsewhere (another version) is kept as it is.
        let other = text(&fake_ffmpeg(&tmp.join("brew/Cellar/ffmpeg/9.8/bin/ffmpeg"), FFMPEG));
        assert_eq!(stable(&other), other);
    }

    #[test]
    fn chosen_file_gone_falls_back_to_found() {
        let tmp = tmp_dir("ffmpeg");
        let data = tmp.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let chosen = fake_ffmpeg(&tmp.join("tools/ffmpeg"), FFMPEG);
        ffmpeg(&data).choose(&data, Some(&text(&chosen))).unwrap();
        std::fs::remove_file(&chosen).unwrap();
        let found = text(&fake_ffmpeg(&tmp.join("found/ffmpeg"), FFMPEG));
        let answer = found.clone();
        let f = Ffmpeg { find: Box::new(move || Some(answer.clone())), ..Ffmpeg::load(&data) };
        let s = f.status();
        assert_eq!((&s["path"], &s["source"], &s["chosen"], &s["chosenMissing"]), (&json!(found), &json!("found"), &json!(text(&chosen)), &json!(true)));
    }

    #[test]
    fn chosen_path_is_read_back_on_start() {
        let tmp = tmp_dir("ffmpeg");
        let data = tmp.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let chosen = text(&fake_ffmpeg(&tmp.join("tools/ffmpeg"), FFMPEG));
        ffmpeg(&data).choose(&data, Some(&chosen)).unwrap();
        assert_eq!(ffmpeg(&data.join("none")).current(), None);
        assert_eq!(ffmpeg(&data).current(), Some(chosen));
    }
}
