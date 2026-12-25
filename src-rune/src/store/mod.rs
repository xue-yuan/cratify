//! The app's state from the server (store.js): the Serato snapshot and the staged plan (every edit
//! is a "change" holding ops), the documents the app edits as a whole (plan, screen, rules, notes,
//! marks) and their saving, and what is read about files (formats, spectrum, hot cues, beatgrids).
//!
//! Requests run off the UI thread and come back as `StoreMsg`; things to tell the user come out as
//! `ToastReq`s for the app to show.

mod edit;
pub mod media;
#[cfg(test)]
mod tests;

pub use edit::GridRun;
pub use media::SuspectFile;

use crate::http::{self, ApiError};
use crate::i18n::{t, tr};
use crate::model::analysis::{Profiles, Rules, build_profiles, classification_rules};
use crate::model::plan_text::{self, Ctx};
use crate::model::{Base, Eff, apply_plan, build_base, path_key};
use indexmap::IndexSet;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const DOCS: [&str; 5] = ["plan", "screen", "rules", "notes", "marks"];
const SAVE_DELAY: Duration = Duration::from_millis(250);

/// Why the Serato library is read again, which says what to tell afterwards.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Reload {
    /// After the app's own writes (an apply, trashing): only a failure is told.
    Quiet,
    /// The reload button or ⌘R.
    Asked,
    /// Serato changed its library while the app was open (watch.rs); a failure is tried again on
    /// the next poll.
    Watched,
}

pub enum StoreMsg {
    Saved { name: &'static str, result: Result<i64, ApiError>, fail_key: &'static str },
    Snapshot { result: Result<Value, String>, reload: Reload },
    AudioStatus(Value),
    AudioDone(Result<Value, String>),
    Spectrum { result: Result<Value, String>, done: bool },
    Folders { result: Result<Value, String>, refresh: bool },
    Cues { id: i64, data: Value },
    Trashed(Result<Value, String>),
    Untrashed(Result<Value, String>),
}

/// What a toast's button does.
#[derive(Clone, Debug)]
pub enum ToastAction {
    Undo(String),
    Reload,
    OpenApply,
    RestoreNote(Value, usize),
    /// Stages these ops again (a take-back undone).
    Commit(Value, Vec<Value>),
    /// The Sort view moves on to the next unsorted crate.
    NextCrate,
    /// Puts files moved to the Trash back.
    RestoreFiles(Vec<String>),
}

pub struct ToastReq {
    pub text: String,
    pub danger: bool,
    pub action: Option<(String, ToastAction)>,
    pub seconds: f64,
}

/// Posts a message back to the UI thread (and wakes it).
pub type Poster = Arc<dyn Fn(StoreMsg) + Send + Sync>;

#[derive(Default)]
pub struct Screen {
    pub reject: IndexSet<String>,
    pub keep: IndexSet<String>,
}

#[derive(Default)]
pub struct Marks {
    pub genuine: IndexSet<String>,
    pub dismissed_duplicates: IndexSet<String>,
    pub pinned_crates: Vec<Value>,
}

