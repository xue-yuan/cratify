//! Watches Serato while the app is open (watch.js): after Serato changes its library, reload the
//! snapshot once its database has been quiet for a moment; when Serato DJ closes, offer to apply
//! the staged changes. The server answers /api/watch cheaply (ps + stat); nothing here touches
//! Serato's files.

use crate::app::{Msg, State, Toast};
use crate::i18n::{t, trn};
use crate::model::APPLY_SUPPORTED;
use crate::store::ToastAction;
use serde_json::Value;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_secs(4);
const QUIET_CLOSED: Duration = Duration::from_secs(2);
const QUIET_OPEN: Duration = Duration::from_secs(15);

#[derive(Default)]
pub struct Watch {
    /// None until the first answer.
    pub serato_running: Option<bool>,
    last_signature: Option<String>,
    unchanged_since: Option<Instant>,
    started: bool,
}

/// Staged plan actions that Apply to Serato can write.
pub fn pending_apply_ops(s: &State) -> usize {
    s.store.as_ref().map_or(0, |st| {
        st.changes()
            .iter()
            .map(|ch| ch["ops"].as_array().map_or(0, |ops| ops.iter().filter(|o| APPLY_SUPPORTED.contains(&o["type"].as_str().unwrap_or(""))).count()))
            .sum()
    })
}

pub fn start(s: &mut State) {
    if s.watch.started {
        return;
    }
    s.watch.started = true;
    let (tx, w) = (s.tx.clone(), s.waker.clone());
    std::thread::spawn(move || {
        loop {
            if let Ok(v) = crate::http::get("/api/watch") {
                if tx.send(Msg::Watch(v)).is_err() {
                    return;
                }
                if let Some(w) = &w {
                    w();
                }
            }
            std::thread::sleep(POLL);
        }
    });
}

pub fn on_answer(s: &mut State, v: Value) {
    let running = v.get("seratoRunning").and_then(Value::as_bool).unwrap_or(false);
    let was = s.watch.serato_running;
    if was != Some(running) {
        s.watch.serato_running = Some(running);
        let n = pending_apply_ops(s);
        if was == Some(true) && !running && n > 0 {
            let until = s.clock + 20.0;
            s.toasts.push(Toast { text: trn(n as i64, "watch.seratoClosed", &[]), danger: false, until, action: Some((t("watch.applyButton"), ToastAction::OpenApply)) });
        }
    }
    let signature = v.get("signature").map(Value::to_string);
    if signature != s.watch.last_signature {
        s.watch.last_signature = signature;
        s.watch.unchanged_since = Some(Instant::now());
    }
    if v.get("libraryChanged").and_then(Value::as_bool) != Some(true) {
        return;
    }
    let quiet = if running { QUIET_OPEN } else { QUIET_CLOSED };
    if s.watch.unchanged_since.is_some_and(|u| u.elapsed() < quiet) {
        return; // still being written
    }
    if s.modal_open() {
        return; // never under an open dialog (applying)
    }
    if let Some(st) = &mut s.store {
        st.refresh_snapshot(crate::store::Reload::Watched);
    }
}
