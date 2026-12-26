//! What the backend remembers between requests: the library read from the last snapshot, and the
//! last folder scan (which files may be previewed, shown in Finder or trashed).

use super::{Backend, Fail, ffmpeg, folders, library, musicfolders, serato, snapshot, trash};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

#[derive(Default)]
pub struct State {
    /// The library of the last snapshot (compact; the app's JSON is made when asked for).
    pub library: Option<library::Library>,
    pub meta: Option<Value>,
    /// Files found when relocating missing songs (preview allowed).
    pub extra_audio_paths: HashSet<String>,
    pub folder_scan: Option<Value>,
    /// Audio files found by the folder scan (preview allowed).
    pub folder_files: HashSet<String>,
    /// Folders found by the folder scan (reveal allowed).
    pub folder_dirs: HashSet<String>,
}

impl Backend {
    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn master(&self) -> PathBuf {
        self.serato_dir.join("master.sqlite")
    }

    /// The state with the library read (a new snapshot first when asked, or when there is none).
    fn loaded(&self, refresh: bool) -> Result<std::sync::MutexGuard<'_, State>, Fail> {
        let mut st = self.lock();
        if refresh || snapshot::load_meta(&self.data_dir).is_none() {
            snapshot::take(&self.data_dir, &self.master())?;
            st.library = None;
        }
        if st.library.is_none() {
            st.meta = snapshot::load_meta(&self.data_dir);
            st.library = Some(library::load(&self.data_dir.join("snapshot.sqlite")).map_err(Fail::Unavailable)?);
        }
        Ok(st)
    }

    /// A new snapshot, read (after an apply).
    pub(super) fn refresh_library(&self) -> Result<(), Fail> {
        self.loaded(true).map(drop)
    }

    /// {snapshot, readOnly, rootId, crates, tracks, memberships}; a new snapshot first when asked
    /// (or when there is none).
    pub(super) fn ensure_library(&self, refresh: bool) -> Result<Map<String, Value>, Fail> {
        let st = self.loaded(refresh)?;
        let mut out = Map::new();
        out.insert("snapshot".into(), st.meta.clone().unwrap_or(Value::Null));
        out.insert("readOnly".into(), json!(true));
        if let Some(lib) = &st.library {
            out.extend(lib.to_json());
        }
        Ok(out)
    }

    /// The files of the library's songs (only those that exist, or all).
    fn library_paths(&self, existing_only: bool) -> Result<Vec<String>, Fail> {
        Ok(self.loaded(false)?.library.as_ref().map(|l| l.paths(existing_only)).unwrap_or_default())
    }

    /// Cheap status for the app's poll: is Serato open, and has its library changed since our snapshot?
    pub(super) fn watch(&self) -> Value {
        let signature = snapshot::source_signature(&self.master());
        let meta = snapshot::load_meta(&self.data_dir);
        let changed = meta.as_ref().is_some_and(|m| m.get("sourceSignature") != Some(&signature));
        json!({ "seratoRunning": serato::running(), "signature": signature, "libraryChanged": changed })
    }

    // ---- music folders: what the Folders view scans (settings.json; suggested until confirmed) ----

    pub(super) fn music_folders(&self) -> Result<Vec<PathBuf>, Fail> {
        match musicfolders::saved(&self.data_dir) {
            Some(chosen) => Ok(chosen),
            None => self.suggested_music_folders(),
        }
    }

    fn suggested_music_folders(&self) -> Result<Vec<PathBuf>, Fail> {
        Ok(musicfolders::suggest(&self.library_paths(true)?, None))
    }

    pub(super) fn music_folder_settings(&self) -> Result<Value, Fail> {
        let chosen = musicfolders::saved(&self.data_dir);
        let suggested = self.suggested_music_folders()?;
        let folders = chosen.clone().unwrap_or_else(|| suggested.clone());
        let strs = |v: &[PathBuf]| v.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>();
        let missing: Vec<PathBuf> = folders.iter().filter(|p| !p.is_dir()).cloned().collect(); // e.g. a drive that is not connected
        Ok(json!({ "folders": strs(&folders), "saved": chosen.is_some(), "suggested": strs(&suggested), "missing": strs(&missing) }))
    }

    pub(super) fn save_music_folders(&self, values: Option<&Value>) -> Result<Value, Fail> {
        musicfolders::save(&self.data_dir, &musicfolders::clean(values)?)?;
        self.lock().folder_scan = None; // rescan on the next request
        self.music_folder_settings()
    }

    /// The folder report (cached until asked to refresh, or until files change).
    pub(super) fn folders(&self, refresh: bool) -> Result<Value, Fail> {
        let (existing, missing_dirs) = {
            let st = self.loaded(false)?;
            if let Some(scan) = st.folder_scan.as_ref().filter(|_| !refresh) {
                return Ok(scan.clone());
            }
            let lib = st.library.as_ref();
            let missing: HashSet<String> = lib.into_iter().flat_map(|l| l.tracks.iter()).filter(|t| !t.exists).map(|t| library::dirname(&t.path)).collect();
            (lib.map(|l| l.paths(true)).unwrap_or_default(), missing)
        };
        let mut scan = folders::scan(&self.music_folders()?, &existing);
        // Folders that Serato still points at but that no longer exist (moved or renamed).
        let mut gone: Vec<String> = missing_dirs
            .into_iter()
            .filter(|d| !std::path::Path::new(d).is_dir())
            .collect();
        gone.sort();
        scan["goneDirs"] = json!(gone);
        let dirs: Vec<String> = scan["dirs"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
        let roots: Vec<String> = scan["roots"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
        let mut folder_dirs: HashSet<String> = roots.iter().cloned().collect();
        for d in &dirs {
            // every folder from a root down to each folder with audio
            let mut d = d.clone();
            while !folder_dirs.contains(&d) && d != "/" && !d.is_empty() {
                folder_dirs.insert(d.clone());
                d = library::dirname(&d);
            }
        }
        let folder_files: HashSet<String> = scan["files"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|f| Some(library::path_join(dirs.get(f.get(0)?.as_u64()? as usize)?, f.get(1)?.as_str()?)))
            .collect();
        let mut st = self.lock();
        st.folder_scan = Some(scan.clone());
        st.folder_files = folder_files;
        st.folder_dirs = folder_dirs;
        Ok(scan)
    }

    pub(super) fn relocate_candidates(&self) -> Result<Value, Fail> {
        // (id, path, file name) of every song whose file is missing
        let missing: Vec<(i64, String, String)> = {
            let st = self.loaded(false)?;
            st.library.as_ref().into_iter().flat_map(|l| l.tracks.iter()).filter(|t| !t.exists).map(|t| (t.id, t.path.to_string(), t.file_name().to_lowercase())).collect()
        };
        let roots = musicfolders::relocate_roots(&self.music_folders()?, None);
        let index = library::scan_audio_files(&roots);
        let mut result = Map::new();
        let mut allowed = HashSet::new();
        for (id, path, name) in &missing {
            let found: Vec<Value> = index.get(name).into_iter().flatten().filter(|c| c.get("path").and_then(Value::as_str) != Some(path)).cloned().collect();
            allowed.extend(found.iter().filter_map(|c| c.get("path").and_then(Value::as_str).map(str::to_string)));
            result.insert(id.to_string(), Value::Array(found));
        }
        self.lock().extra_audio_paths = allowed;
        Ok(json!({ "roots": roots.iter().map(|r| r.to_string_lossy().into_owned()).collect::<Vec<_>>(), "candidates": result }))
    }

    /// Scanned files and library songs (for spectrum pictures).
    pub(super) fn can_read(&self, path: &str) -> bool {
        let st = self.lock();
        st.folder_files.contains(path) || st.extra_audio_paths.contains(path) || st.library.as_ref().is_some_and(|l| l.has_path(path))
    }

    /// Every file the format reading and the transcode check cover: scanned files and the library's songs.
    fn quality_paths(&self) -> Result<Vec<String>, Fail> {
        let existing = self.library_paths(true)?;
        self.folders(false)?;
        let mut all: Vec<String> = self.lock().folder_files.iter().cloned().chain(existing).collect::<HashSet<_>>().into_iter().collect();
        all.sort();
        Ok(all)
    }

    /// Probes codec / bit rate of every scanned file and every song Serato reads (in the background).
    pub(super) fn start_audio_info(&self) -> Result<Value, Fail> {
        let paths = self.quality_paths()?;
        self.audio_info.start(paths, None);
        Ok(self.audio_info.status())
    }

    pub(super) fn spectrum_status(&self, items: bool) -> Result<Value, Fail> {
        let paths = self.quality_paths()?;
        self.spectrum.use_paths(paths.clone());
        let mut payload = self.spectrum.status();
        let coverage = self.spectrum.coverage(&paths);
        for (k, v) in coverage.as_object().into_iter().flatten() {
            payload[k] = v.clone();
        }
        if items {
            payload["items"] = self.spectrum.items();
        }
        Ok(payload)
    }

    /// Starts (only new or changed files) or stops the transcode check. It never runs on its own.
    pub(super) fn spectrum_action(&self, body: &Value) -> Result<Value, Fail> {
        match body.get("action").and_then(Value::as_str) {
            Some("stop") => self.spectrum.stop(),
            Some("start") => {
                let speed = match body.get("speed") {
                    Some(Value::String(s)) => s.clone(),
                    Some(other) => other.to_string(),
                    None => "normal".into(),
                };
                self.spectrum.start(self.quality_paths()?, Some(speed.as_str()));
            }
            _ => {}
        }
        self.spectrum_status(false)
    }

    /// Uses this ffmpeg from now on (None: find it on its own). Not while the check runs with the current one.
    pub(super) fn choose_ffmpeg(&self, path: Option<&str>) -> Result<Value, Fail> {
        if self.spectrum.running() {
            return Err(Fail::BadRequest(crate::i18n::t("ffmpeg.busy")));
        }
        self.ffmpeg.choose(&self.data_dir, path)?;
        Ok(self.ffmpeg.status())
    }

    /// Chooses ffmpeg with the macOS file dialog; "cancelled" when the dialog was closed.
    pub(super) fn ask_ffmpeg(&self) -> Result<Value, Fail> {
        if self.spectrum.running() {
            return Err(Fail::BadRequest(crate::i18n::t("ffmpeg.busy")));
        }
        match ffmpeg::ask() {
            Some(picked) => self.choose_ffmpeg(Some(&picked)),
            None => {
                let mut status = self.ffmpeg.status();
                status["cancelled"] = json!(true);
                Ok(status)
            }
        }
    }

    // ---- move rejected files to the Trash (only files Serato does not use) ----

    pub(super) fn trash(&self, paths: &[String]) -> Result<Value, Fail> {
        // A fresh snapshot first: a file imported into Serato since the last one must never be trashed.
        let in_serato: HashSet<String> = {
            let st = self.loaded(true)?;
            st.library.as_ref().into_iter().flat_map(|l| l.tracks.iter()).map(|t| library::path_key(&t.path)).collect()
        };
        self.folders(false)?;
        let scanned = self.lock().folder_files.clone();
        let mut todo: Vec<String> = Vec::new();
        let mut sizes: HashMap<String, u64> = HashMap::new();
        let mut refused: Vec<Value> = Vec::new();
        let mut seen = HashSet::new();
        for p in paths.iter().filter(|p| seen.insert(p.as_str())) {
            if !scanned.contains(p) {
                refused.push(json!({"path": p, "ok": false, "error": crate::i18n::t("server.notScanned")}));
            } else if in_serato.contains(&library::path_key(p)) {
                refused.push(json!({"path": p, "ok": false, "error": crate::i18n::t("server.inSerato")}));
            } else if !std::path::Path::new(p).is_file() {
                refused.push(json!({"path": p, "ok": false, "error": crate::i18n::t("server.fileGone")}));
            } else {
                sizes.insert(p.clone(), std::fs::metadata(p).map(|m| m.len()).unwrap_or(0));
                todo.push(p.clone());
            }
        }
        let mut results = trash::move_to_trash(&todo, &self.data_dir.join("trash_log.jsonl"), &sizes);
        results.extend(refused);
        self.lock().folder_scan = None; // files changed: rescan on the next request
        Ok(json!({ "results": results }))
    }

    pub(super) fn untrash(&self, paths: &[String]) -> Value {
        let results = trash::restore(paths, &self.data_dir.join("trash_log.jsonl"));
        self.lock().folder_scan = None;
        json!({ "results": results })
    }

    /// Shows a scanned folder or file in Finder (macOS `open`; nothing is modified).
    pub(super) fn reveal(&self, path: &str) -> Result<(), Fail> {
        let (is_dir, is_file) = {
            let st = self.lock();
            (st.folder_dirs.contains(path), st.folder_files.contains(path) || st.library.as_ref().is_some_and(|l| l.has_path(path)))
        };
        if !(is_dir || is_file) || !std::path::Path::new(path).exists() {
            return Err(Fail::BadRequest(crate::i18n::t("server.openScannedOnly")));
        }
        let args: Vec<&str> = if is_dir { vec!["-a", "Finder", path] } else { vec!["-R", path] };
        let _ = super::proc::run_args("open", &args, std::time::Duration::from_secs(10));
        Ok(())
    }

    // ---- applying to Serato: the state before (Serato closed?, databases free?, last backup) ----

    pub(super) fn apply_status(&self) -> Value {
        let backups_dir = self.backups_dir.clone();
        let mut found: Vec<PathBuf> = std::fs::read_dir(&backups_dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                (name.ends_with(super::BEFORE_APPLY) || name.ends_with(super::OLD_BEFORE_APPLY)) && p.join("master.sqlite").exists()
            })
            .collect();
        found.sort_by(|a, b| b.file_name().cmp(&a.file_name())); // names start with the time
        let procs = serato::processes();
        json!({
            "seratoRunning": !procs.is_empty(),
            "seratoProcesses": procs,
            "inUse": serato::files_in_use(&self.serato_dir),
            "backupsDir": backups_dir.to_string_lossy(),
            "lastBackup": found.first().map(|p| p.to_string_lossy().into_owned()),
        })
    }

    /// A library song's hot cues and beatgrid, read from its file (Serato keeps them nowhere else):
    /// {cues, grid, block, …, error?}; error (a reason to show) when the file cannot be read.
    pub(super) fn cues(&self, asset: i64) -> Value {
        let unreadable = |error: String| json!({ "cues": [], "grid": null, "block": false, "error": error });
        let Some(path) = self.lock().library.as_ref().and_then(|l| l.path_of(asset)).map(str::to_string) else {
            return unreadable(crate::i18n::t("server.notInLibrary"));
        };
        match super::filetags::read_cues(&path) {
            Ok(v) => v,
            Err(e) => unreadable(super::filetags::reason(&e)),
        }
    }
}