#[derive(Default)]
struct Saver {
    busy: bool,
    queued: Option<(Value, &'static str)>,
}

pub struct Store {
    /// Shared (Arc) so the folder report and the transcode list can be worked out on a thread of
    /// their own (`derived`).
    pub base: Arc<Base>,
    /// plan.json without its rev: { version, changes, ... }.
    pub plan: Map<String, Value>,
    pub eff: Arc<Eff>,
    /// Goes up on every change, so views can tell when to look again.
    pub version: u64,
    /// Goes up on every change but one only the player's hot cues or beatgrid show, so what is
    /// worked out from the library (the folder report, the sidebar's numbers) is not again.
    pub data_version: u64,
    /// Goes up each time the plan is run again.
    pub eff_version: u64,
    /// Goes up when running the plan again may have changed more than hot cues and beatgrids.
    pub shape_version: u64,
    /// `shape_key` of the plan last run (None: the library changed, run it all again).
    shape_key: Option<u64>,
    profiles: Option<Profiles>,
    rules: Option<Arc<Rules>>,
    /// Goes up when the classification rules change (the plan, or a crate set (not) to count as sorted).
    pub rules_rev: u64,
    pub folder_scan: Option<Arc<Value>>,
    /// Goes up when a folder file is marked kept or rejected.
    pub screen_rev: u64,
    pub screen: Screen,
    pub last_trashed: Vec<String>,
    /// The folder scan is being read (or re-read), or why it could not be.
    pub folders_loading: bool,
    pub folders_error: Option<String>,
    pub notes: Vec<Value>,
    pub notes_error: Option<String>,
    pub rule_overrides: HashMap<String, String>,
    pub marks: Marks,
    pub revs: HashMap<&'static str, i64>,
    pub conflicts: HashSet<&'static str>,
    savers: HashMap<&'static str, Saver>,
    plan_due: Option<Instant>,
    screen_due: Option<Instant>,
    conflict_toast_at: Option<Instant>,
    pub settings: Value,
    pub grid_run: Option<GridRun>,
    pub media: media::Media,
    poster: Option<Poster>,
    pub toasts: Vec<ToastReq>,
}

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// A short random id, as the web version's uid().
pub fn uid() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEED: AtomicU64 = AtomicU64::new(0);
    let mut x = SEED.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed) ^ (now_ms() as u64).wrapping_mul(0x2545_F491_4F6C_DD1D);
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    let mut s = String::new();
    for _ in 0..8 {
        s.push(char::from_digit((x % 36) as u32, 36).unwrap());
        x /= 36;
    }
    s
}

fn set_of(v: Option<&Value>) -> IndexSet<String> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

/// Reads the library and the documents (blocking: call it off the UI thread).
pub fn load() -> Result<Store, String> {
    let settings = http::get("/api/settings").map_err(|e| e.message)?;
    let handles: Vec<_> = DOCS.iter().map(|&name| (name, std::thread::spawn(move || http::get(&format!("/api/{name}"))))).collect();
    let lib = http::get("/api/library").map_err(|e| e.message)?;
    let mut docs: HashMap<&'static str, Value> = HashMap::new();
    let mut revs = HashMap::new();
    for (name, h) in handles {
        let doc = match h.join() {
            Ok(Ok(v)) => v,
            // notes.json unreadable: the view says so and refuses to save, so nothing is lost
            Ok(Err(e)) if name == "notes" => json!({ "error": e.message }),
            Ok(Err(e)) => return Err(e.message),
            Err(_) => return Err(format!("{name}: failed")),
        };
        if let Some(rev) = doc.get("rev").and_then(Value::as_i64) {
            revs.insert(name, rev);
        }
        docs.insert(name, doc);
    }
    let base = build_base(&lib);
    let mut plan = docs.remove("plan").and_then(|p| p.as_object().cloned()).unwrap_or_default();
    plan.remove("rev");
    plan.entry("version").or_insert(json!(1));
    plan.entry("changes").or_insert(json!([]));
    let changes: Vec<Value> = plan["changes"].as_array().cloned().unwrap_or_default();
    let eff = apply_plan(&base, &changes);
    let screen = docs.get("screen").cloned().unwrap_or(Value::Null);
    let notes = docs.get("notes").cloned().unwrap_or(Value::Null);
    let rules = docs.get("rules").cloned().unwrap_or(Value::Null);
    let marks = docs.get("marks").cloned().unwrap_or(Value::Null);
    Ok(Store {
        base: Arc::new(base),
        plan,
        eff: Arc::new(eff),
        version: 1,
        data_version: 1,
        eff_version: 1,
        shape_version: 1,
        shape_key: Some(shape_key(&changes)),
        profiles: None,
        rules: None,
        rules_rev: 0,
        folder_scan: None,
        screen_rev: 0,
        screen: Screen { reject: set_of(screen.get("reject")), keep: set_of(screen.get("keep")) },
        last_trashed: Vec::new(),
        folders_loading: false,
        folders_error: None,
        notes: notes.get("notes").and_then(Value::as_array).cloned().unwrap_or_default(),
        notes_error: notes.get("error").and_then(Value::as_str).map(str::to_string),
        rule_overrides: rules
            .get("overrides")
            .and_then(Value::as_object)
            .map(|o| o.iter().filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string()))).collect())
            .unwrap_or_default(),
        marks: Marks {
            genuine: set_of(marks.get("genuine")),
            dismissed_duplicates: set_of(marks.get("dismissedDuplicates")),
            pinned_crates: marks.get("pinnedCrates").and_then(Value::as_array).cloned().unwrap_or_default(),
        },
        revs,
        conflicts: HashSet::new(),
        savers: HashMap::new(),
        plan_due: None,
        screen_due: None,
        conflict_toast_at: None,
        settings,
        grid_run: None,
        media: media::Media::default(),
        poster: None,
        toasts: Vec::new(),
    })
}

