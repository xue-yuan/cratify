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
        Ffmpeg { chosen: Mutex::new(chosen), versions: Mutex::new(HashMap::new()) }
    }

    fn chosen(&self) -> Option<String> {
        self.chosen.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The ffmpeg to use now (None: there is none).
    pub fn current(&self) -> Option<String> {
        match self.chosen() {
            Some(c) if runnable(&c) => Some(c),
            _ => found(),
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
