//! Applying the plan to Serato (Serato closed): rehearse on a private copy, back up, write the music
//! files, write the databases, verify; and putting a backup back. Only one at a time, and quitting
//! waits for it (wait_idle), so the two databases are never cut off in the middle of a commit.

use super::apply::{self, AErr};
use super::{Backend, Fail, filetags, serato};
use crate::i18n::tr;
use serde_json::{Map, Value, json};
use std::path::Path;
use std::time::{Duration, Instant};

impl Backend {
    fn now_secs(&self) -> i64 {
        self.fixed_now.unwrap_or_else(super::clock::now_secs)
    }

    fn serato_running(&self) -> bool {
        self.check_serato && serato::running()
    }

    /// POST /api/apply: the result, or {ok: false, error} when nothing was written.
    pub(super) fn apply_route(&self, body: &Value) -> Result<Value, Fail> {
        let order = body.get("expectedOrder");
        let valid = body.get("changes").is_some_and(Value::is_array) && body.get("expected").is_some_and(Value::is_object) && order.is_none_or(|o| o.is_object() || o.is_null());
        if !valid {
            return Err(Fail::BadRequest(tr("request.invalidApply", &[])));
        }
        let changes = body["changes"].as_array().cloned().unwrap_or_default();
        let expected = body["expected"].as_object().cloned().unwrap_or_default();
        let order = order.and_then(Value::as_object).cloned();
        Ok(match self.apply(&changes, &expected, order.as_ref()) {
            Ok(v) => v,
            Err(e) => json!({ "ok": false, "error": e.message() }),
        })
    }

    pub(super) fn apply(&self, changes: &[Value], expected: &Map<String, Value>, order: Option<&Map<String, Value>>) -> Result<Value, AErr> {
        let Ok(_held) = self.apply_lock.try_lock() else {
            return Err(AErr::Apply(tr("server.alreadyApplying", &[])));
        };
        let mut result = self.write_serato(changes, expected, order)?;
        // Only now, with the database committed, rejected songs' files go to the Trash (trash()
        // takes a fresh snapshot and refuses any file Serato still uses).
        let doomed: Vec<String> = result["removed"].as_array().into_iter().flatten().filter(|r| r["deleteFile"].as_bool().unwrap_or(false)).filter_map(|r| r["path"].as_str().map(str::to_string)).collect();
        if doomed.is_empty() {
            let _ = self.refresh_library();
        } else {
            result["trashed"] = match self.trash(&doomed) {
                Ok(v) => v["results"].clone(),
                Err(e) => Value::Array(doomed.iter().map(|p| json!({"path": p, "ok": false, "error": fail_text(e.clone_msg())})).collect()),
            };
        }
        Ok(result)
    }