impl Store {
    pub fn attach(&mut self, poster: Poster) {
        self.poster = Some(poster);
    }

    fn post(&self) -> Poster {
        self.poster.clone().unwrap_or_else(|| Arc::new(|_| {}))
    }

    pub fn toast(&mut self, text: String) {
        self.toasts.push(ToastReq { text, danger: false, action: None, seconds: 3.5 });
    }

    pub fn toast_with(&mut self, text: String, label: String, action: ToastAction, seconds: f64) {
        self.toasts.push(ToastReq { text, danger: false, action: Some((label, action)), seconds });
    }

    pub fn toast_danger(&mut self, text: String) {
        self.toasts.push(ToastReq { text, danger: true, action: None, seconds: 8.0 });
    }

    pub fn changes(&self) -> &[Value] {
        self.plan.get("changes").and_then(Value::as_array).map_or(&[], Vec::as_slice)
    }

    pub fn changes_mut(&mut self) -> &mut Vec<Value> {
        if !self.plan.get("changes").is_some_and(Value::is_array) {
            self.plan.insert("changes".into(), json!([]));
        }
        self.plan.get_mut("changes").and_then(Value::as_array_mut).unwrap()
    }

    pub fn recompute(&mut self) {
        self.eff = Arc::new(apply_plan(&self.base, self.changes()));
        self.eff_version += 1;
        let shape = shape_key(self.changes());
        if self.shape_key == Some(shape) {
            // Only hot cues or beatgrids changed: the crates, songs and tags are as they were.
            self.notify_cues();
            return;
        }
        self.shape_key = Some(shape);
        self.shape_version += 1;
        self.profiles = None;
        self.rules = Some(Arc::new(classification_rules(&self.base, &self.eff, &self.rule_overrides)));
        self.rules_rev += 1;
        self.notify();
    }

    pub fn notify(&mut self) {
        self.version += 1;
        self.data_version += 1;
    }

    /// A change only the player's hot cues or beatgrid show (a cue staged, a file's cues read).
    pub fn notify_cues(&mut self) {
        self.version += 1;
    }

    /// The crate profiles if built (the poll builds them while the Sort view is open).
    pub fn profiles_now(&self) -> Option<&Profiles> {
        self.profiles.as_ref()
    }

    pub fn profiles(&mut self) -> &Profiles {
        if self.profiles.is_none() {
            self.profiles = Some(build_profiles(&self.base, &self.eff));
        }
        self.profiles.as_ref().unwrap()
    }

    pub fn rules(&mut self) -> &Rules {
        if self.rules.is_none() {
            self.rules = Some(Arc::new(classification_rules(&self.base, &self.eff, &self.rule_overrides)));
            self.rules_rev += 1;
        }
        self.rules.as_ref().unwrap()
    }

    /// The rules, shared (for the folder report's thread).
    pub fn rules_arc(&mut self) -> Arc<Rules> {
        self.rules();
        self.rules.clone().unwrap()
    }

    /// The rules as last computed (views call `rules()` once per update first).
    pub fn rules_now(&self) -> Option<&Rules> {
        self.rules.as_deref()
    }

