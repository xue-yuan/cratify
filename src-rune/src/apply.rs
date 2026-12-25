//! Apply to Serato (applyDialog.js): writes the staged plan into Serato's library (Serato must be
//! closed). The server rehearses on a copy, backs up Serato's databases, writes in one transaction
//! and checks every crate against `expected` (computed here) before committing.

use crate::app::{Msg, State};
use crate::i18n::{t, tr, trn};
use crate::modal::{self, Modal};
use crate::model::{APPLY_SUPPORTED, Base, Id, apply_plan, value_text};
use crate::theme::{self, Theme};
use crate::ui::{self, Kind, Size};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Copy, PartialEq)]
pub enum Phase {
    Ready,
    /// Edits still being saved: the plan on the server must be this one before applying.
    Waiting,
    Running,
    Done,
    Failed,
}

pub struct ApplyDialog {
    pub status: Option<Value>,
    pub phase: Phase,
    pub result: Option<Value>,
}

impl ApplyDialog {
    pub fn running(&self) -> bool {
        matches!(self.phase, Phase::Running | Phase::Waiting)
    }
}

pub enum ApplyMsg {
    Status(Value),
    Result(Value),
    Restored(Value),
}

/// The changes Apply writes (only the ops it supports), and what stays in the plan.
fn split(changes: &[Value]) -> (Vec<Value>, Vec<Value>) {
    let mut supported = Vec::new();
    let mut later = Vec::new();
    for ch in changes {
        let ops = ch["ops"].as_array().cloned().unwrap_or_default();
        let ok: Vec<Value> = ops.iter().filter(|o| APPLY_SUPPORTED.contains(&o["type"].as_str().unwrap_or(""))).cloned().collect();
        later.extend(ops.into_iter().filter(|o| !APPLY_SUPPORTED.contains(&o["type"].as_str().unwrap_or(""))));
        if !ok.is_empty() {
            let mut c = ch.clone();
            c["ops"] = Value::Array(ok);
            supported.push(c);
        }
    }
    (supported, later)
}

/// What each crate holds after the plan, keyed by its path joined with U+0000 (as apply.py), and the
/// levels the plan put in a new order.
pub fn expected_tree(base: &Base, changes: &[Value]) -> Result<(Value, Value), String> {
    let eff = apply_plan(base, changes);
    if let Some(i) = eff.issues.first() {
        return Err(tr("apply.issue", &[("error", &i.message)]));
    }
    let key = |id: &Id| -> String {
        let mut parts = Vec::new();
        let mut cur = eff.crates.get(id);
        while let Some(c) = cur {
            parts.push(c.name.clone());
            cur = eff.crates.get(&c.parent);
        }
        parts.reverse();
        parts.join("\u{0}")
    };
    let mut out = Map::new();
    for id in eff.crates.keys() {
        let mut m: Vec<i64> = eff.members_of(id).to_vec();
        m.sort_unstable();
        m.dedup();
        out.insert(key(id), json!(m));
    }
    // Songs the plan adds have no Serato id yet: their plan id stands in.
    for imp in eff.imports.values() {
        if let Some(c) = imp.crate_id.as_ref().filter(|c| eff.crates.contains_key(*c))
            && let Some(list) = out.get_mut(&key(c)).and_then(Value::as_array_mut)
        {
            list.push(imp.id.clone());
        }
    }
    let mut order = Map::new();
    for ch in changes {
        for op in ch["ops"].as_array().into_iter().flatten() {
            if op["type"] != "moveCrate" || op.get("before").is_none() {
                continue;
            }
            let Some(parent) = Id::from_value(&op["parent"]) else { continue };
            if parent != eff.root_id && !eff.crates.contains_key(&parent) {
                continue;
            }
            let names: Vec<String> = eff.children_of(&parent).iter().map(|c| eff.crates[c].name.clone()).collect();
            order.insert(if parent == eff.root_id { String::new() } else { key(&parent) }, json!(names));
        }
    }
    Ok((Value::Object(out), Value::Object(order)))
}

