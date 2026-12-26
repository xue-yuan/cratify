//! The backend's routes on a temporary data folder, and quitting never cutting off an apply. From
//! tests/test_server.py and tests/test_shutdown.py.
//!
//! Not carried over, as there is nothing of the kind in the app: the web page and its static files
//! (the app draws its own views; the locale table it embeds is checked below), and SIGTERM to the
//! Python server process (the backend runs inside the app, which waits for an apply when it quits).

use super::testlib::*;
use super::{Backend, Reply};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// (status, JSON answer or {"error"}) of one request.
fn call(b: &Backend, method: &str, target: &str, body: Option<Value>) -> (u16, Value) {
    match b.handle(method, target, body.as_ref()) {
        Ok(Reply::Json(v)) => (200, v),
        Ok(Reply::Bytes(_)) => (200, Value::Null),
        Err(e) => (e.status, json!({"error": e.message})),
    }
}

/// A backend on an empty data folder, with Serato's folders pointed at empty temporary ones.
fn backend(tmp: &Tmp) -> Backend {
    crate::i18n::set_zh(false);
    Backend::for_library(tmp.join("data"), tmp.join("serato"), tmp.join("backups"), false)
}

#[test]
fn the_locale_table_the_app_embeds() {
    crate::i18n::set_zh(false);
    assert_eq!(crate::i18n::t("tab.plan"), "Plan");
}

#[test]
fn settings() {
    let tmp = tmp_dir("routes");
    let (status, settings) = call(&backend(&tmp), "GET", "/api/settings", None);
    assert_eq!(status, 200);
    assert!(["en", "zh"].contains(&settings["lang"].as_str().unwrap()), "{settings}");
}

#[test]
fn documents_have_revisions_and_refuse_stale_writes() {
    let tmp = tmp_dir("routes");
    let b = backend(&tmp);
    for name in ["plan", "screen", "notes", "rules", "marks"] {
        let (status, doc) = call(&b, "GET", &format!("/api/{name}"), None);
        assert_eq!((status, &doc["rev"]), (200, &json!(0)), "{name}");
    }
    let marks = |rev: i64, genuine: Value, pinned: Value| Some(json!({"rev": rev, "genuine": genuine, "dismissedDuplicates": [], "pinnedCrates": pinned}));
    assert_eq!(call(&b, "PUT", "/api/marks", marks(0, json!(["/a.mp3"]), json!([3]))), (200, json!({"rev": 1})));
    assert_eq!(call(&b, "PUT", "/api/marks", marks(0, json!([]), json!([]))).0, 409);
    assert_eq!(call(&b, "PUT", "/api/plan", Some(json!({"rev": 0, "changes": "not a list"}))).0, 400);
}

#[test]
fn unknown_route() {
    let tmp = tmp_dir("routes");
    assert_eq!(call(&backend(&tmp), "GET", "/api/nothing", None).0, 404);
}

#[test]
fn ffmpeg_setting() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tmp_dir("routes");
    let b = backend(&tmp);
    let fake = tmp.join("ffmpeg");
    std::fs::write(&fake, "#!/bin/sh\necho 'ffmpeg version 9.9-test Copyright (c) 2000-2026'\n").unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let fake = fake.to_string_lossy().into_owned();
    let (status, body) = call(&b, "PUT", "/api/ffmpeg", Some(json!({"path": fake})));
    assert_eq!((status, &body["path"], &body["source"], &body["version"]), (200, &json!(fake), &json!("chosen"), &json!("9.9-test")));
    assert_eq!(call(&b, "GET", "/api/ffmpeg", None).1["path"], json!(fake));
    let nothing = tmp.join("nothing").to_string_lossy().into_owned();
    let (status, body) = call(&b, "PUT", "/api/ffmpeg", Some(json!({"path": nothing})));
    assert_eq!(status, 400);
    assert!(body["error"].as_str().unwrap().contains("nothing"), "{body}");
    assert_eq!(call(&b, "GET", "/api/ffmpeg", None).1["path"], json!(fake)); // a refused path changes nothing
    let (status, body) = call(&b, "PUT", "/api/ffmpeg", Some(json!({"path": null})));
    assert_eq!((status, &body["chosen"]), (200, &Value::Null));
}

#[test]
fn library() {
    // Serato's library as the app reads it: a byte copy of master.sqlite, opened as a copy.
    if !super::serato_library().join("master.sqlite").exists() {
        eprintln!("skipped: Serato DJ 4 is not installed on this Mac");
        return;
    }
    let tmp = tmp_dir("routes");
    let (status, lib) = call(&Backend::new(tmp.join("data")), "GET", "/api/library", None);
    assert_eq!(status, 200, "{lib}");
    assert!(lib.get("tracks").is_some() && lib.get("crates").is_some());
}

// ---------- quitting (test_shutdown.py) ----------

#[test]
fn an_apply_in_progress_finishes_first() {
    let tmp = tmp_dir("quit");
    let b = backend(&tmp);
    let writing = b.apply_lock.lock().unwrap(); // an apply is writing
    std::thread::scope(|s| {
        let quit = s.spawn(|| b.wait_idle(Duration::from_secs(5)));
        std::thread::sleep(Duration::from_millis(300));
        assert!(!quit.is_finished()); // still waiting
        drop(writing); // the apply is done
        assert!(quit.join().unwrap());
    });
}

#[test]
fn it_quits_anyway_after_the_timeout() {
    let tmp = tmp_dir("quit");
    let b = backend(&tmp);
    let _writing = b.apply_lock.lock().unwrap();
    let started = Instant::now();
    std::thread::scope(|s| {
        assert!(!s.spawn(|| b.wait_idle(Duration::from_millis(200))).join().unwrap());
    });
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn a_restore_cannot_run_during_an_apply() {
    let tmp = tmp_dir("quit");
    let b = backend(&tmp);
    let backup = tmp.join("backups").join("x");
    std::fs::create_dir_all(&backup).unwrap();
    let _writing = b.apply_lock.lock().unwrap();
    let answer = b.restore_route(&json!({"backup": backup.to_string_lossy()}));
    assert_eq!(answer, json!({"ok": false, "error": crate::i18n::t("server.alreadyApplying")}));
}