    pub fn set_library(&mut self, lib: &Value) {
        self.base = Arc::new(build_base(lib));
        self.shape_key = None;
        self.recompute();
    }

    // ---------- documents ----------

    /// Saves a document the app edits as a whole. Saves of one document run one after another, each
    /// with the revision it was based on; when another window changed it, the server refuses and
    /// this one stops saving it until reloaded, so neither silently overwrites the other.
    pub fn save_doc(&mut self, name: &'static str, body: Value, fail_key: &'static str) {
        if self.conflicts.contains(name) {
            self.warn_conflict();
            return;
        }
        let saver = self.savers.entry(name).or_default();
        if saver.busy {
            saver.queued = Some((body, fail_key));
            return;
        }
        saver.busy = true;
        let mut body = body;
        body["rev"] = json!(self.revs.get(name).copied().unwrap_or(0));
        let post = self.post();
        std::thread::spawn(move || {
            let result = http::put(&format!("/api/{name}"), &body).map(|v| v.get("rev").and_then(Value::as_i64).unwrap_or(0));
            post(StoreMsg::Saved { name, result, fail_key });
        });
    }

    /// The same save, now and blocking (the app is quitting).
    fn save_doc_now(&mut self, name: &'static str, body: Value) {
        if self.conflicts.contains(name) {
            return;
        }
        let mut body = body;
        body["rev"] = json!(self.revs.get(name).copied().unwrap_or(0));
        if let Ok(v) = http::put(&format!("/api/{name}"), &body)
            && let Some(rev) = v.get("rev").and_then(Value::as_i64)
        {
            self.revs.insert(name, rev);
        }
    }

    fn warn_conflict(&mut self) {
        if self.conflict_toast_at.is_some_and(|t| t.elapsed() < Duration::from_secs(10)) {
            return;
        }
        self.conflict_toast_at = Some(Instant::now());
        self.toasts.push(ToastReq { text: t("store.conflict"), danger: true, action: Some((t("store.reloadPage"), ToastAction::Reload)), seconds: 600.0 });
    }

    fn plan_body(&self) -> Value {
        let mut body = Value::Object(self.plan.clone());
        if let Some(at) = self.base.snapshot.get("takenAt") {
            body["snapshotTakenAt"] = at.clone();
        }
        body
    }

    fn screen_body(&self) -> Value {
        json!({ "reject": self.screen.reject.iter().collect::<Vec<_>>(), "keep": self.screen.keep.iter().collect::<Vec<_>>() })
    }

    pub fn save_marks(&mut self) {
        let body = json!({
            "genuine": self.marks.genuine.iter().collect::<Vec<_>>(),
            "dismissedDuplicates": self.marks.dismissed_duplicates.iter().collect::<Vec<_>>(),
            "pinnedCrates": self.marks.pinned_crates,
        });
        self.save_doc("marks", body, "store.saveMarksFailed");
    }

    /// Saves the plan 250 ms after the last edit.
    pub fn persist(&mut self) {
        self.plan_due = Some(Instant::now() + SAVE_DELAY);
    }

    /// Runs saves that are due; returns when the next one is (for a wake).
    pub fn tick(&mut self) -> Option<Instant> {
        let now = Instant::now();
        if self.plan_due.is_some_and(|d| d <= now) {
            self.plan_due = None;
            let body = self.plan_body();
            self.save_doc("plan", body, "store.savePlanFailed");
        }
        if self.screen_due.is_some_and(|d| d <= now) {
            self.screen_due = None;
            let body = self.screen_body();
            self.save_doc("screen", body, "store.saveScreenFailed");
        }
        [self.plan_due, self.screen_due].into_iter().flatten().min()
    }

    /// Whether the plan on the server is this one: no save waiting or on its way.
    pub fn plan_settled(&self) -> bool {
        self.plan_due.is_none() && !self.savers.get("plan").is_some_and(|s| s.busy || s.queued.is_some())
    }