/// Op kinds and how many of each, for the chips ("Add to crate 12").
pub fn count_kinds(changes: &[Value]) -> Vec<(String, usize)> {
    let mut c: Vec<(String, usize)> = Vec::new();
    for ch in changes {
        for op in ch["ops"].as_array().into_iter().flatten() {
            let ty = op["type"].as_str().unwrap_or("");
            let k = if ty == "moveCrate" && op["reorder"] == true {
                "reorderCrate".to_string()
            } else if ty == "setTag" {
                format!("setTag:{}", value_text(op.get("field")))
            } else {
                ty.to_string()
            };
            match c.iter_mut().find(|(x, _)| *x == k) {
                Some(e) => e.1 += 1,
                None => c.push((k, 1)),
            }
        }
    }
    c
}

pub fn kind_label(k: &str, apply: bool) -> String {
    let key = match k {
        "add" => "common.addToCrate",
        "remove" => "common.removeFromCrate",
        "createCrate" => "common.newCrate",
        "renameCrate" => "common.rename",
        "moveCrate" => "common.moveCrate",
        "importTrack" => "common.addToSerato",
        "reorderCrate" => "common.reorderCrate",
        "deleteCrate" => "common.deleteCrate",
        "mergeCrate" => "common.mergeCrate",
        "relocate" => "common.relocate",
        "setTag:genre" => "common.genre",
        "setTag:comments" => "common.comment",
        "setColor" => "common.color",
        "setCue" => "common.hotCues",
        "setGrid" => "common.beatgrid",
        "removeTrack" => {
            if apply {
                "apply.removeSongReject"
            } else {
                "plan.removeSong"
            }
        }
        other => return other.to_string(),
    };
    t(key)
}

fn send(s: &State, f: impl FnOnce() -> ApplyMsg + Send + 'static) {
    let (tx, w) = (s.tx.clone(), s.waker.clone());
    std::thread::spawn(move || {
        let _ = tx.send(Msg::Apply(f()));
        if let Some(w) = w {
            w();
        }
    });
}

pub fn open(s: &mut State) {
    s.modal = Some(Modal::Apply(ApplyDialog { status: None, phase: Phase::Ready, result: None }));
    refresh(s);
}

fn refresh(s: &mut State) {
    if let Some(Modal::Apply(a)) = &mut s.modal {
        a.status = None;
    }
    send(s, || ApplyMsg::Status(crate::http::get("/api/apply/status").unwrap_or_else(|e| json!({ "seratoRunning": true, "inUse": [], "error": e.message }))));
}

/// The last backup, for the Plan view's restore button.
pub fn load_status(s: &mut State) {
    send(s, || ApplyMsg::Status(crate::http::get("/api/apply/status").unwrap_or(Value::Null)));
}

fn start(s: &mut State) {
    let Some(st) = &mut s.store else { return };
    st.flush_saves();
    if let Some(Modal::Apply(a)) = &mut s.modal {
        a.phase = Phase::Waiting;
    }
    poll(s);
}

/// While waiting for saves: once the plan on the server is this one, applies.
pub fn poll(s: &mut State) {
    let waiting = matches!(&s.modal, Some(Modal::Apply(a)) if a.phase == Phase::Waiting);
    let Some(st) = &mut s.store else { return };
    if !waiting || !st.plan_settled() {
        return;
    }
    let fail = |s: &mut State, error: String| {
        if let Some(Modal::Apply(a)) = &mut s.modal {
            a.phase = Phase::Failed;
            a.result = Some(json!({ "error": error }));
        }
    };
    if st.conflicts.contains("plan") {
        return fail(s, t("apply.planChangedElsewhere"));
    }
    let (supported, _) = split(st.changes());
    let (expected, expected_order) = match expected_tree(&st.base, &supported) {
        Ok(x) => x,
        Err(e) => return fail(s, e),
    };
    // Each op carries its text for the server's error messages (the plan itself stores none).
    let mut changes = supported.clone();
    let all = st.changes();
    for c in &mut changes {
        let ci = all.iter().position(|x| x["id"] == c["id"]).unwrap_or(0);
        let all_ops = all[ci]["ops"].as_array().cloned().unwrap_or_default();
        for op in c["ops"].as_array_mut().into_iter().flatten() {
            let oi = all_ops.iter().position(|o| o == op).unwrap_or(0);
            let text = st.op_text(ci, oi);
            op["text"] = json!(text);
        }
    }
    let rev = st.revs.get("plan").copied().unwrap_or(0);
    if let Some(Modal::Apply(a)) = &mut s.modal {
        a.phase = Phase::Running;
    }
    send(s, move || {
        let now = crate::http::get("/api/plan").ok().and_then(|p| p["rev"].as_i64()).unwrap_or(-1);
        if now != rev {
            return ApplyMsg::Result(json!({ "ok": false, "error": t("apply.planChangedElsewhere") }));
        }
        let body = json!({ "changes": changes, "expected": expected, "expectedOrder": expected_order });
        ApplyMsg::Result(crate::http::post("/api/apply", &body).unwrap_or_else(|e| json!({ "ok": false, "error": e.message })))
    });
}

