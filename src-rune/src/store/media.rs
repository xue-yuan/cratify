//! What is read about the files (store.js): their real format (afinfo on the server), the
//! transcode check (spectrum), each song's hot cues and beatgrid, the folder scan, and moving files
//! to the Trash and back.

use super::{Store, StoreMsg, ToastAction, now_ms};
use crate::http;
use crate::i18n::{t, tr, trn};
use crate::model::analysis::effective_path;
use crate::model::grid::{CueSource, Grid, carry_cues, grid_from_value};
use crate::model::quality::{Quality, describe_quality, suspicion_of};
use crate::model::{Cue, FileCue, Track, dir_of, path_key};
use indexmap::IndexSet;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// A song's file as api.cues reads it.
#[derive(Clone, Debug, Default)]
pub struct FileData {
    pub cues: Vec<FileCue>,
    pub grid: Option<Grid>,
    /// Serato has written cue data into the file.
    pub block: bool,
    pub grid_locked: bool,
    pub grid_editable: bool,
    /// How much later Serato's timeline runs than the player's (MP3s with an Info header).
    pub shift_ms: f64,
    pub error: Option<String>,
}

impl FileData {
    pub fn from_value(v: &Value) -> FileData {
        let cues = v
            .get("cues")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|c| {
                        Some(FileCue {
                            slot: c.get("slot")?.as_u64()? as usize,
                            cue: Cue {
                                ms: c.get("ms")?.as_i64()?,
                                color: c.get("color").and_then(Value::as_u64).unwrap_or(0) as u32,
                                name: c.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                            },
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        FileData {
            cues,
            grid: v.get("grid").and_then(grid_from_value).filter(|g| !g.is_empty()),
            block: v.get("block").and_then(Value::as_bool).unwrap_or(false),
            grid_locked: v.get("gridLocked").and_then(Value::as_bool).unwrap_or(false),
            grid_editable: v.get("gridEditable").and_then(Value::as_bool).unwrap_or(false),
            shift_ms: v.get("shiftMs").and_then(Value::as_f64).unwrap_or(0.0),
            error: v.get("error").and_then(Value::as_str).map(str::to_string),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Progress {
    pub running: bool,
    pub done: i64,
    pub total: i64,
    pub error: Option<String>,
    pub available: Option<bool>,
    pub stopping: bool,
    /// When this app started watching the run, and how far it was then (for the time left).
    pub started_at: Option<i64>,
    pub start_done: i64,
    pub raw: Value,
}

impl Progress {
    fn from_value(v: &Value) -> Progress {
        Progress {
            running: v.get("running").and_then(Value::as_bool).unwrap_or(false),
            done: v.get("done").and_then(Value::as_i64).unwrap_or(0),
            total: v.get("total").and_then(Value::as_i64).unwrap_or(0),
            error: v.get("error").and_then(Value::as_str).map(str::to_string),
            available: v.get("available").and_then(Value::as_bool),
            raw: v.clone(),
            ..Progress::default()
        }
    }
}

/// A file the transcode check flagged.
pub struct SuspectFile {
    pub key: String,
    pub path: String,
    pub dir: String,
    pub track: Option<i64>,
    pub q: Quality,
    pub genuine: bool,
}

#[derive(Default)]
pub struct Media {
    /// "Check again" was pressed with ffmpeg missing: say so if it is still missing.
    pub recheck_ffmpeg: bool,
    /// pathKey → [codec, bitsPerSecond, sampleRate, bitDepth].
    pub audio_info: Arc<AudioInfo>,
    pub audio_progress: Option<Progress>,
    pub audio_rev: u64,
    /// pathKey → (cut-off kHz, kind, path).
    pub spectrum: Arc<Spectrum>,
    pub spectrum_progress: Option<Progress>,
    pub spectrum_rev: u64,
    following: bool,
    /// song id → its file's hot cues and beatgrid, read when the song is played.
    pub file_cues: HashMap<i64, FileData>,
    pub cues_rev: u64,
    pub genuine_rev: u64,
    /// The flagged files, worked out on a thread (`crate::derived`) for `suspects_stamp`.
    pub suspects: Option<(u64, Vec<SuspectFile>)>,
}

pub type AudioInfo = HashMap<String, Vec<Value>>;
pub type Spectrum = HashMap<String, (Option<f64>, Option<String>, String)>;

/// A file's quality: its real format, and whether the transcode check flagged it (unless marked fine).
pub fn quality_with(audio: &AudioInfo, spectrum: &Spectrum, genuine: &IndexSet<String>, eff: &crate::model::Eff, path: Option<&str>, track: Option<&Track>) -> Quality {
    let p = match (path, track) {
        (Some(p), _) => p.to_string(),
        (None, Some(t)) => effective_path(eff, t).to_string(),
        _ => String::new(),
    };
    let k = path_key(&p);
    let mut q = describe_quality(audio.get(&k).map(Vec::as_slice), &p, track);
    if !genuine.contains(&k)
        && let Some((cutoff, kind, _)) = spectrum.get(&k)
    {
        q.suspect = suspicion_of(&q, *cutoff, kind.as_deref());
    }
    q
}

/// Every file the transcode check flagged, also those marked fine, sorted by path.
pub fn find_suspects(base: &crate::model::Base, eff: &crate::model::Eff, audio: &AudioInfo, spectrum: &Spectrum, genuine: &IndexSet<String>) -> Vec<SuspectFile> {
    let by_path: HashMap<String, &Track> = base.tracks.values().map(|t| (path_key(effective_path(eff, t)), t)).collect();
    let mut out = Vec::new();
    for (key, (cutoff, kind, path)) in spectrum {
        let track = by_path.get(key).copied();
        let is_genuine = genuine.contains(key);
        let mut q = quality_with(audio, spectrum, genuine, eff, Some(path), track);
        if q.suspect.is_none() && is_genuine {
            q.suspect = suspicion_of(&q, *cutoff, kind.as_deref());
        }
        if q.suspect.is_some() {
            out.push(SuspectFile { key: key.clone(), path: path.clone(), dir: dir_of(path).to_string(), track: track.map(|t| t.id), q, genuine: is_genuine });
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

impl Store {
    // ---------- real formats ----------

    /// Reads each file's real codec / bit rate in the background (cached on the server).
    pub fn load_audio_info(&mut self) {
        let post = self.post();
        std::thread::spawn(move || {
            let mut status = match http::post("/api/audio-info", &json!({})) {
                Ok(s) => s,
                Err(e) => return post(StoreMsg::AudioDone(Err(e.message))),
            };
            while status.get("running").and_then(Value::as_bool) == Some(true) {
                post(StoreMsg::AudioStatus(status.clone()));
                std::thread::sleep(Duration::from_secs(1));
                status = match http::get("/api/audio-info") {
                    Ok(s) => s,
                    Err(e) => return post(StoreMsg::AudioDone(Err(e.message))),
                };
            }
            let items = http::get("/api/audio-info?items=1").map_err(|e| e.message);
            post(StoreMsg::AudioDone(items.map(|mut v| {
                if let Some(e) = status.get("error") {
                    v["error"] = e.clone();
                }
                v
            })));
        });
    }

    // ---------- the transcode check (never starts on its own, to save power) ----------

    /// Reads the saved results; follows a run that is going on.
    pub fn refresh_spectrum(&mut self) {
        let post = self.post();
        std::thread::spawn(move || {
            let result = http::get("/api/spectrum?items=1").map_err(|e| e.message);
            post(StoreMsg::Spectrum { result, done: true });
        });
    }

    /// speed: "saver" (1 file at a time) | "normal" (3) | "fast" (6).
    pub fn run_spectrum(&mut self, speed: &str) {
        let post = self.post();
        let speed = speed.to_string();
        std::thread::spawn(move || {
            let result = http::post("/api/spectrum", &json!({ "action": "start", "speed": speed })).map_err(|e| e.message);
            post(StoreMsg::Spectrum { result, done: false });
        });
    }

    pub fn stop_spectrum(&mut self) {
        if let Some(p) = &mut self.media.spectrum_progress {
            p.stopping = true;
        }
        self.notify();
        let post = self.post();
        std::thread::spawn(move || {
            if let Err(e) = http::post("/api/spectrum", &json!({ "action": "stop" })) {
                post(StoreMsg::Spectrum { result: Err(tr("store.stopCheckFailed", &[("error", &e.message)])), done: false });
            }
        });
    }

    fn follow_spectrum(&mut self) {
        if self.media.following {
            return;
        }
        self.media.following = true;
        let post = self.post();
        std::thread::spawn(move || {
            let mut last_items = std::time::Instant::now();
            loop {
                std::thread::sleep(Duration::from_secs(3));
                let fresh = last_items.elapsed() > Duration::from_secs(20); // results as they come in
                let path = if fresh { "/api/spectrum?items=1" } else { "/api/spectrum" };
                let status = match http::get(path) {
                    Ok(s) => s,
                    Err(e) => return post(StoreMsg::Spectrum { result: Err(e.message), done: true }),
                };
                if fresh {
                    last_items = std::time::Instant::now();
                }
                if status.get("running").and_then(Value::as_bool) != Some(true) {
                    let result = http::get("/api/spectrum?items=1").map_err(|e| e.message);
                    return post(StoreMsg::Spectrum { result, done: true });
                }
                post(StoreMsg::Spectrum { result: Ok(status), done: false });
            }
        });
    }

    fn set_spectrum(&mut self, status: &Value) {
        let mut p = Progress::from_value(status);
        let prev = self.media.spectrum_progress.as_ref().filter(|x| x.started_at.is_some());
        if p.running {
            p.started_at = Some(prev.and_then(|x| x.started_at).unwrap_or_else(now_ms));
            p.start_done = prev.map_or(p.done, |x| x.start_done);
        }
        if p.available == Some(false) {
            self.media.spectrum = Arc::default(); // without ffmpeg, earlier results are not shown either
            self.media.spectrum_rev += 1;
        } else if let Some(items) = status.get("items").and_then(Value::as_object) {
            self.media.spectrum = Arc::new(
                items
                    .iter()
                    .map(|(path, v)| (path_key(path), (v.get(0).and_then(Value::as_f64), v.get(1).and_then(Value::as_str).map(str::to_string), path.clone())))
                    .collect(),
            );
            self.media.spectrum_rev += 1;
        }
        self.media.spectrum_progress = Some(p);
    }

    // ---------- quality ----------

    /// Quality of the file at `path` (a Serato song's file when `track` is given).
    pub fn quality_of(&self, path: Option<&str>, track: Option<&Track>) -> Quality {
        quality_with(&self.media.audio_info, &self.media.spectrum, &self.marks.genuine, &self.eff, path, track)
    }

    pub fn track_quality(&self, t: &Track) -> Quality {
        self.quality_of(None, Some(t))
    }

    /// The flagged files as last worked out (the poll keeps them current).
    pub fn suspects_now(&self) -> &[SuspectFile] {
        self.media.suspects.as_ref().map_or(&[], |(_, v)| v.as_slice())
    }

    /// What the flagged files are worked out from: when it changes, `crate::derived` works them out
    /// again on a thread of its own.
    pub fn suspects_stamp(&self) -> u64 {
        crate::derived::stamp_of(&(self.shape_version, self.media.spectrum_rev, self.media.audio_rev, self.media.genuine_rev))
    }

    // ---------- hot cues and beatgrids from the files ----------

    /// Reads a song's cues and beatgrid from its file (again, so cues set in Serato meanwhile show).
    pub fn load_cues(&mut self, id: i64) {
        let post = self.post();
        std::thread::spawn(move || {
            let data = http::get(&format!("/api/cues/{id}")).unwrap_or_else(|e| json!({ "cues": [], "grid": null, "block": false, "error": e.message }));
            post(StoreMsg::Cues { id, data });
        });
    }

    /// Reads the cues of these songs not read yet (a few at a time).
    pub fn load_cues_of(&mut self, ids: &[i64], reread: bool) {
        let todo: Vec<i64> = {
            let mut seen = std::collections::HashSet::new();
            ids.iter().copied().filter(|id| seen.insert(*id) && (reread || !self.media.file_cues.contains_key(id))).collect()
        };
        let post = self.post();
        let queue = std::sync::Arc::new(std::sync::Mutex::new(todo));
        let n = queue.lock().map_or(0, |q| q.len()).min(6);
        for _ in 0..n {
            let (queue, post) = (queue.clone(), post.clone());
            std::thread::spawn(move || {
                loop {
                    let Some(id) = queue.lock().ok().and_then(|mut q| q.pop()) else { break };
                    let data = http::get(&format!("/api/cues/{id}")).unwrap_or_else(|e| json!({ "cues": [], "grid": null, "block": false, "error": e.message }));
                    post(StoreMsg::Cues { id, data });
                }
            });
        }
    }

    pub fn file_data(&self, id: i64) -> Option<&FileData> {
        self.media.file_cues.get(&id)
    }

    /// setCue ops that carry the hot cues of duplicates leaving the library over to the copy kept
    /// (their files read first, with `load_cues_of`). merges: (keep, leave, group). Returns (ops,
    /// moved, had, full, blocked keepers).
    pub fn cue_carry_ops(&self, merges: &[(i64, Vec<i64>, String)]) -> (Vec<Value>, usize, usize, usize, usize) {
        let (mut ops, mut moved, mut had, mut full, mut blocked) = (Vec::new(), 0, 0, 0, 0);
        for (keep, leave, group) in merges {
            let sources: Vec<CueSource> = leave
                .iter()
                .filter_map(|id| {
                    let f = self.media.file_cues.get(id).filter(|f| f.error.is_none())?;
                    Some(CueSource { cues: self.cues_of(*id).into_iter().map(|(slot, cue)| FileCue { slot, cue }).collect(), shift_ms: f.shift_ms, grid: self.grid_of(*id) })
                })
                .collect();
            if !sources.iter().any(|s| !s.cues.is_empty()) {
                continue;
            }
            let file = self.media.file_cues.get(keep);
            let Some(file) = file.filter(|f| f.error.is_none() && self.can_tag(self.base.tracks.get(keep))) else {
                blocked += 1;
                continue;
            };
            let carried = carry_cues(&sources, &self.cues_of(*keep), file.shift_ms, self.grid_of(*keep).as_deref());
            had += carried.had;
            full += carried.full;
            for (slot, value) in carried.moves {
                let was = file.cues.iter().find(|c| c.slot == slot).map_or(Value::Null, |c| c.cue.to_value());
                ops.push(json!({ "type": "setCue", "asset": keep, "slot": slot, "value": value.to_value(), "was": was, "group": group, "keeper": keep }));
                moved += 1;
            }
        }
        (ops, moved, had, full, blocked)
    }

    // ---------- the folder scan, the Trash ----------

    /// The disk scan for the folder report (read-only; cached on the server until refreshed).
    pub fn load_folders(&mut self, refresh: bool) {
        self.folders_loading = true;
        self.folders_error = None;
        let post = self.post();
        std::thread::spawn(move || {
            let result = http::get(if refresh { "/api/folders?refresh=1" } else { "/api/folders" }).map_err(|e| e.message);
            post(StoreMsg::Folders { result, refresh });
        });
    }

    /// Moves files marked reject to the macOS Trash.
    pub fn trash_files(&mut self, paths: Vec<String>) {
        let post = self.post();
        std::thread::spawn(move || {
            let result = http::post("/api/trash", &json!({ "paths": paths })).map_err(|e| e.message);
            post(StoreMsg::Trashed(result));
        });
    }

    pub fn restore_files(&mut self, paths: Vec<String>) {
        let post = self.post();
        std::thread::spawn(move || {
            let result = http::post("/api/untrash", &json!({ "paths": paths })).map_err(|e| e.message);
            post(StoreMsg::Untrashed(result));
        });
    }

    pub(super) fn handle_media(&mut self, msg: StoreMsg) {
        match msg {
            StoreMsg::AudioStatus(status) => {
                self.media.audio_progress = Some(Progress::from_value(&status));
                self.notify();
            }
            StoreMsg::AudioDone(result) => {
                match result {
                    Ok(v) => {
                        if let Some(items) = v.get("items").and_then(Value::as_object) {
                            self.media.audio_info = Arc::new(items.iter().map(|(p, info)| (path_key(p), info.as_array().cloned().unwrap_or_default())).collect());
                            self.media.audio_rev += 1;
                        }
                        self.media.audio_progress = v.get("error").and_then(Value::as_str).map(|e| Progress { error: Some(e.to_string()), ..Progress::default() });
                    }
                    Err(e) => self.media.audio_progress = Some(Progress { error: Some(e), ..Progress::default() }),
                }
                self.notify();
            }
            StoreMsg::Spectrum { result, done } => {
                match result {
                    Ok(status) => {
                        self.set_spectrum(&status);
                        if done && std::mem::take(&mut self.media.recheck_ffmpeg) && status.get("available").and_then(Value::as_bool) == Some(false) {
                            self.toast(t("quality.stillMissing"));
                        }
                        if !done || status.get("running").and_then(Value::as_bool) == Some(true) {
                            self.follow_spectrum();
                        }
                        if done && status.get("running").and_then(Value::as_bool) != Some(true) {
                            self.media.following = false;
                        }
                    }
                    Err(e) => {
                        self.media.following = false;
                        self.media.spectrum_progress = Some(Progress { error: Some(e), ..Progress::default() });
                    }
                }
                self.notify();
            }
            StoreMsg::Folders { result, refresh } => {
                self.folders_loading = false;
                match result {
                    Ok(scan) => {
                        self.folder_scan = Some(std::sync::Arc::new(scan));
                        if refresh {
                            self.toast(t("folders.foldersRescanned"));
                        }
                    }
                    Err(e) => self.folders_error = Some(e),
                }
                if refresh && !self.media.audio_progress.as_ref().is_some_and(|p| p.running) {
                    self.load_audio_info(); // new files' formats (cached ones are skipped)
                }
                self.notify();
            }
            StoreMsg::Cues { id, data } => {
                self.media.file_cues.insert(id, FileData::from_value(&data));
                self.media.cues_rev += 1;
                self.notify_cues();
            }
            StoreMsg::Trashed(result) => match result {
                Ok(v) => {
                    let done: Vec<String> = v["results"].as_array().into_iter().flatten().filter(|r| r["ok"] == true).filter_map(|r| r["path"].as_str().map(str::to_string)).collect();
                    if !done.is_empty() {
                        self.last_trashed = done.clone();
                        self.set_screen_mark(&done, None);
                        self.toast_with(trn(done.len() as i64, "folders.trashed", &[]), t("common.restore"), ToastAction::RestoreFiles(done.clone()), 10.0);
                    }
                    if let Some(f) = v["results"].as_array().into_iter().flatten().find(|r| r["ok"] != true) {
                        self.toast_danger(format!("{}{}{}", t("folders.trashPartial"), t("sep.colon"), f["error"].as_str().unwrap_or("")));
                    }
                    self.refresh_snapshot(crate::store::Reload::Quiet); // the server took a fresh snapshot before trashing
                    self.load_folders(true);
                }
                Err(e) => self.toast_danger(tr("folders.trashFailed", &[("error", &e)])),
            },
            StoreMsg::Untrashed(result) => match result {
                Ok(v) => {
                    let back: Vec<&str> = v["results"].as_array().into_iter().flatten().filter(|r| r["ok"] == true).filter_map(|r| r["path"].as_str()).collect();
                    self.last_trashed.retain(|p| !back.contains(&p.as_str()));
                    self.toast(trn(back.len() as i64, "folders.restored", &[]));
                    if let Some(f) = v["results"].as_array().into_iter().flatten().find(|r| r["ok"] != true) {
                        self.toast_danger(format!("{}{}{}", t("folders.restorePartial"), t("sep.colon"), f["error"].as_str().unwrap_or("")));
                    }
                    self.load_folders(true);
                }
                Err(e) => self.toast_danger(tr("folders.restoreFailed", &[("error", &e)])),
            },
            _ => {}
        }
    }
}