    /// The app is going away: saves still waiting out their 250 ms are sent now.
    pub fn flush_saves(&mut self) {
        if self.plan_due.take().is_some() {
            let body = self.plan_body();
            self.save_doc_now("plan", body);
        }
        if self.screen_due.take().is_some() {
            let body = self.screen_body();
            self.save_doc_now("screen", body);
        }
    }

    /// Handles an answer from the server.
    pub fn handle(&mut self, msg: StoreMsg) {
        match msg {
            StoreMsg::Saved { name, result, fail_key } => {
                let saver = self.savers.entry(name).or_default();
                saver.busy = false;
                let queued = saver.queued.take();
                match result {
                    Ok(rev) => {
                        self.revs.insert(name, rev);
                    }
                    Err(e) if e.status == 409 => {
                        self.conflicts.insert(name);
                        self.warn_conflict();
                        return;
                    }
                    Err(e) => self.toast_danger(tr(fail_key, &[("error", &e.message)])),
                }
                if let Some((body, key)) = queued {
                    self.save_doc(name, body, key);
                }
            }
            StoreMsg::Snapshot { result, reload } => match result {
                Ok(lib) => {
                    self.set_library(&lib);
                    if reload != Reload::Quiet {
                        let n = self.eff.issues.len();
                        if n > 0 {
                            self.toast_danger(crate::i18n::trn(n as i64, "common.snapshotUpdatedIssues", &[]));
                        } else {
                            self.toast(t(if reload == Reload::Watched { "watch.libraryReloaded" } else { "app.snapshotUpdated" }));
                        }
                    }
                }
                Err(_) if reload == Reload::Watched => {}
                Err(e) => self.toast_danger(tr("app.readFailed", &[("error", &e)])),
            },
            other => self.handle_media(other),
        }
    }

    /// Copies the Serato database again (Serato can stay open).
    pub fn refresh_snapshot(&mut self, reload: Reload) {
        let post = self.post();
        std::thread::spawn(move || {
            let result = http::post("/api/snapshot", &json!({})).map_err(|e| e.message);
            post(StoreMsg::Snapshot { result, reload });
        });
    }

    // ---------- text for the plan ----------

    pub fn quality_label(&self, id: i64) -> Option<String> {
        self.base.tracks.get(&id).map(|t| self.track_quality(t).label)
    }

    pub fn text_ctx<'a>(&'a self, quality: &'a dyn Fn(i64) -> Option<String>) -> Ctx<'a> {
        Ctx { base: &self.base, eff: &self.eff, changes: self.changes(), quality }
    }

    pub fn change_title(&self, ci: usize) -> String {
        let q = |id: i64| self.quality_label(id);
        plan_text::change_title(&self.text_ctx(&q), ci)
    }

    pub fn op_text(&self, ci: usize, oi: usize) -> String {
        let q = |id: i64| self.quality_label(id);
        let ctx = self.text_ctx(&q);
        let op = &self.changes()[ci]["ops"][oi];
        plan_text::op_text(&ctx, op, self.eff.step_names.get(&(ci, oi)))
    }

    /// Text of an op not (yet) in the plan.
    pub fn loose_op_text(&self, op: &Value) -> String {
        let q = |id: i64| self.quality_label(id);
        plan_text::op_text(&self.text_ctx(&q), op, None)
    }

    pub fn track_label(&self, id: i64) -> String {
        let q = |id: i64| self.quality_label(id);
        plan_text::track_name(&self.text_ctx(&q), &json!(id))
    }

    pub fn crate_label(&self, id: &crate::model::Id) -> String {
        let q = |id: i64| self.quality_label(id);
        plan_text::crate_name(&self.text_ctx(&q), &id.to_value())
    }

    // ---------- marks ----------

    pub fn set_duplicates_dismissed(&mut self, keys: &[String], on: bool) {
        for k in keys {
            if on {
                self.marks.dismissed_duplicates.insert(k.clone());
            } else {
                self.marks.dismissed_duplicates.shift_remove(k);
            }
        }
        self.notify();
        self.save_marks();
    }

