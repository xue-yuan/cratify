//! The local backend: what the Python server (serato_crates/) does, in the app's own process. It
//! answers the same requests (`handle(method, "/api/...", body)`) with the same JSON, so the views
//! do not change. Serato's databases are only written by Apply to Serato, as before.
//!
//! Each part was checked against the Python server it replaces (same inputs, same answers and the
//! same bytes written): see difftest.rs.

#[cfg(test)]
mod difftest;
#[cfg(test)]
pub mod testlib;
#[cfg(test)]
mod apply_files_tests;
#[cfg(test)]
mod routes_tests;
mod afinfo;
pub mod apply;
mod applying;
mod cachefile;
mod clock;
mod documents;
mod ffmpeg;
pub mod filetags;
mod folders;
mod json;
mod library;
mod musicfolders;
mod prober;
mod proc;
mod serato;
mod settings;
mod snapshot;
mod spectrum;
mod state;
mod trash;
mod walk;

use crate::http::ApiError;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// An answer: JSON, or bytes (a spectrum picture).
pub enum Reply {
    Json(Value),
    Bytes(Vec<u8>),
}

/// Why a request failed, as the Python server answered it.
#[derive(Debug)]
pub enum Fail {
    /// 400: the request is wrong (Python's ValueError).
    BadRequest(String),
    /// 404.
    NotFound(String),
    /// 409: the document changed since the writer read it (Python's answer also gave the current
    /// revision; the app reloads instead).
    Conflict {
        message: String,
        #[allow(dead_code)]
        rev: i64,
    },
    /// 503: Serato's library cannot be read (SnapshotError), or a tool did not run.
    Unavailable(String),
    /// 500: a file could not be read or written.
    Os(String),
}

impl Fail {
    fn into_api(self) -> ApiError {
        let (status, message) = match self {
            Fail::BadRequest(m) => (400, m),
            Fail::NotFound(m) => (404, m),
            Fail::Conflict { message, .. } => (409, message),
            Fail::Unavailable(m) => (503, m),
            Fail::Os(m) => (500, m),
        };
        ApiError { status, message }
    }
}

pub struct Backend {
    data_dir: PathBuf,
    /// Serato's library folder (master.sqlite, root.sqlite).
    serato_dir: PathBuf,
    docs: documents::Documents,
    state: Mutex<state::State>,
    ffmpeg: Arc<ffmpeg::Ffmpeg>,
    audio_info: Arc<prober::Prober>,
    spectrum: Arc<prober::Prober>,
    /// Where each apply backs up Serato's databases and the music files it writes.
    backups_dir: PathBuf,
    /// Refuse to write while Serato DJ runs (tests on a library of their own turn it off).
    check_serato: bool,
    /// Held while Serato's databases or music files are written (apply, restore).
    apply_lock: Mutex<()>,
    /// The time Apply writes (tests fix it; None: the clock).
    fixed_now: Option<i64>,
}

/// Backups of Serato's databases (one folder per apply) and of the music files it wrote.
pub fn backups_dir() -> PathBuf {
    crate::server::home().join("Cratify Backups")
}

pub fn serato_backups() -> PathBuf {
    backups_dir().join("Serato Library")
}

/// The suffix of the backup folder made before each apply; before 2026-11-28 it was Chinese, and
/// the restore button still finds those backups.
pub const BEFORE_APPLY: &str = "before apply";
pub const OLD_BEFORE_APPLY: &str = "套用前";

/// Where Serato DJ 4 keeps the local library.
pub fn serato_library() -> PathBuf {
    crate::server::home().join("Library/Application Support/Serato/Library")
}

/// The app's version (the same number as package.json; the release script checks they match).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

impl Backend {
    pub fn new(data_dir: PathBuf) -> Backend {
        Backend::with_serato(data_dir, serato_library())
    }

    /// A backend for another Serato library and backup folder, with or without the check that
    /// Serato is closed (tests use a library of their own).
    #[cfg(test)]
    pub fn for_library(data_dir: PathBuf, serato_dir: PathBuf, backups_dir: PathBuf, check_serato: bool) -> Backend {
        Backend { backups_dir, check_serato, ..Backend::with_serato(data_dir, serato_dir) }
    }