pub fn on_msg(s: &mut State, m: ApplyMsg) {
    match m {
        ApplyMsg::Status(v) => {
            s.last_backup = v.get("lastBackup").and_then(Value::as_str).map(str::to_string);
            if let Some(Modal::Apply(a)) = &mut s.modal {
                a.status = Some(v);
            }
        }
        ApplyMsg::Result(r) => {
            if r["ok"] == true {
                if let Some(Modal::Apply(a)) = &mut s.modal {
                    a.phase = Phase::Done;
                    a.result = Some(r.clone());
                }
                let new_ids: HashMap<String, Value> = r["newIds"].as_object().map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default();
                let not_written: Vec<i64> = r["files"]["notWritten"].as_array().into_iter().flatten().filter_map(|x| x["asset"].as_i64()).collect();
                if let Some(st) = &mut s.store {
                    st.after_apply(&new_ids, &not_written);
                }
                load_status(s);
            } else {
                if let Some(Modal::Apply(a)) = &mut s.modal {
                    a.phase = Phase::Failed;
                    a.result = Some(r);
                }
                refresh(s);
            }
        }
        ApplyMsg::Restored(r) => {
            if r["ok"] != true {
                let e = value_text(r.get("error"));
                crate::app::toast(s, tr("apply.restoreFailed", &[("error", &e)]), true);
                return;
            }
            if let Some(st) = &mut s.store {
                st.refresh_snapshot(crate::store::Reload::Quiet);
            }
            let n = r["filesRestored"].as_i64().unwrap_or(0);
            crate::app::toast(s, if n > 0 { trn(n, "apply.restoredWithFiles", &[]) } else { t("apply.restored") }, false);
            if let Some(f) = r["filesFailed"].as_array().filter(|f| !f.is_empty()) {
                crate::app::toast(s, trn(f.len() as i64, "apply.filesRestoreFailed", &[]), true);
            }
            load_status(s);
        }
    }
}

/// Asks, then puts back the Serato databases from before the last apply.
pub fn ask_restore(s: &mut State, backup: String) {
    let message = tr("apply.restoreWarning", &[("path", &crate::fmt::short_path(&backup))]);
    modal::confirm(s, t("apply.restoreConfirm"), message, t("common.restore"), true, modal::Action::RestoreBackup(backup));
}

pub fn restore(s: &mut State, backup: String) {
    send(s, move || ApplyMsg::Restored(crate::http::post("/api/apply/restore", &json!({ "backup": backup })).unwrap_or_else(|e| json!({ "ok": false, "error": e.message }))));
}

fn note(th: &Theme, tone: &str, lines: Vec<rune::El>) -> rune::El {
    let (bg, border) = match tone {
        "ok" => (th.ok_soft, th.ok),
        "warn" => (th.warn_soft, th.warn),
        "danger" => (th.danger_soft, th.danger),
        _ => (th.panel2, th.border),
    };
    rune::col().w_full().gap(4.0).px(12.0).py(9.0).radius(8.0).fill(bg).border(1.0, border.alpha(0.3)).children(lines)
}

fn line(th: &Theme, s: impl Into<String>) -> rune::El {
    rune::text(s.into()).font(theme::body()).color(th.text).wrap()
}

fn small(th: &Theme, s: impl Into<String>) -> rune::El {
    rune::text(s.into()).font(theme::small()).color(th.muted).wrap()
}