    pub fn clear_dismissed_duplicates(&mut self) {
        self.marks.dismissed_duplicates.clear();
        self.notify();
        self.save_marks();
    }

    pub fn set_pinned_crates(&mut self, ids: Vec<Value>) {
        self.marks.pinned_crates = ids;
        self.notify();
        self.save_marks();
    }

    pub fn set_genuine(&mut self, path: &str, on: bool) {
        let k = path_key(path);
        if on {
            self.marks.genuine.insert(k);
        } else {
            self.marks.genuine.shift_remove(&k);
        }
        self.media.genuine_rev += 1;
        self.notify();
        self.save_marks();
    }

    // ---------- classification overrides (rules.json) ----------

    pub fn set_classify_override(&mut self, crate_id: &str, value: Option<&str>) {
        let mut next = self.rule_overrides.clone();
        match value {
            Some(v) => {
                next.insert(crate_id.to_string(), v.to_string());
            }
            None => {
                next.remove(crate_id);
            }
        }
        self.save_classify_overrides(next);
    }

    pub fn save_classify_overrides(&mut self, overrides: HashMap<String, String>) {
        self.rule_overrides = overrides;
        self.rules = Some(Arc::new(classification_rules(&self.base, &self.eff, &self.rule_overrides)));
        self.rules_rev += 1;
        self.notify();
        let body = json!({ "overrides": self.rule_overrides });
        self.save_doc("rules", body, "store.saveRulesFailed");
    }

    // ---------- screening files not in Serato ----------

    /// mark: "reject" | "keep" | None (clear).
    pub fn set_screen_mark(&mut self, paths: &[String], mark: Option<&str>) {
        for p in paths {
            self.screen.reject.shift_remove(p);
            self.screen.keep.shift_remove(p);
            match mark {
                Some("reject") => {
                    self.screen.reject.insert(p.clone());
                }
                Some("keep") => {
                    self.screen.keep.insert(p.clone());
                }
                _ => {}
            }
        }
        self.screen_rev += 1;
        self.notify();
        self.screen_due = Some(Instant::now() + SAVE_DELAY);
    }

    // ---------- notes (notes.json; never written to Serato) ----------

    /// What a note keeps about its song: the Serato id and file, plus title / artist to show.
    pub fn song_ref(&self, track: Option<&crate::model::Track>, path: &str) -> Value {
        match track {
            Some(t) => json!({
                "id": t.id,
                "path": crate::model::analysis::effective_path(&self.eff, t),
                "title": t.name(),
                "artist": t.artist,
            }),
            None => {
                let name = crate::model::base_name(path);
                let title = name.rsplit_once('.').map_or(name, |(a, _)| a);
                json!({ "path": path, "title": title, "artist": "" })
            }
        }
    }

    /// The library song a note points to now: by Serato id, else by file.
    pub fn note_track(&self, song: &Value) -> Option<&crate::model::Track> {
        if let Some(id) = song.get("id").and_then(Value::as_i64)
            && let Some(t) = self.base.tracks.get(&id)
        {
            return Some(t);
        }
        let path = song.get("path").and_then(Value::as_str)?;
        let k = path_key(path);
        self.base.tracks.values().find(|t| path_key(crate::model::analysis::effective_path(&self.eff, t)) == k)
    }

    /// Notes about this library song, newest first.
    pub fn notes_for(&self, track_id: i64) -> Vec<&Value> {
        self.notes.iter().filter(|n| self.note_track(&n["song"]).is_some_and(|t| t.id == track_id)).collect()
    }

    pub fn notes_for_path(&self, path: &str) -> Vec<&Value> {
        let k = path_key(path);
        match self.base.tracks.values().find(|t| path_key(crate::model::analysis::effective_path(&self.eff, t)) == k) {
            Some(t) => self.notes_for(t.id),
            None => self
                .notes
                .iter()
                .filter(|n| n["song"].get("id").is_none_or(Value::is_null) && n["song"].get("path").and_then(Value::as_str).is_some_and(|p| path_key(p) == k))
                .collect(),
        }
    }