    pub fn with_serato(data_dir: PathBuf, serato_dir: PathBuf) -> Backend {
        let _ = std::fs::create_dir_all(&data_dir);
        let ff = Arc::new(ffmpeg::Ffmpeg::load(&data_dir)); // the ffmpeg chosen in Settings, if any
        Backend {
            docs: documents::Documents::new(&data_dir),
            state: Mutex::new(state::State::default()),
            audio_info: prober::Prober::new(prober::Kind::AudioInfo, data_dir.join("audio_info.json"), Arc::clone(&ff)),
            spectrum: prober::Prober::new(prober::Kind::Spectrum, data_dir.join("spectrum.json"), Arc::clone(&ff)),
            ffmpeg: ff,
            data_dir,
            serato_dir,
            backups_dir: serato_backups(),
            check_serato: true,
            apply_lock: Mutex::new(()),
            fixed_now: None,
        }
    }

    /// One request: `target` is the path with its query ("/api/spectrum?items=1").
    pub fn handle(&self, method: &str, target: &str, body: Option<&Value>) -> Result<Reply, ApiError> {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let q = Query::parse(query);
        let empty = json!({});
        let body = body.unwrap_or(&empty);
        let result = match method {
            "GET" => self.get(path, &q),
            "POST" => self.post(path, body),
            "PUT" => self.put(path, body),
            _ => Err(Fail::NotFound("not found".into())),
        };
        result.map_err(Fail::into_api)
    }

    fn get(&self, path: &str, q: &Query) -> Result<Reply, Fail> {
        let json = |v: Value| Ok(Reply::Json(v));
        match path {
            "/api/settings" => return json(self.settings_json()),
            "/api/library" => return json(Value::Object(self.ensure_library(false)?)),
            "/api/watch" => return json(self.watch()),
            "/api/music-folders" => return json(self.music_folder_settings()?),
            "/api/relocate-candidates" => return json(self.relocate_candidates()?),
            "/api/folders" => return json(self.folders(q.get("refresh") == "1")?),
            "/api/ffmpeg" => return json(self.ffmpeg.status()),
            "/api/audio-info" => {
                let mut payload = self.audio_info.status();
                if q.get("items") == "1" {
                    payload["items"] = self.audio_info.items();
                }
                return json(payload);
            }
            "/api/spectrum" => return json(self.spectrum_status(q.get("items") == "1")?),
            "/api/apply/status" => return json(self.apply_status()),
            p if p.strip_prefix("/api/cues/").is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())) => {
                let id: i64 = p["/api/cues/".len()..].parse().unwrap_or(-1);
                return json(self.cues(id));
            }
            "/api/spectrogram" => {
                let wanted = q.get("path");
                if !self.can_read(wanted) || !std::path::Path::new(wanted).is_file() {
                    return Err(Fail::NotFound(crate::i18n::t("server.notInLibrary")));
                }
                let Some(ff) = self.ffmpeg.current() else { return Err(Fail::Unavailable("ffmpeg is not installed".into())) };
                return spectrum::spectrogram(&ff, wanted).map(Reply::Bytes).map_err(Fail::Unavailable);
            }
            _ => {}
        }
        if let Some(doc) = path.strip_prefix("/api/").and_then(|name| self.docs.get(name)) {
            return Ok(Reply::Json(doc.read()?));
        }
        Err(not_ported(path))
    }

    fn post(&self, path: &str, body: &Value) -> Result<Reply, Fail> {
        if path == "/api/settings" {
            let lang = match body.get("lang") {
                Some(Value::String(s)) => s.clone(),
                Some(v) => v.to_string(),
                None => "None".into(),
            };
            if lang != "en" && lang != "zh" {
                return Err(Fail::BadRequest(format!("unknown language: {lang}")));
            }
            settings::update(&self.data_dir, &[("lang", json!(lang))]).map_err(|e| Fail::Os(e.to_string()))?;
            crate::i18n::set_zh(lang == "zh");
            return Ok(Reply::Json(self.settings_json()));
        }
        match path {
            "/api/snapshot" => Ok(Reply::Json(Value::Object(self.ensure_library(true)?))),
            "/api/music-folders/choose" => Ok(Reply::Json(json!({ "path": musicfolders::choose_folder() }))),
            "/api/ffmpeg/choose" => Ok(Reply::Json(self.ask_ffmpeg()?)),
            "/api/audio-info" => Ok(Reply::Json(self.start_audio_info()?)),
            "/api/spectrum" => Ok(Reply::Json(self.spectrum_action(body)?)),
            "/api/trash" | "/api/untrash" => {
                let Some(paths) = body.get("paths").and_then(Value::as_array) else {
                    return Err(Fail::BadRequest(crate::i18n::t("request.invalidPaths")));
                };
                let paths: Vec<String> = paths.iter().map(|p| p.as_str().map_or_else(|| p.to_string(), str::to_string)).collect();
                Ok(Reply::Json(if path == "/api/trash" { self.trash(&paths)? } else { self.untrash(&paths) }))
            }
            "/api/apply" => Ok(Reply::Json(self.apply_route(body)?)),
            "/api/apply/restore" => Ok(Reply::Json(self.restore_route(body))),
            "/api/reveal" => {
                let p = body.get("path").map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string)).unwrap_or_default();
                self.reveal(&p)?;
                Ok(Reply::Json(json!({ "ok": true })))
            }
            _ => Err(not_ported(path)),
        }
    }

    fn put(&self, path: &str, body: &Value) -> Result<Reply, Fail> {
        if let Some(doc) = path.strip_prefix("/api/").and_then(|name| self.docs.get(name)) {
            return Ok(Reply::Json(json!({ "rev": doc.write(body)? })));
        }
        match path {
            "/api/music-folders" => Ok(Reply::Json(self.save_music_folders(body.get("folders"))?)),
            "/api/ffmpeg" => {
                let path = match body.get("path") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(p)) => Some(p.as_str()),
                    Some(other) => return Err(Fail::BadRequest(crate::i18n::tr("ffmpeg.notFullPath", &[("path", other)]))),
                };
                Ok(Reply::Json(self.choose_ffmpeg(path)?))
            }
            _ => Err(not_ported(path)),
        }
    }

    /// {lang, langSaved, version}: the language the app shows (saved, else the Mac's).
    fn settings_json(&self) -> Value {
        let saved = settings::saved_lang(&self.data_dir);
        let lang = saved.unwrap_or(if crate::i18n::is_zh() { "zh" } else { "en" });
        json!({ "lang": lang, "langSaved": saved.is_some(), "version": VERSION })
    }
}