fn chips(th: &Theme, counts: &[(String, usize)], apply: bool) -> rune::El {
    rune::row().flex_wrap().gap(6.0).children(counts.iter().map(|(k, n)| {
        rune::el().px(8.0).py(2.0).radius(999.0).fill(th.panel2).border(1.0, th.border).child(rune::text(format!("{} {n}", kind_label(k, apply))).font(theme::small()).color(th.text))
    }))
}

pub fn view(s: &State, th: &Theme, a: &ApplyDialog) -> rune::El {
    let title = t("common.applyToSerato");
    let Some(st) = &s.store else { return rune::el() };
    let (supported, later) = split(st.changes());
    let n_ops: usize = supported.iter().map(|c| c["ops"].as_array().map_or(0, Vec::len)).sum();
    let ops = || supported.iter().flat_map(|c| c["ops"].as_array().into_iter().flatten());
    let n_trash = ops().filter(|o| o["type"] == "removeTrack" && o["deleteFile"] == true).count();
    let n_tags = ops().filter(|o| matches!(o["type"].as_str(), Some("setTag" | "setColor" | "setCue" | "setGrid"))).count();
    match a.phase {
        Phase::Running | Phase::Waiting => {
            return modal::frame(th, &title, true, vec![rune::col().w_full().items_center().gap(6.0).py(24.0).child(line(th, t("apply.progress"))).child(small(th, t("apply.keepSeratoClosed")))], vec![]);
        }
        Phase::Done => {
            let r = a.result.clone().unwrap_or(Value::Null);
            let mut body = vec![note(th, "ok", vec![rune::text(trn(r["applied"].as_i64().unwrap_or(0), "apply.written", &[])).font(theme::strong()).color(th.text)])];
            let checks: Vec<rune::El> = r["checks"].as_array().into_iter().flatten().map(|c| small(th, format!("✓ {}", value_text(Some(c))))).collect();
            body.push(rune::col().gap(2.0).children(checks));
            let files = &r["files"];
            if let Some(w) = files["written"].as_i64().filter(|w| *w > 0) {
                body.push(note(th, "ok", vec![line(th, trn(w, "apply.filesWritten", &[]))]));
            }
            if let Some(nw) = files["notWritten"].as_array().filter(|v| !v.is_empty()) {
                let mut lines = vec![line(th, trn(nw.len() as i64, "apply.filesNotWritten", &[]))];
                lines.extend(nw.iter().take(8).map(|x| small(th, format!("{} – {}", value_text(x.get("song")), value_text(x.get("reason"))))));
                if nw.len() > 8 {
                    lines.push(small(th, trn(nw.len() as i64 - 8, "tags.andMore", &[])));
                }
                // Hot Cue and beatgrid edits of these files stay in the plan (after_apply).
                let assets: Vec<i64> = nw.iter().filter_map(|x| x["asset"].as_i64()).collect();
                let kept = st.changes().iter().flat_map(|c| c["ops"].as_array().into_iter().flatten()).any(|o| {
                    matches!(o["type"].as_str(), Some("setCue" | "setGrid")) && o["asset"].as_i64().is_some_and(|a| assets.contains(&a))
                });
                if kept {
                    lines.push(line(th, t("apply.fileEditsKept")));
                }
                body.push(note(th, "warn", lines));
            }
            if let Some(nd) = files["noSeratoData"].as_array().filter(|v| !v.is_empty()) {
                let mut lines = vec![line(th, trn(nd.len() as i64, "apply.filesNoSeratoData", &[]))];
                lines.extend(nd.iter().take(8).map(|x| small(th, value_text(x.get("song")))));
                body.push(note(th, "warn", lines));
            }
            if let Some(tr_) = r["trashed"].as_array().filter(|v| !v.is_empty()) {
                let failed: Vec<&Value> = tr_.iter().filter(|x| x["ok"] != true).collect();
                let ok = tr_.len() - failed.len();
                let mut lines = Vec::new();
                if ok > 0 {
                    lines.push(line(th, trn(ok as i64, "apply.trashedFiles", &[])));
                }
                if !failed.is_empty() {
                    lines.push(line(th, trn(failed.len() as i64, "apply.trashFailed", &[])));
                    lines.extend(failed.iter().take(5).map(|x| small(th, format!("{}{}{}", crate::fmt::short_path(&value_text(x.get("path"))), t("sep.colon"), value_text(x.get("error"))))));
                }
                body.push(note(th, if failed.is_empty() { "ok" } else { "danger" }, lines));
            }
            if let Some(imp) = r["imported"].as_object().filter(|o| !o.is_empty()) {
                body.push(note(th, "warn", vec![line(th, trn(imp.len() as i64, "apply.importedNote", &[]))]));
            }
            body.push(small(th, format!("{}{}", t("apply.backupLocation"), crate::fmt::short_path(&value_text(r.get("backup"))))));
            body.push(line(th, t("apply.checkInSerato")));
            return modal::frame(th, &title, true, body, vec![ui::button(th, "apply-done", t("common.done"), Kind::Primary, Size::Normal, true, modal::close)]);
        }
        _ => {}
    }
    let mut body = Vec::new();
    if a.phase == Phase::Failed {
        let e = a.result.as_ref().map(|r| value_text(r.get("error"))).unwrap_or_default();
        body.push(note(th, "danger", vec![rune::text(t("apply.nothingApplied")).font(theme::strong()).color(th.text), line(th, e)]));
    }
    if n_ops > 0 {
        body.push(line(th, trn(n_ops as i64, "apply.changesHeading", &[])));
        body.push(chips(th, &count_kinds(&supported), true));
    } else {
        body.push(line(th, t("apply.nothingToApply")));
    }
    if !later.is_empty() {
        let list = count_kinds(&[json!({ "ops": later })]).iter().map(|(k, n)| format!("{} {n}", kind_label(k, true))).collect::<Vec<_>>().join(&t("sep.comma"));
        body.push(small(th, tr("apply.unsupported", &[("list", &list)])));
    }
    if n_trash > 0 {
        body.push(small(th, trn(n_trash as i64, "apply.trashNote", &[])));
    }
    if n_tags > 0 {
        body.push(small(th, t("apply.tagsNote")));
    }
    let status = a.status.as_ref();
    let serato_running = status.is_none_or(|s| s["seratoRunning"] == true);
    let in_use: Vec<String> = status.and_then(|s| s["inUse"].as_array()).into_iter().flatten().map(|p| crate::fmt::short_path(&value_text(Some(p)))).collect();
    let blocked = status.is_none() || serato_running || !in_use.is_empty();
    let status_text = match status {
        None => t("apply.checkingSerato"),
        Some(sv) if sv["seratoRunning"] == true => {
            let list = sv["seratoProcesses"].as_array().into_iter().flatten().map(|p| value_text(Some(p))).collect::<Vec<_>>().join(&t("sep.comma"));
            tr("apply.seratoOpen", &[("list", &list)])
        }
        Some(_) if !in_use.is_empty() => tr("apply.databaseInUse", &[("list", &in_use.join(&t("sep.comma")))]),
        Some(_) => t("apply.seratoClosed"),
    };
    body.push(note(
        th,
        if status.is_none() { "" } else if blocked { "danger" } else { "ok" },
        vec![rune::row().gap(10.0).items_center().child(line(th, status_text).grow(1.0).shrink()).child(ui::button(th, "apply-recheck", t("apply.checkAgain"), Kind::Normal, Size::Small, true, refresh))],
    ));
    let backups = status.and_then(|s| s["backupsDir"].as_str()).map_or("~/Cratify Backups".to_string(), crate::fmt::short_path);
    body.push(
        rune::col()
            .gap(2.0)
            .child(small(th, format!("1. {}", t("apply.stepTest"))))
            .child(small(th, format!("2. {}{backups}", t("apply.stepBackup"))))
            .child(small(th, format!("3. {}", t("apply.stepVerify"))))
            .child(small(th, format!("4. {}", t("apply.allOrNothing")))),
    );
    let _ = BTreeMap::<i32, i32>::new();
    modal::frame(
        th,
        &title,
        true,
        body,
        vec![
            ui::button(th, "apply-cancel", t("common.cancel"), Kind::Normal, Size::Normal, true, modal::close),
            ui::button(th, "apply-run", trn(n_ops as i64, "apply.applyButton", &[]), Kind::Primary, Size::Normal, !blocked && n_ops > 0, start),
        ],
    )
}