    pub fn add_note(&mut self, text: &str, song: Value) -> Value {
        let now = now_ms();
        let note = json!({ "id": format!("n{}{}", radix36(now as u64), &uid()[..4]), "text": text, "song": song, "created": now, "updated": now });
        let mut notes = vec![note.clone()];
        notes.extend(self.notes.iter().cloned());
        self.set_notes(notes);
        note
    }

    pub fn update_note(&mut self, id: &str, text: &str) {
        let now = now_ms();
        let notes = self
            .notes
            .iter()
            .map(|n| {
                if n["id"] == id {
                    let mut n = n.clone();
                    n["text"] = json!(text);
                    n["updated"] = json!(now);
                    n
                } else {
                    n.clone()
                }
            })
            .collect();
        self.set_notes(notes);
    }

    /// Links a note to a song (or unlinks it with Null).
    pub fn set_note_song(&mut self, id: &str, song: Value) {
        let now = now_ms();
        let notes = self
            .notes
            .iter()
            .map(|n| {
                let mut n = n.clone();
                if n["id"] == id {
                    n["song"] = song.clone();
                    n["updated"] = json!(now);
                }
                n
            })
            .collect();
        self.set_notes(notes);
    }

    pub fn delete_note(&mut self, id: &str) {
        let Some(at) = self.notes.iter().position(|n| n["id"] == id) else { return };
        let note = self.notes[at].clone();
        let notes = self.notes.iter().filter(|n| n["id"] != id).cloned().collect();
        self.set_notes(notes);
        self.toasts.push(ToastReq { text: t("store.noteDeleted"), danger: false, action: Some((t("common.undo"), ToastAction::RestoreNote(note, at))), seconds: 6.0 });
    }

    pub fn restore_note(&mut self, note: Value, at: usize) {
        let mut notes = self.notes.clone();
        notes.insert(at.min(notes.len()), note);
        self.set_notes(notes);
    }

    pub fn set_notes(&mut self, notes: Vec<Value>) {
        if let Some(e) = self.notes_error.clone() {
            self.toast_danger(tr("common.notesReadFailed", &[("error", &e)]));
            return;
        }
        self.notes = notes;
        self.notify();
        let body = json!({ "notes": self.notes });
        self.save_doc("notes", body, "store.saveNotesFailed"); // right away, no delay
    }
}

pub fn radix36(mut x: u64) -> String {
    if x == 0 {
        return "0".into();
    }
    let mut out = Vec::new();
    while x > 0 {
        out.push(char::from_digit((x % 36) as u32, 36).unwrap());
        x /= 36;
    }
    out.iter().rev().collect()
}

/// A hash of the plan's ops other than hot cues and beatgrids. Those only fill `Eff::cues` and
/// `Eff::grids`, so while this holds still, so does everything else running the plan works out.
fn shape_key(changes: &[Value]) -> u64 {
    use std::hash::Hasher;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for op in changes.iter().flat_map(|c| c["ops"].as_array().into_iter().flatten()) {
        if !matches!(op["type"].as_str(), Some("setCue" | "setGrid")) {
            hash_value(op, &mut h);
        }
    }
    h.finish()
}

fn hash_value(v: &Value, h: &mut impl std::hash::Hasher) {
    use std::hash::Hash;
    match v {
        Value::Null => 0u8.hash(h),
        Value::Bool(b) => (1u8, b).hash(h),
        Value::Number(n) => match n.as_i64() {
            Some(i) => (2u8, i).hash(h),
            None => (3u8, n.as_f64().unwrap_or(0.0).to_bits()).hash(h),
        },
        Value::String(s) => (4u8, s).hash(h),
        Value::Array(a) => {
            (5u8, a.len()).hash(h);
            a.iter().for_each(|x| hash_value(x, h));
        }
        Value::Object(o) => {
            (6u8, o.len()).hash(h);
            for (k, x) in o {
                k.hash(h);
                hash_value(x, h);
            }
        }
    }
}