/// A route the Rust backend does not answer yet (only while it is being ported).
fn not_ported(path: &str) -> Fail {
    Fail::NotFound(format!("not ported yet: {path}"))
}

/// A URL query, decoded as Python's parse_qs does (`+` is a space, %XX a byte).
pub struct Query(Vec<(String, String)>);

impl Query {
    pub fn parse(q: &str) -> Query {
        Query(q.split('&').filter(|p| !p.is_empty()).filter_map(|p| p.split_once('=')).map(|(k, v)| (unquote(k), unquote(v))).collect())
    }

    /// The first value of `key` ("" when absent).
    pub fn get(&self, key: &str) -> &str {
        self.0.iter().find(|(k, _)| k == key).map_or("", |(_, v)| v.as_str())
    }
}

fn unquote(s: &str) -> String {
    let b = s.as_bytes();
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() && hex(b[i + 1]).is_some() && hex(b[i + 2]).is_some() => {
                out.push(hex(b[i + 1]).unwrap_or(0) * 16 + hex(b[i + 2]).unwrap_or(0));
                i += 2;
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_decoding() {
        let q = Query::parse("path=%2FUsers%2Fa%20b%2B%E9%9F%B3.mp3&items=1&x=a+b&bad=%zz%4");
        assert_eq!(q.get("path"), "/Users/a b+音.mp3");
        assert_eq!(q.get("items"), "1");
        assert_eq!(q.get("x"), "a b");
        assert_eq!(q.get("bad"), "%zz%4");
        assert_eq!(q.get("none"), "");
    }
}