    /// Steps 1–3 of apply: rehearse, back up, write the files and the databases (apply_lock held).
    fn write_serato(&self, changes: &[Value], expected: &Map<String, Value>, order: Option<&Map<String, Value>>) -> Result<Value, AErr> {
        let os = |e: std::io::Error| AErr::Apply(tr("applyError.fileError", &[("error", &e)]));
        if self.serato_running() {
            return Err(AErr::Apply(tr("server.seratoOpen", &[])));
        }
        let busy = serato::files_in_use(&self.serato_dir);
        if !busy.is_empty() {
            return Err(AErr::Apply(tr("server.databaseInUse", &[("files", &busy.join(", "))])));
        }
        let details = |p: &str| super::afinfo::file_details(p, &self.ffmpeg);
        // 1) Rehearse on a private copy: any problem stops here, before Serato is touched.
        let rehearsal = self.data_dir.join("apply-rehearsal");
        let rehearsed = {
            let _ = std::fs::remove_dir_all(&rehearsal);
            let copied = (|| -> std::io::Result<()> {
                std::fs::create_dir(&rehearsal)?;
                for name in ["master.sqlite", "master.sqlite-wal", "master.sqlite-shm", "root.sqlite"] {
                    if self.serato_dir.join(name).exists() {
                        std::fs::copy(self.serato_dir.join(name), rehearsal.join(name))?;
                    }
                }
                Ok(())
            })();
            let r = copied.map_err(os).and_then(|_| {
                let opts = apply::Options { expected: Some(expected), expected_order: order, dry_run: false, file_sizes: &[], now: self.now_secs(), details: &details };
                apply::apply_changes(&rehearsal, changes, &opts)
            });
            let _ = std::fs::remove_dir_all(&rehearsal); // a copy of the whole library: not left behind
            r?
        };
        // Genres, comments, colors, cues and grids also go into the music files; every file's change
        // is worked out first, and a file that cannot be written is reported.
        let items: Vec<Map<String, Value>> = rehearsed["fileTags"].as_array().into_iter().flatten().filter_map(|v| v.as_object().cloned()).collect();
        let (plans, skipped) = filetags::plan_files(&items);
        // 2) Back up the real databases and clone the files about to be written into the same backup.
        let dest = apply::backup(&self.serato_dir, &self.backups_dir, super::BEFORE_APPLY)?;
        let files_dir = dest.join("files");
        let (mut written, mut failed) = (Vec::new(), Vec::new());
        if !plans.is_empty() {
            filetags::backup_files(&plans.iter().map(|(_, p)| p.path.clone()).collect::<Vec<_>>(), &files_dir).map_err(os)?;
            (written, failed) = filetags::write_files(plans, &files_dir);
        }
        // 3) Write the databases (one transaction, verified before commit). If that fails, the files go back.
        let sizes: Vec<(i64, u64)> = written.iter().filter(|(_, p)| p.pieces.is_some()).filter_map(|(item, p)| Some((item.get("asset")?.as_i64()?, p.size))).collect();
        let opts = apply::Options { expected: Some(expected), expected_order: order, dry_run: false, file_sizes: &sizes, now: self.now_secs(), details: &details };
        let mut result = match apply::apply_changes(&self.serato_dir, changes, &opts) {
            Ok(r) => r,
            Err(e) => {
                if !written.is_empty() {
                    let paths: std::collections::HashSet<&str> = written.iter().map(|(_, p)| p.path.as_str()).collect();
                    let manifest = super::json::read(&files_dir.join(filetags::MANIFEST)).and_then(|v| v.as_array().cloned()).unwrap_or_default();
                    let entries: Vec<Value> = manifest.into_iter().filter(|m| m["path"].as_str().is_some_and(|p| paths.contains(p))).collect();
                    filetags::restore_files(&files_dir, Some(entries));
                }
                return Err(e);
            }
        };
        result["backup"] = json!(dest.to_string_lossy());
        let mut not_written = skipped;
        not_written.extend(failed);
        let no_serato: Vec<Value> = written.iter().filter(|(_, p)| p.warnings.contains(&"noSeratoData")).map(|(item, _)| filetags::who(item)).collect();
        result["files"] = json!({ "written": written.len(), "notWritten": not_written, "noSeratoData": no_serato });
        Ok(result)
    }

    /// POST /api/apply/restore: puts a backup's databases (and the music files that apply wrote) back.
    pub(super) fn restore_route(&self, body: &Value) -> Value {
        let backup = body.get("backup").map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string)).unwrap_or_default();
        match self.restore_serato(&backup) {
            Ok(v) => v,
            Err(e) => json!({ "ok": false, "error": e.message() }),
        }
    }

    fn restore_serato(&self, backup_dir: &str) -> Result<Value, AErr> {
        let target = std::fs::canonicalize(backup_dir).unwrap_or_else(|_| Path::new(backup_dir).to_path_buf());
        let root = std::fs::canonicalize(&self.backups_dir).unwrap_or_else(|_| self.backups_dir.clone());
        if !target.starts_with(&root) || backup_dir.is_empty() {
            return Err(AErr::Apply(tr("server.notABackup", &[])));
        }
        let (restored, failed) = {
            let Ok(_held) = self.apply_lock.try_lock() else {
                return Err(AErr::Apply(tr("server.alreadyApplying", &[])));
            };
            let busy = serato::files_in_use(&self.serato_dir);
            if !busy.is_empty() {
                return Err(AErr::Apply(tr("server.databaseInUse", &[("files", &busy.join(", "))])));
            }
            if self.serato_running() {
                return Err(AErr::Apply(tr("backup.seratoOpen", &[])));
            }
            apply::restore(&self.serato_dir, &target)?;
            // Music files whose tags that apply wrote go back too (their clones are in files/).
            filetags::restore_files(&target.join("files"), None)
        };
        let _ = self.refresh_library();
        Ok(json!({ "ok": true, "restoredFrom": target.to_string_lossy(), "filesRestored": restored.len(), "filesFailed": failed }))
    }

    /// Waits until nothing is being written to Serato (an apply or a restore finishes first; none can
    /// start meanwhile while the caller holds on). Returns whether it was idle within `timeout`.
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        let started = Instant::now();
        loop {
            if self.apply_lock.try_lock().is_ok() {
                return true;
            }
            if started.elapsed() >= timeout {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

trait CloneMsg {
    fn clone_msg(&self) -> String;
}

impl CloneMsg for Fail {
    fn clone_msg(&self) -> String {
        match self {
            Fail::BadRequest(m) | Fail::NotFound(m) | Fail::Unavailable(m) | Fail::Os(m) => m.clone(),
            Fail::Conflict { message, .. } => message.clone(),
        }
    }
}

fn fail_text(m: String) -> String {
    m
}
