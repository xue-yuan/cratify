//! Side-by-side checks against the Python server (serato_crates/): the same requests go to Python
//! (running on one copy of a data folder) and to the Rust backend (on another copy), and the answers
//! and the files each one writes must match. They need `uv` and a data folder to copy, so they only
//! run on request:
//!
//!   CRATIFY_DIFF_DATA=<a data folder to copy> cargo test --release -- --ignored backend::difftest
//!
//! Nothing here writes Serato's library: routes that would (apply, restore) are not sent.

use super::{Backend, Reply};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// The repository (app.py is here).
fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().expect("src-rune is inside the repository").to_path_buf()
}

/// A fresh copy of the data folder named by CRATIFY_DIFF_DATA (None: the check is skipped).
pub fn copy_data(label: &str) -> Option<PathBuf> {
    let src = PathBuf::from(std::env::var_os("CRATIFY_DIFF_DATA")?);
    let dst = std::env::temp_dir().join(format!("cratify-diff-{}-{label}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dst);
    let ok = Command::new("/bin/cp").arg("-Rc").arg(&src).arg(&dst).status().is_ok_and(|s| s.success());
    assert!(ok, "could not copy {}", src.display());
    Some(dst)
}

/// The Python server on its own port and data folder; stopped when dropped.
pub struct Python {
    child: Child,
    pub port: u16,
}

impl Python {
    pub fn start(data: &Path) -> Python {
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").expect("a free port");
            l.local_addr().expect("its address").port()
        };
        use std::os::unix::process::CommandExt;
        let child = Command::new("uv")
            .args(["run", "--no-project", "app.py", "--port", &port.to_string(), "--no-browser", "--data-dir"])
            .arg(data)
            .current_dir(repo())
            .process_group(0) // uv and the Python it starts: stopped together
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("uv runs app.py");
        let started = Instant::now();
        while TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), Duration::from_millis(100)).is_err() {
            assert!(started.elapsed() < Duration::from_secs(20), "the Python server did not start");
            std::thread::sleep(Duration::from_millis(100));
        }
        Python { child, port }
    }

    /// (status, JSON body) of one request.
    pub fn call(&self, method: &str, target: &str, body: Option<&Value>) -> (u16, Value) {
        let mut s = TcpStream::connect(SocketAddr::from(([127, 0, 0, 1], self.port))).expect("connect");
        s.set_read_timeout(Some(Duration::from_secs(600))).ok();
        let payload = body.map(Value::to_string).unwrap_or_default();
        let mut head = format!("{method} {target} HTTP/1.0\r\nHost: 127.0.0.1:{}\r\n", self.port);
        if body.is_some() || method != "GET" {
            head.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", payload.len()));
        }
        head.push_str("\r\n");
        s.write_all(head.as_bytes()).expect("send");
        s.write_all(payload.as_bytes()).expect("send");
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).expect("read");
        let split = buf.windows(4).position(|w| w == b"\r\n\r\n").expect("an HTTP answer");
        let status = String::from_utf8_lossy(&buf[..split]).split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
        (status, serde_json::from_slice(&buf[split + 4..]).unwrap_or(Value::Null))
    }
}

impl Drop for Python {
    fn drop(&mut self) {
        // The whole group: killing uv alone would leave its Python child running.
        let _ = Command::new("/bin/kill").args(["-9", &format!("-{}", self.child.id())]).status();
        let _ = self.child.wait();
    }
}

/// (status, body) of a Rust request, shaped like Python's answer: errors as {"error": message}.
pub fn rust_call(b: &Backend, method: &str, target: &str, body: Option<&Value>) -> (u16, Value) {
    match b.handle(method, target, body) {
        Ok(Reply::Json(v)) => (200, v),
        Ok(Reply::Bytes(bytes)) => (200, json!({ "bytes": bytes.len() })),
        Err(e) => (e.status, json!({ "error": e.message })),
    }
}

/// Sends one request to both and checks the answers match (Python's 409 body also carries the rev,
/// which the app never reads: only status and message are compared for errors).
pub fn same(py: &Python, rs: &Backend, method: &str, target: &str, body: Option<&Value>) -> Value {
    let (ps, pv) = py.call(method, target, body);
    let (rs_status, rv) = rust_call(rs, method, target, body);
    let pv_cmp = if ps >= 400 { json!({ "error": pv.get("error") }) } else { pv.clone() };
    assert_eq!((ps, &pv_cmp), (rs_status, &rv), "{method} {target} differs (Python, Rust)");
    pv
}

/// The data folder's JSON files, parsed (the layout may differ in float spelling only).
pub fn same_files(a: &Path, b: &Path, names: &[&str]) {
    for name in names {
        let read = |d: &Path| std::fs::read(d.join(name)).ok().map(|bytes| serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null));
        assert_eq!(read(a), read(b), "{name} differs (Python, Rust)");
    }
}

#[test]
#[ignore]
fn settings_and_documents() {
    let (Some(pa), Some(ra)) = (copy_data("py"), copy_data("rs")) else { return };
    let py = Python::start(&pa);
    let rs = Backend::new(ra.clone());
    // The same language on both sides (server messages are translated).
    same(&py, &rs, "POST", "/api/settings", Some(&json!({"lang": "zh"})));
    same(&py, &rs, "GET", "/api/settings", None);
    same(&py, &rs, "POST", "/api/settings", Some(&json!({"lang": "fr"})));
    for name in ["plan", "screen", "notes", "rules", "marks"] {
        let doc = same(&py, &rs, "GET", &format!("/api/{name}"), None);
        let rev = doc.get("rev").cloned().unwrap_or(json!(0));
        let mut body = doc.clone();
        body["rev"] = rev.clone();
        same(&py, &rs, "PUT", &format!("/api/{name}"), Some(&body)); // the same content, next revision
        same(&py, &rs, "PUT", &format!("/api/{name}"), Some(&body)); // stale revision: 409
        same(&py, &rs, "PUT", &format!("/api/{name}"), Some(&json!({"rev": rev.as_i64().unwrap_or(0) + 1}))); // invalid: 400
        same(&py, &rs, "GET", &format!("/api/{name}"), None);
    }
    let notes = same(&py, &rs, "GET", "/api/notes", None);
    let rev = notes["rev"].clone();
    same(&py, &rs, "PUT", "/api/notes", Some(&json!({"rev": rev, "notes": [{"id": "n1", "text": "音樂 \"quoted\"\n", "songs": [1, 2]}], "extra": true})));
    same(&py, &rs, "POST", "/api/settings", Some(&json!({"lang": "en"})));
    same(&py, &rs, "PUT", "/api/marks", Some(&json!({"rev": 0})));
    same_files(&pa, &ra, &["settings.json", "plan.json", "screen.json", "notes.json", "notes.prev.json", "rules.json", "marks.json"]);
    let _ = std::fs::remove_dir_all(&pa);
    let _ = std::fs::remove_dir_all(&ra);
}

/// The check itself: a route the two answer differently must fail it.
#[test]
#[ignore]
#[should_panic(expected = "differs")]
fn harness_catches_differences() {
    let (Some(pa), Some(ra)) = (copy_data("py-x"), copy_data("rs-x")) else { panic!("differs (no CRATIFY_DIFF_DATA: nothing was compared)") };
    let py = Python::start(&pa);
    let rs = Backend::new(ra);
    same(&py, &rs, "GET", "/api/settings", None);
    same(&py, &rs, "GET", "/api/audio/999999", None); // the old web page's audio stream: not ported (the app reads files itself)
}

/// Drops what differs between two runs by nature (times, how long it took, how many copy attempts).
fn without_times(mut v: Value) -> Value {
    if let Some(m) = v.as_object_mut() {
        for k in ["scannedAt", "seconds"] {
            m.remove(k);
        }
        if let Some(Value::Object(s)) = m.get_mut("snapshot") {
            for k in ["takenAt", "attempts"] {
                s.remove(k);
            }
        }
    }
    v
}

/// One request to both, compared without the times; tracks compared by id (SQLite may list them
/// in another order without ORDER BY, so the order is reported separately).
fn same_but_times(py: &Python, rs: &Backend, method: &str, target: &str, body: Option<&Value>) -> Value {
    let (ps, pv) = py.call(method, target, body);
    let (rst, rv) = rust_call(rs, method, target, body);
    let (mut a, mut b) = (without_times(pv.clone()), without_times(rv));
    for v in [&mut a, &mut b] {
        if let Some(Value::Array(tracks)) = v.get_mut("tracks") {
            let ids: Vec<i64> = tracks.iter().filter_map(|t| t["id"].as_i64()).collect();
            eprintln!("{target}: {} tracks, first ids {:?}", ids.len(), &ids[..ids.len().min(5)]);
            tracks.sort_by_key(|t| t["id"].as_i64());
        }
    }
    assert_eq!(ps, rst, "{method} {target}: status differs (Python, Rust)");
    if a != b {
        let (sa, sb) = (a.to_string(), b.to_string());
        let at = sa.bytes().zip(sb.bytes()).position(|(x, y)| x != y).unwrap_or(sa.len().min(sb.len()));
        let from = at.saturating_sub(200);
        panic!("{method} {target} differs at byte {at}:\nPython …{}\nRust   …{}", &sa[from..(at + 200).min(sa.len())], &sb[from..(at + 200).min(sb.len())]);
    }
    pv
}

#[test]
#[ignore]
fn library_and_folders() {
    let (Some(pa), Some(ra)) = (copy_data("py-lib"), copy_data("rs-lib")) else { return };
    let py = Python::start(&pa);
    let rs = Backend::new(ra.clone());
    same(&py, &rs, "POST", "/api/settings", Some(&json!({"lang": "zh"})));
    same_but_times(&py, &rs, "POST", "/api/snapshot", Some(&json!({})));
    same_but_times(&py, &rs, "GET", "/api/library", None);
    same(&py, &rs, "GET", "/api/watch", None);
    let mf = same(&py, &rs, "GET", "/api/music-folders", None);
    same_but_times(&py, &rs, "GET", "/api/folders", None);
    same_but_times(&py, &rs, "GET", "/api/folders?refresh=1", None);
    same_but_times(&py, &rs, "GET", "/api/relocate-candidates", None);
    // Saving folders: errors, then the suggestion itself.
    same(&py, &rs, "PUT", "/api/music-folders", Some(&json!({"folders": []})));
    same(&py, &rs, "PUT", "/api/music-folders", Some(&json!({"folders": ["relative/path"]})));
    same(&py, &rs, "PUT", "/api/music-folders", Some(&json!({"folders": ["/no/such/folder"]})));
    same(&py, &rs, "PUT", "/api/music-folders", Some(&json!({"folders": [3]})));
    same(&py, &rs, "PUT", "/api/music-folders", Some(&json!({"folders": mf["suggested"]})));
    same_but_times(&py, &rs, "GET", "/api/folders", None);
    same_files(&pa, &ra, &["settings.json"]);
    let _ = std::fs::remove_dir_all(&pa);
    let _ = std::fs::remove_dir_all(&ra);
}

impl Python {
    /// The raw body of a GET (a picture).
    pub fn get_bytes(&self, target: &str) -> (u16, Vec<u8>) {
        let mut s = TcpStream::connect(SocketAddr::from(([127, 0, 0, 1], self.port))).expect("connect");
        s.set_read_timeout(Some(Duration::from_secs(120))).ok();
        write!(s, "GET {target} HTTP/1.0\r\nHost: 127.0.0.1:{}\r\n\r\n", self.port).expect("send");
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).expect("read");
        let split = buf.windows(4).position(|w| w == b"\r\n\r\n").expect("an HTTP answer");
        let status = String::from_utf8_lossy(&buf[..split]).split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
        (status, buf[split + 4..].to_vec())
    }
}

/// Waits until a background run (audio info) has finished on both sides.
fn wait_idle(py: &Python, rs: &Backend, target: &str) {
    let started = Instant::now();
    loop {
        let p = py.call("GET", target, None).1["running"].as_bool().unwrap_or(false);
        let r = rust_call(rs, "GET", target, None).1["running"].as_bool().unwrap_or(false);
        if !p && !r {
            return;
        }
        assert!(started.elapsed() < Duration::from_secs(900), "{target} still running");
        std::thread::sleep(Duration::from_millis(300));
    }
}

fn percent(s: &str) -> String {
    crate::http::query_escape(s)
}

#[test]
#[ignore]
fn quality_tools() {
    let (Some(pa), Some(ra)) = (copy_data("py-q"), copy_data("rs-q")) else { return };
    let py = Python::start(&pa);
    let rs = Backend::new(ra.clone());
    same(&py, &rs, "POST", "/api/settings", Some(&json!({"lang": "zh"})));
    same(&py, &rs, "GET", "/api/ffmpeg", None);
    for bad in [json!({"path": "relative/ffmpeg"}), json!({"path": "/no/such/ffmpeg"}), json!({"path": "/bin/ls"}), json!({"path": 3})] {
        same(&py, &rs, "PUT", "/api/ffmpeg", Some(&bad));
    }
    same(&py, &rs, "PUT", "/api/ffmpeg", Some(&json!({"path": null})));
    same_but_times(&py, &rs, "GET", "/api/library", None);
    same(&py, &rs, "GET", "/api/audio-info", None);
    let (_, p_start) = py.call("POST", "/api/audio-info", Some(&json!({})));
    let (_, r_start) = rust_call(&rs, "POST", "/api/audio-info", Some(&json!({})));
    eprintln!("audio-info start: Python {p_start}, Rust {r_start}");
    assert_eq!(p_start["total"], r_start["total"], "files to probe differ");
    wait_idle(&py, &rs, "/api/audio-info");
    same(&py, &rs, "GET", "/api/audio-info?items=1", None);
    same(&py, &rs, "GET", "/api/spectrum?items=1", None);
    // A spectrum picture of a library song: the same PNG bytes.
    let lib = rust_call(&rs, "GET", "/api/library", None).1;
    let song = lib["tracks"].as_array().unwrap().iter().find(|t| t["exists"] == json!(true) && t["format"] == json!("mp3")).unwrap()["path"].as_str().unwrap().to_string();
    let target = format!("/api/spectrogram?path={}", percent(&song));
    let (ps, png) = py.get_bytes(&target);
    match rs.handle("GET", &target, None) {
        Ok(Reply::Bytes(b)) => assert!(ps == 200 && b == png, "spectrogram differs ({} vs {} bytes)", png.len(), b.len()),
        Ok(Reply::Json(v)) => panic!("spectrogram: JSON {v}"),
        Err(e) => assert_eq!((ps, e.status), (e.status, ps), "spectrogram failed: {}", e.message),
    }
    same(&py, &rs, "GET", &format!("/api/spectrogram?path={}", percent("/etc/hosts")), None);
    let read = |d: &Path, name: &str| std::fs::read(d.join(name)).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    assert_eq!(read(&pa, "audio_info.json"), read(&ra, "audio_info.json"), "audio_info.json differs");
    let files = |d: &Path| read(d, "spectrum.json").map(|v| (v["files"].clone(), v["prints"].clone()));
    assert_eq!(files(&pa), files(&ra), "spectrum.json differs");
    same_files(&pa, &ra, &["settings.json"]);
    let _ = std::fs::remove_dir_all(&pa);
    let _ = std::fs::remove_dir_all(&ra);
}

/// The transcode measurement itself on a few real files of each format: band levels and fingerprints.
#[test]
#[ignore]
fn spectrum_measurements() {
    let Some(data) = copy_data("rs-m") else { return };
    let rs = Backend::new(data.clone());
    let Some(ff) = rs.ffmpeg.current() else { return };
    let lib = rust_call(&rs, "GET", "/api/library", None).1;
    let mut picks: Vec<String> = Vec::new();
    for fmt in ["mp3", "m4a", "wav", "aiff", "flac"] {
        if let Some(t) = lib["tracks"].as_array().unwrap().iter().find(|t| t["exists"] == json!(true) && t["format"] == json!(fmt)) {
            picks.push(t["path"].as_str().unwrap().to_string());
        }
    }
    let script = "import json, sys\nsys.path.insert(0, '.')\nfrom serato_crates.spectrum import band_levels, fingerprint\nff = sys.argv[1]\nprint(json.dumps([[band_levels(ff, p), fingerprint(ff, p)] for p in sys.argv[2:]]))";
    let out = Command::new("uv").args(["run", "--no-project", "python", "-c", script, &ff]).args(&picks).current_dir(repo()).output().expect("uv runs python");
    let python: Value = serde_json::from_slice(&out.stdout).expect("Python's JSON");
    for (i, p) in picks.iter().enumerate() {
        let rust = json!([super::spectrum::band_levels(&ff, p), super::spectrum::fingerprint(&ff, p, false)]);
        assert_eq!(python[i], rust, "{p}");
        eprintln!("same: {p}");
    }
    let _ = std::fs::remove_dir_all(&data);
}

/// The format reading of every file from scratch (no cache on either side).
#[test]
#[ignore]
fn audio_info_full() {
    let (Some(pa), Some(ra)) = (copy_data("py-ai"), copy_data("rs-ai")) else { return };
    for d in [&pa, &ra] {
        let _ = std::fs::remove_file(d.join("audio_info.json"));
    }
    let py = Python::start(&pa);
    let rs = Backend::new(ra.clone());
    same_but_times(&py, &rs, "GET", "/api/library", None);
    let (_, p) = py.call("POST", "/api/audio-info", Some(&json!({})));
    let (_, r) = rust_call(&rs, "POST", "/api/audio-info", Some(&json!({})));
    eprintln!("probing {} files (Python) / {} (Rust)", p["total"], r["total"]);
    assert_eq!(p["total"], r["total"]);
    let started = Instant::now();
    wait_idle(&py, &rs, "/api/audio-info");
    eprintln!("both done in {:.0} s", started.elapsed().as_secs_f64());
    let pi = py.call("GET", "/api/audio-info?items=1", None).1;
    let ri = rust_call(&rs, "GET", "/api/audio-info?items=1", None).1;
    let (pm, rm) = (pi["items"].as_object().unwrap(), ri["items"].as_object().unwrap());
    let differ: Vec<&String> = pm.keys().filter(|k| pm.get(*k) != rm.get(*k)).collect();
    for k in differ.iter().take(5) {
        eprintln!("{k}: Python {} Rust {}", pm[*k], rm.get(*k).unwrap_or(&Value::Null));
    }
    assert!(differ.is_empty() && pm.len() == rm.len(), "{} of {} files differ ({} vs {} items)", differ.len(), pm.len(), pm.len(), rm.len());
    eprintln!("{} files, all the same", pm.len());
    let _ = std::fs::remove_dir_all(&pa);
    let _ = std::fs::remove_dir_all(&ra);
}

/// Trash and restore, Python first then Rust on the same files (each puts them back), the
/// refusals, the log lines (without their times), the apply status and Finder refusals.
#[test]
#[ignore]
fn trash_and_status() {
    let (Some(pa), Some(ra)) = (copy_data("py-t"), copy_data("rs-t")) else { return };
    let music = std::env::temp_dir().join(format!("cratify-difftest-music-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&music);
    std::fs::create_dir_all(music.join("sub")).unwrap();
    let tag = std::process::id();
    let x = music.join(format!("cratify-difftest-{tag}-x.wav"));
    let y = music.join("sub").join(format!("cratify-difftest-{tag}-y.mp3"));
    std::fs::write(&x, vec![1u8; 1000]).unwrap();
    std::fs::write(&y, vec![2u8; 2000]).unwrap();
    std::fs::write(music.join("notes.txt"), b"x").unwrap();
    let (xs, ys) = (x.to_string_lossy().into_owned(), y.to_string_lossy().into_owned());
    let py = Python::start(&pa);
    let rs = Backend::new(ra.clone());
    for side in [true, false] {
        let call = |m: &str, t: &str, b: Option<&Value>| if side { py.call(m, t, b) } else { rust_call(&rs, m, t, b) };
        call("POST", "/api/settings", Some(&json!({"lang": "zh"})));
        call("PUT", "/api/music-folders", Some(&json!({"folders": [music.to_string_lossy()]})));
        call("GET", "/api/folders", None);
    }
    same(&py, &rs, "GET", "/api/apply/status", None);
    same(&py, &rs, "POST", "/api/reveal", Some(&json!({"path": "/etc/hosts"})));
    same(&py, &rs, "POST", "/api/trash", Some(&json!({"paths": "not a list"})));
    let bodies = [
        json!({"paths": [xs, xs, ys, format!("{}/notes.txt", music.display()), "/etc/hosts", format!("{}/gone.wav", music.display())]}),
    ];
    let mut answers = Vec::new();
    for side in [true, false] {
        let call = |m: &str, t: &str, b: Option<&Value>| if side { py.call(m, t, b) } else { rust_call(&rs, m, t, b) };
        let trashed = call("POST", "/api/trash", Some(&bodies[0]));
        let x_gone = !x.exists();
        let untrashed = call("POST", "/api/untrash", Some(&json!({"paths": [xs, ys, "/never/trashed.wav"]})));
        let again = call("POST", "/api/untrash", Some(&json!({"paths": [xs]}))); // no record any more
        answers.push((trashed, x_gone, untrashed, again, x.exists() && y.exists()));
    }
    eprintln!("Python: {:?}", answers[0]);
    assert_eq!(answers[0], answers[1], "trash differs (Python, Rust)");
    let lines = |d: &Path| -> Vec<Value> {
        std::fs::read_to_string(d.join("trash_log.jsonl")).unwrap_or_default().lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).map(|mut v| {
            v.as_object_mut().map(|m| m.remove("at"));
            v
        }).collect()
    };
    assert_eq!(lines(&pa), lines(&ra), "trash_log.jsonl differs");
    let _ = std::fs::remove_dir_all(&music);
    let _ = std::fs::remove_dir_all(&pa);
    let _ = std::fs::remove_dir_all(&ra);
}

/// Edits built from what the file has now (the same on both sides when reading agrees).
fn edit_items(path: &str, cues: &Value) -> Vec<(&'static str, Value)> {
    let slot = |n: i64| cues["cues"].as_array().into_iter().flatten().find(|c| c["slot"] == json!(n)).map(|c| json!({"ms": c["ms"], "color": c["color"], "name": c["name"]})).unwrap_or(Value::Null);
    let cue_edit = json!({
        "cues": [{"slot": 2, "cue": {"ms": 12345, "color": 0xCC0000, "name": "Drop"}}, {"slot": 0, "cue": null}],
        "cuesWas": [{"slot": 2, "cue": slot(2)}, {"slot": 0, "cue": slot(0)}],
        "trackColor": 0x99FF99,
    });
    let mut out = vec![
        ("genre", json!({"genre": "Test Genre ✓"})),
        ("comment", json!({"comments": "測試 comment, longer than before ".repeat(3)})),
        ("color", json!({"color": 0xFF99FF})),
        ("nocolor", json!({"color": null})),
        ("cue", cue_edit.clone()),
    ];
    if let Some(grid) = cues["grid"].as_array() {
        let moved: Vec<Value> = grid.iter().map(|m| { let mut m = m.clone(); m["pos"] = json!(m["pos"].as_f64().unwrap_or(0.0) + 0.01); m }).collect();
        out.push(("grid", json!({"grid": moved, "gridWas": grid})));
    }
    let mut all = cue_edit;
    all["genre"] = json!("House");
    all["comments"] = json!("");
    all["color"] = json!(0x99DDFF);
    out.push(("all", all));
    for (_, v) in &mut out {
        v["path"] = json!(path);
    }
    out
}

fn plan_digest(r: Result<super::filetags::Plan, super::filetags::TagError>) -> Value {
    use super::filetags::Piece;
    let h = |b: &[u8]| super::folders::blake2b_128_hex(b);
    match r {
        Err(e) => json!({"error": [e.kind, e.detail]}),
        Ok(p) => json!({
            "patches": p.patches.iter().map(|(o, old, new)| json!([o, h(old), h(new)])).collect::<Vec<_>>(),
            "pieces": p.pieces.as_ref().map(|ps| ps.iter().map(|x| match x { Piece::Bytes(b) => json!(["b", h(b)]), Piece::Range(o, l) => json!(["r", o, l]) }).collect::<Vec<_>>()),
            "size": p.size,
            "warnings": p.warnings,
        }),
    }
}

const PY_PLANS: &str = r#"
import json, sys, hashlib
sys.path.insert(0, '.')
from serato_crates import i18n
i18n._lang = 'en'
from serato_crates import filetags as ft
h = lambda b: hashlib.blake2b(b, digest_size=16).hexdigest()
def digest(f):
    try:
        p = f()
    except ft.TagError as e:
        return {"error": [e.kind, str(e)]}
    return {"patches": [[o, h(a), h(b)] for o, a, b in p.patches],
            "pieces": None if p.pieces is None else [["b", h(x)] if isinstance(x, bytes) else ["r", x[0], x[1]] for x in p.pieces],
            "size": p.size, "warnings": p.warnings}
out = {}
for line in sys.stdin:
    job = json.loads(line)
    path = job["path"]
    try:
        cues = ft.read_cues(path)
    except ft.TagError as e:
        cues = {"cues": [], "grid": None, "block": False, "error": ft.reason(e)}
    plans = {}
    for name, item in job["items"]:
        plans[name] = digest(lambda: ft.plan_edit(item["path"], **ft._expected(item)))
    out[path] = {"cues": cues, "plans": plans}
print(json.dumps(out))
"#;

#[test]
#[ignore]
fn filetags_on_the_library() {
    let Some(data) = copy_data("rs-ft") else { return };
    crate::i18n::set_zh(false);
    let rs = Backend::new(data.clone());
    let lib = rust_call(&rs, "GET", "/api/library", None).1;
    let paths: Vec<String> = lib["tracks"].as_array().unwrap().iter().filter(|t| t["exists"] == json!(true)).map(|t| t["path"].as_str().unwrap().to_string()).collect();
    // Rust: read each file, build the edits from what it read, plan them.
    let started = Instant::now();
    let mut rust = serde_json::Map::new();
    let mut jobs = String::new();
    for p in &paths {
        let cues = super::filetags::read_cues(p).unwrap_or_else(|e| json!({"cues": [], "grid": null, "block": false, "error": super::filetags::reason(&e)}));
        let items = edit_items(p, &cues);
        let mut plans = serde_json::Map::new();
        for (name, item) in &items {
            plans.insert(name.to_string(), plan_digest(super::filetags::plan_edit(p, &super::filetags::expected(item.as_object().unwrap()))));
        }
        rust.insert(p.clone(), json!({"cues": cues, "plans": plans}));
        jobs.push_str(&json!({"path": p, "items": items.iter().map(|(n, i)| json!([n, i])).collect::<Vec<_>>()}).to_string());
        jobs.push('\n');
    }
    eprintln!("Rust: {} files in {:.1} s", paths.len(), started.elapsed().as_secs_f64());
    let started = Instant::now();
    let mut child = Command::new("uv").args(["run", "--no-project", "python", "-c", PY_PLANS]).current_dir(repo()).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("uv runs python");
    child.stdin.take().unwrap().write_all(jobs.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    let python: Value = serde_json::from_slice(&out.stdout).expect("Python's JSON");
    eprintln!("Python: {:.1} s", started.elapsed().as_secs_f64());
    let mut differ = 0;
    let mut kinds: std::collections::BTreeMap<String, usize> = Default::default();
    for p in &paths {
        let (a, b) = (&python[p], &rust[p]);
        if a != b {
            differ += 1;
            if differ <= 6 {
                for part in ["cues"].iter().map(|s| s.to_string()).chain(["genre", "comment", "color", "nocolor", "cue", "grid", "all"].iter().map(|s| format!("plans.{s}"))) {
                    let get = |v: &Value| part.split('.').fold(v.clone(), |v, k| v[k].clone());
                    if get(a) != get(b) {
                        eprintln!("{p} [{part}]\n  Python {}\n  Rust   {}", get(a), get(b));
                    }
                }
            }
        }
        for (_, plan) in b["plans"].as_object().into_iter().flatten() {
            let k = plan["error"][0].as_str().map_or("planned".to_string(), |k| k.to_string());
            *kinds.entry(k).or_default() += 1;
        }
    }
    eprintln!("outcomes (Rust): {kinds:?}");
    assert_eq!(differ, 0, "{differ} of {} files differ", paths.len());
    eprintln!("{} files × up to 7 edits: all the same", paths.len());
    let _ = std::fs::remove_dir_all(&data);
}

const PY_WRITE: &str = r#"
import json, sys
from pathlib import Path
sys.path.insert(0, '.')
from serato_crates import i18n
i18n._lang = 'en'
from serato_crates import filetags as ft
job = json.loads(sys.stdin.read())
dest = Path(job["dest"])
plans, skipped = ft.plan_files(job["items"])
ft.backup_files([p.path for _, p in plans], dest)
written, failed = ft.write_files(plans, dest)
out = {"skipped": skipped, "failed": failed, "written": [[i["path"], p.size, p.warnings, p.pieces is not None] for i, p in written]}
if job.get("restore"):
    restored, rfailed = ft.restore_files(dest)
    out["restored"] = restored
    out["restoreFailed"] = rfailed
print(json.dumps(out))
"#;

fn file_hash(p: &Path) -> String {
    super::folders::blake2b_128_hex(&std::fs::read(p).unwrap_or_default())
}

#[test]
#[ignore]
fn filetags_writing() {
    let Some(data) = copy_data("rs-fw") else { return };
    crate::i18n::set_zh(false);
    let rs = Backend::new(data.clone());
    let lib = rust_call(&rs, "GET", "/api/library", None).1;
    let base = std::env::temp_dir().join(format!("cratify-difftest-write-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let mut originals: Vec<PathBuf> = Vec::new();
    for fmt in ["mp3", "m4a", "wav", "aiff", "flac"] {
        let found = lib["tracks"].as_array().unwrap().iter().filter(|t| t["exists"] == json!(true) && t["format"] == json!(fmt)).take(if fmt == "flac" { 1 } else { 8 });
        originals.extend(found.map(|t| PathBuf::from(t["path"].as_str().unwrap())));
    }
    let sides = [("py", base.join("py")), ("rs", base.join("rs"))];
    let mut items_of: Vec<Vec<Value>> = vec![Vec::new(), Vec::new()];
    for (k, (_, dir)) in sides.iter().enumerate() {
        std::fs::create_dir_all(dir).unwrap();
        for (i, src) in originals.iter().enumerate() {
            let name = format!("{i:02}-{}", src.file_name().unwrap().to_string_lossy());
            let copy = dir.join(&name);
            assert!(Command::new("/bin/cp").arg("-c").arg(src).arg(&copy).status().unwrap().success());
            let cues = super::filetags::read_cues(&src.to_string_lossy()).unwrap_or_else(|_| json!({"cues": [], "grid": null}));
            let all = edit_items(&copy.to_string_lossy(), &cues);
            let mut item = all.iter().find(|(n, _)| *n == "all").unwrap().1.clone();
            item["comments"] = json!("A much longer comment that will not fit the padding: ".repeat(if i % 2 == 0 { 60 } else { 1 }));
            if let Some((_, g)) = all.iter().find(|(n, _)| *n == "grid") {
                item["grid"] = g["grid"].clone();
                item["gridWas"] = g["gridWas"].clone();
            }
            item["asset"] = json!(i);
            item["song"] = json!(name);
            items_of[k].push(item);
        }
    }
    // Python writes its copies…
    let dest_py = base.join("py-backup/files");
    let mut child = Command::new("uv").args(["run", "--no-project", "python", "-c", PY_WRITE]).current_dir(repo()).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(json!({"items": items_of[0], "dest": dest_py}).to_string().as_bytes()).unwrap();
    let py_out: Value = serde_json::from_slice(&child.wait_with_output().unwrap().stdout).expect("Python's JSON");
    // …and Rust its own.
    let dest_rs = base.join("rs-backup/files");
    let items: Vec<serde_json::Map<String, Value>> = items_of[1].iter().map(|v| v.as_object().unwrap().clone()).collect();
    let (plans, skipped) = super::filetags::plan_files(&items);
    super::filetags::backup_files(&plans.iter().map(|(_, p)| p.path.clone()).collect::<Vec<_>>(), &dest_rs).unwrap();
    let (written, failed) = super::filetags::write_files(plans, &dest_rs);
    let strip = |v: &Value, dir: &Path| -> Value { serde_json::from_str(&v.to_string().replace(&dir.to_string_lossy().into_owned(), "<dir>")).unwrap() };
    let rs_out = json!({
        "skipped": skipped, "failed": failed,
        "written": written.iter().map(|(i, p)| json!([i["path"], p.size, p.warnings, p.pieces.is_some()])).collect::<Vec<_>>(),
    });
    eprintln!("written {} (rewritten whole: {}), not written {:?}", written.len(), written.iter().filter(|(_, p)| p.pieces.is_some()).count(), skipped.iter().chain(&failed).map(|s| s["reason"].clone()).collect::<Vec<_>>());
    assert_eq!(strip(&py_out["skipped"], &sides[0].1), strip(&rs_out["skipped"], &sides[1].1), "skipped differs");
    assert_eq!(strip(&py_out["failed"], &sides[0].1), strip(&rs_out["failed"], &sides[1].1), "failed differs");
    assert_eq!(strip(&py_out["written"], &sides[0].1), strip(&rs_out["written"], &sides[1].1), "written differs");
    let names: Vec<String> = std::fs::read_dir(&sides[0].1).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    for n in &names {
        assert_eq!(file_hash(&sides[0].1.join(n)), file_hash(&sides[1].1.join(n)), "{n}: written bytes differ");
    }
    let manifest = |d: &Path| strip(&super::json::read(&d.join("manifest.json")).unwrap_or(Value::Null), d.parent().unwrap().parent().unwrap());
    assert_eq!(serde_json::to_string(&manifest(&dest_py)).unwrap().replace("/py/", "/X/"), serde_json::to_string(&manifest(&dest_rs)).unwrap().replace("/rs/", "/X/"), "manifests differ");
    eprintln!("{} files: the same bytes on both sides", names.len());
    // Both put their files back from the backups: each must be the original again.
    let (restored, rfailed) = super::filetags::restore_files(&dest_rs, None);
    assert!(rfailed.is_empty(), "{rfailed:?}");
    let mut child = Command::new("uv").args(["run", "--no-project", "python", "-c", "import sys, json; sys.path.insert(0, '.'); from pathlib import Path; from serato_crates import filetags as ft; print(json.dumps(ft.restore_files(Path(sys.argv[1]))))", &dest_py.to_string_lossy()]).current_dir(repo()).stdout(Stdio::piped()).spawn().unwrap();
    let py_restore: Value = serde_json::from_slice(&child.wait_with_output().unwrap().stdout).unwrap();
    assert_eq!(py_restore[0].as_array().map(Vec::len), Some(restored.len()));
    for (i, src) in originals.iter().enumerate() {
        let name = format!("{i:02}-{}", src.file_name().unwrap().to_string_lossy());
        for (_, dir) in &sides {
            assert_eq!(file_hash(&dir.join(&name)), file_hash(src), "{name} not restored");
        }
    }
    eprintln!("restored {} files on each side: all the same as before", restored.len());
    let _ = std::fs::remove_dir_all(&base);
    let _ = std::fs::remove_dir_all(&data);
}

const PY_APPLY: &str = r#"
import json, sys, types
sys.path.insert(0, '.')
from pathlib import Path
from serato_crates import i18n
i18n._lang = 'en'
import serato_crates.apply as ap
job = json.loads(sys.stdin.read())
ap.time = types.SimpleNamespace(time=lambda: job["now"])
try:
    r = ap.apply_changes(Path(job["lib"]), job["changes"], job.get("expected"), expected_order=job.get("order"), dry_run=job.get("dry", False), file_sizes=job.get("sizes"))
except ap.ApplyError as e:
    r = {"error": str(e)}
print(json.dumps(r))
"#;

const PY_DUMP: &str = r#"
import json, sqlite3, sys
out = {}
for name in ("master.sqlite", "root.sqlite"):
    con = sqlite3.connect(sys.argv[1] + "/" + name)
    tables = [r[0] for r in con.execute("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")]
    d = {"user_version": con.execute("PRAGMA user_version").fetchone()[0], "schema": [list(r) for r in con.execute("SELECT type, name, sql FROM sqlite_master ORDER BY type, name")]}
    for t in tables:
        try:
            rows = con.execute(f"SELECT * FROM '{t}' ORDER BY rowid").fetchall()
        except sqlite3.OperationalError:
            rows = sorted(con.execute(f"SELECT * FROM '{t}'").fetchall(), key=repr)
        d[t] = [[x.hex() if isinstance(x, bytes) else x for x in r] for r in rows]
    out[name] = d
    con.close()
print(json.dumps(out))
"#;

fn py_json(script: &str, stdin: &str, args: &[&str]) -> Value {
    let mut child = Command::new("uv").args(["run", "--no-project", "python", "-c", script]).args(args).current_dir(repo()).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("uv runs python");
    child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("Python's JSON: {}", String::from_utf8_lossy(&out.stdout)))
}

fn copy_dir(a: &Path, b: &Path) {
    let _ = std::fs::remove_dir_all(b);
    assert!(Command::new("/bin/cp").arg("-R").arg(a).arg(b).status().unwrap().success());
}

const NOW: i64 = 1_798_250_000;

/// The same changes through Python and Rust, each on its own copy of `lib`: the answers and every
/// row of both databases must match.
fn apply_both(py_lib: &Path, rs_lib: &Path, changes: &Value, expected: Option<&Value>, order: Option<&Value>, ff: &super::ffmpeg::Ffmpeg) -> (Value, Value) {
    let job = json!({"lib": py_lib, "changes": changes, "expected": expected, "order": order, "now": NOW});
    let py = py_json(PY_APPLY, &job.to_string(), &[]);
    let details = |p: &str| super::afinfo::file_details(p, ff);
    let opts = super::apply::Options { expected: expected.and_then(Value::as_object), expected_order: order.and_then(Value::as_object), dry_run: false, file_sizes: &[], now: NOW, details: &details };
    let rs = super::apply::apply_changes(rs_lib, changes.as_array().unwrap(), &opts).unwrap_or_else(|e| json!({"error": e.message()}));
    (py, rs)
}

fn same_db(py_lib: &Path, rs_lib: &Path, what: &str) {
    let a = py_json(PY_DUMP, "", &[&py_lib.to_string_lossy()]);
    let b = py_json(PY_DUMP, "", &[&rs_lib.to_string_lossy()]);
    if a != b {
        for db in ["master.sqlite", "root.sqlite"] {
            for (t, rows) in a[db].as_object().unwrap() {
                if &b[db][t] != rows {
                    panic!("{what}: {db} table {t} differs\n  Python {}\n  Rust   {}", rows.to_string().chars().take(1500).collect::<String>(), b[db][t].to_string().chars().take(1500).collect::<String>());
                }
            }
        }
        panic!("{what}: databases differ");
    }
}

#[test]
#[ignore]
fn apply_plan_cases() {
    let Some(data) = copy_data("rs-ap") else { return };
    crate::i18n::set_zh(false);
    let ff = super::ffmpeg::Ffmpeg::load(&data);
    let base = std::env::temp_dir().join(format!("cratify-difftest-apply-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let cases: Value = serde_json::from_slice(&std::fs::read(repo().join("tests/cases/plan_cases.json")).unwrap()).unwrap();
    // An empty library with Serato's schema, and the songs as short WAV files (the Python fixture).
    let setup = &cases["setup"];
    let make = "import sys, json; sys.path.insert(0, '.'); from pathlib import Path; from tests.serato_fixture import make_library, write_wav\nbase = Path(sys.argv[1]); make_library(base / 'template')\nnames = json.loads(sys.stdin.read())\nprint(json.dumps({n: str(write_wav(base / 'music' / f'{n}.wav')) for n in names}))";
    let names: Vec<Value> = setup["songs"].as_array().unwrap().iter().chain(setup["files"].as_array().into_iter().flatten()).cloned().collect();
    let files = py_json(make, &json!(names).to_string(), &[&base.to_string_lossy()]);
    let (py, rs) = (base.join("py"), base.join("rs"));
    copy_dir(&base.join("template"), &py);
    copy_dir(&base.join("template"), &rs);
    const ROOT: i64 = 5;
    let create: Vec<Value> = setup["crates"].as_array().unwrap().iter().map(|p| {
        let p = p.as_str().unwrap();
        let parent = p.rsplit_once('/').map_or(json!(ROOT), |(par, _)| json!(format!("new-{par}")));
        json!({"type": "createCrate", "id": format!("new-{p}"), "name": p.rsplit('/').next().unwrap(), "parent": parent})
    }).collect();
    let imports: Vec<Value> = setup["songs"].as_array().unwrap().iter().map(|s| json!({"type": "importTrack", "id": format!("imp-{}", s.as_str().unwrap()), "path": files[s.as_str().unwrap()]})).collect();
    let mut ops = create;
    ops.extend(imports);
    let (a, b) = apply_both(&py, &rs, &json!([{"id": "setup", "ops": ops}]), None, None, &ff);
    assert_eq!(a, b, "setup answers differ");
    same_db(&py, &rs, "setup");
    let crates: std::collections::HashMap<String, i64> = setup["crates"].as_array().unwrap().iter().map(|p| (p.as_str().unwrap().to_string(), a["newIds"][format!("new-{}", p.as_str().unwrap())].as_i64().unwrap())).collect();
    let songs: std::collections::HashMap<String, i64> = setup["songs"].as_array().unwrap().iter().map(|s| (s.as_str().unwrap().to_string(), a["imported"][format!("imp-{}", s.as_str().unwrap())].as_i64().unwrap())).collect();
    let adds: Vec<Value> = setup["members"].as_object().unwrap().iter().flat_map(|(c, ss)| ss.as_array().unwrap().iter().map(|s| json!({"type": "add", "crate": crates[c], "asset": songs[s.as_str().unwrap()]})).collect::<Vec<_>>()).collect();
    let (a, b) = apply_both(&py, &rs, &json!([{"id": "members", "ops": adds}]), None, None, &ff);
    assert_eq!(a, b, "members answers differ");
    same_db(&py, &rs, "members");
    let crate_ref = |r: &Value| -> Value {
        match r {
            Value::Null => Value::Null,
            Value::String(s) if s.starts_with("new-") => r.clone(),
            Value::String(s) if s.is_empty() => json!(ROOT),
            Value::String(s) => json!(crates[s.as_str()]),
            other => other.clone(),
        }
    };
    let mut ok = 0;
    for case in cases["cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let ops: Vec<Value> = case["ops"].as_array().unwrap().iter().map(|op| {
            let mut out = op.as_object().unwrap().clone();
            for f in ["crate", "parent", "from", "into", "before"] {
                if let Some(v) = out.get(f).cloned() {
                    out.insert(f.into(), crate_ref(&v));
                }
            }
            if let Some(s) = out.get("asset").and_then(Value::as_str).map(str::to_string) {
                out.insert("asset".into(), json!(songs[&s]));
            }
            if let Some(f) = out.remove("file") {
                out.insert("path".into(), files[f.as_str().unwrap()].clone());
            }
            Value::Object(out)
        }).collect();
        let (pc, rc) = (base.join("py-case"), base.join("rs-case"));
        copy_dir(&py, &pc);
        copy_dir(&rs, &rc);
        let (a, b) = apply_both(&pc, &rc, &json!([{"id": "case", "ops": ops}]), None, None, &ff);
        assert_eq!(a, b, "case '{name}': answers differ");
        same_db(&pc, &rc, name);
        ok += 1;
    }
    eprintln!("setup + {ok} plan cases: the same answers and databases");
    let _ = std::fs::remove_dir_all(&base);
    let _ = std::fs::remove_dir_all(&data);
}

const PY_EXTRAS_SETUP: &str = r#"
import sqlite3, sys
lib, a = sys.argv[1], int(sys.argv[2])
CACHE = """CREATE TABLE anonymous_table_90 (container_asset_id INTEGER NOT NULL, asset_id INTEGER NOT NULL, primary_sort BLOB,
    secondary_sort BLOB, fallback_1_sort BLOB, fallback_2_sort BLOB, fallback_3_sort BLOB, fallback_4_sort BLOB,
    fallback_5_sort BLOB, fallback_6_sort BLOB, is_visible INTEGER, list_order INTEGER, PRIMARY KEY (asset_id))"""
con = sqlite3.connect(lib + "/master.sqlite", isolation_level=None)
con.execute("ATTACH DATABASE ? AS db1", (lib + "/root.sqlite",))
con.execute("UPDATE main.asset SET color = ? WHERE id = ?", (0x99FFFF, a))
ra = con.execute("SELECT external_id FROM main.asset WHERE id = ?", (a,)).fetchone()[0]
con.execute("UPDATE db1.asset SET color = ? WHERE id = ?", (0x99FFFF, ra))
con.execute(CACHE)
con.execute(CACHE.replace("anonymous_table_90", "anonymous_table_91"))
for table, column in (("anonymous_table_90", "color"), ("anonymous_table_91", "name")):
    con.execute("INSERT INTO main.assetlist_context (source_type, source_table, primary_sort_column, is_primary_sort_ascending) VALUES (5, ?, ?, 1)", (table, column))
    con.execute(f"INSERT INTO {table} (container_asset_id, asset_id, primary_sort, list_order) VALUES (1, ?, ?, 1)", (a, 12 if column == "color" else "a"))
# The song is also in another space (as an Apple Music song dragged into a crate would be).
con.execute("INSERT INTO main.space (id, name) VALUES (6, 'Other')")
con.execute("INSERT INTO main.space_asset (asset_id, space_id) VALUES (?, 6)", (a,))
con.close()
"#;

#[test]
#[ignore]
fn apply_extras() {
    let Some(data) = copy_data("rs-ax") else { return };
    crate::i18n::set_zh(false);
    let ff = super::ffmpeg::Ffmpeg::load(&data);
    let base = std::env::temp_dir().join(format!("cratify-difftest-apply2-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let make = "import sys, json, unicodedata; sys.path.insert(0, '.'); from pathlib import Path; from tests.serato_fixture import make_library, write_wav\nbase = Path(sys.argv[1]); make_library(base / 'template')\nprint(json.dumps({'a': str(write_wav(base / 'music' / 'a.wav')), 'b': str(write_wav(base / 'music' / unicodedata.normalize('NFC', 'Café.wav'))), 'c': str(write_wav(base / 'music' / 'c.wav'))}))";
    let files = py_json(make, "", &[&base.to_string_lossy()]);
    let (py, rs) = (base.join("py"), base.join("rs"));
    copy_dir(&base.join("template"), &py);
    copy_dir(&base.join("template"), &rs);
    let ops = json!([{"id": "setup", "ops": [
        {"type": "importTrack", "id": "imp-a", "path": files["a"]},
        {"type": "importTrack", "id": "imp-b", "path": files["b"], "crate": "new-X"},
        {"type": "createCrate", "id": "new-X", "name": "X", "parent": 5},
    ]}, {"id": "setup2", "ops": [
        {"type": "createCrate", "id": "new-X", "name": "X", "parent": 5},
        {"type": "createCrate", "id": "new-Y", "name": "Y", "parent": 5},
        {"type": "importTrack", "id": "imp-a", "path": files["a"]},
        {"type": "importTrack", "id": "imp-b", "path": files["b"], "crate": "new-X"},
        {"type": "importTrack", "id": "imp-c", "path": files["c"]},
    ]}]);
    // The first change fails (the crate is made after the song that goes into it): nothing is written.
    let (a, b) = apply_both(&py, &rs, &json!([ops[0]]), None, None, &ff);
    assert_eq!(a, b, "failing setup differs");
    same_db(&py, &rs, "failing setup");
    let (a, b) = apply_both(&py, &rs, &json!([ops[1]]), Some(&json!({"X": ["imp-b"], "Y": []})), Some(&json!({"": ["X", "Y"]})), &ff);
    assert_eq!(a, b, "setup differs");
    same_db(&py, &rs, "setup");
    let (sa, sb, sc) = (a["imported"]["imp-a"].as_i64().unwrap(), a["imported"]["imp-b"].as_i64().unwrap(), a["imported"]["imp-c"].as_i64().unwrap());
    let (x, y) = (a["newIds"]["new-X"].as_i64().unwrap(), a["newIds"]["new-Y"].as_i64().unwrap());
    for lib in [&py, &rs] {
        let out = Command::new("uv").args(["run", "--no-project", "python", "-c", PY_EXTRAS_SETUP, &lib.to_string_lossy(), &sa.to_string()]).current_dir(repo()).status().unwrap();
        assert!(out.success());
    }
    same_db(&py, &rs, "extras setup");
    let nfd: String = { use unicode_normalization::UnicodeNormalization; files["b"].as_str().unwrap().nfd().collect() };
    let cases: Vec<(&str, Value, Option<Value>, Option<Value>)> = vec![
        ("color into the sorted list", json!([{"type": "setColor", "asset": sa, "value": 0xFF99FF, "was": 0x99FFFF}]), None, None),
        ("no color", json!([{"type": "setColor", "asset": sb, "value": null, "was": null}, {"type": "setColor", "asset": sa, "value": null}]), None, None),
        ("color changed in Serato", json!([{"type": "setColor", "asset": sa, "value": 0xFF99FF, "was": 0xFFFFFF}]), None, None),
        ("color not in the picker", json!([{"type": "setColor", "asset": sa, "value": 0x999999}]), None, None),
        ("genre and comment, twice", json!([{"type": "setTag", "asset": sa, "field": "genre", "value": " House\n", "was": ""}, {"type": "setTag", "asset": sa, "field": "genre", "value": "Techno", "was": ""}, {"type": "setTag", "asset": sa, "field": "comments", "value": "Café ー", "was": null}]), None, None),
        ("tag changed in Serato", json!([{"type": "setTag", "asset": sa, "field": "genre", "value": "x", "was": "Rock"}]), None, None),
        ("other column", json!([{"type": "setTag", "asset": sa, "field": "artist", "value": "x"}]), None, None),
        ("leave the library", json!([{"type": "leaveLibrary", "asset": sa}]), None, None),
        ("leave: only in the library", json!([{"type": "leaveLibrary", "asset": sc}]), None, None),
        ("relocate onto another spelling", json!([{"type": "relocate", "asset": sc, "path": nfd}]), None, None),
        ("remove and keep the file", json!([{"type": "removeTrack", "asset": sb, "deleteFile": true}]), Some(json!({"X": [], "Y": []})), None),
        ("expected tree differs", json!([{"type": "add", "crate": y, "asset": sc}]), Some(json!({"X": [sb], "Y": [], "Z": [1]})), None),
        ("expected order", json!([{"type": "moveCrate", "crate": y, "parent": 5, "before": x}]), Some(json!({"X": [sb], "Y": []})), Some(json!({"": ["Y", "X"]}))),
        ("expected order differs", json!([{"type": "moveCrate", "crate": y, "parent": 5, "before": x}]), None, Some(json!({"": ["X", "Y"], "Nope": []}))),
        ("cue with a name to clean", json!([{"type": "setCue", "asset": sa, "slot": 3, "value": {"ms": 1000, "color": 0x123456, "name": " a\u{1}\u{2}b "}, "was": null}]), None, None),
        ("unsupported op", json!([{"type": "renameSong", "asset": sa, "text": "Rename the song"}]), None, None),
    ];
    for (name, ops, expected, order) in cases {
        let (pc, rc) = (base.join("py-case"), base.join("rs-case"));
        copy_dir(&py, &pc);
        copy_dir(&rs, &rc);
        let (a, b) = apply_both(&pc, &rc, &json!([{"id": "c", "ops": ops}]), expected.as_ref(), order.as_ref(), &ff);
        assert_eq!(a, b, "{name}: answers differ");
        same_db(&pc, &rc, name);
        eprintln!("same: {name}{}", a.get("error").map(|e| format!(" (refused: {})", e.as_str().unwrap_or(""))).unwrap_or_default());
    }
    let _ = std::fs::remove_dir_all(&base);
    let _ = std::fs::remove_dir_all(&data);
}

const PY_SERVER_APPLY: &str = r#"
import json, sys, types
sys.path.insert(0, '.')
from pathlib import Path
from serato_crates import i18n
i18n._lang = 'en'
import serato_crates.apply as ap
import serato_crates.server as sv
job = json.loads(sys.stdin.read())
ap.time = types.SimpleNamespace(time=lambda: job["now"])
sv.SERATO_LIBRARY = Path(job["lib"])
sv.SERATO_BACKUPS = Path(job["backups"])
sv.serato_running = lambda: False
ap.serato_running = lambda: False
state = sv.AppState(Path(job["data"]))
out = []
for step in job["steps"]:
    try:
        if step["kind"] == "apply":
            out.append(state.apply(step["changes"], step["expected"], step.get("order")))
        else:
            out.append(state.restore_serato(step["backup"]))
    except ap.ApplyError as e:
        out.append({"ok": False, "error": str(e)})
print(json.dumps(out))
"#;

#[test]
#[ignore]
fn apply_through_the_server() {
    let Some(data) = copy_data("rs-as") else { return };
    crate::i18n::set_zh(false);
    let base = std::env::temp_dir().join(format!("cratify-difftest-server-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    py_json("import sys, json; sys.path.insert(0, '.'); from pathlib import Path; from tests.serato_fixture import make_library; make_library(Path(sys.argv[1])); print('{}')", "", &[&base.join("template").to_string_lossy()]);
    let lib = rust_call(&Backend::new(data.clone()), "GET", "/api/library", None).1;
    let mut picks: Vec<PathBuf> = Vec::new();
    for (fmt, n) in [("mp3", 3), ("m4a", 1)] {
        picks.extend(lib["tracks"].as_array().unwrap().iter().filter(|t| t["exists"] == json!(true) && t["format"] == json!(fmt) && t["path"].as_str().is_some_and(|p| !p.starts_with("/Volumes/"))).take(n).map(|t| PathBuf::from(t["path"].as_str().unwrap())));
    }
    let side = |name: &str| (base.join(format!("{name}-lib")), base.join(format!("{name}-music")), base.join(format!("{name}-backups")), base.join(format!("{name}-data")));
    let mut songs: Vec<Vec<String>> = Vec::new();
    for name in ["py", "rs"] {
        let (l, m, _, d) = side(name);
        copy_dir(&base.join("template"), &l);
        copy_dir(&data, &d);
        std::fs::create_dir_all(&m).unwrap();
        songs.push(picks.iter().enumerate().map(|(i, src)| {
            let dst = m.join(format!("{i}-{}", src.file_name().unwrap().to_string_lossy()));
            assert!(Command::new("/bin/cp").arg("-c").arg("-p").arg(src).arg(&dst).status().unwrap().success());
            dst.to_string_lossy().into_owned()
        }).collect());
    }
    // The steps, built for each side (its own paths); the second apply edits what the first imported.
    let steps_for = |k: usize, ids: Option<&Value>| -> Vec<Value> {
        let imports: Vec<Value> = songs[k].iter().enumerate().map(|(i, p)| json!({"type": "importTrack", "id": format!("imp-{i}"), "path": p, "crate": if i < 2 { json!("new-A") } else { Value::Null }})).collect();
        let mut ops = vec![json!({"type": "createCrate", "id": "new-A", "name": "A", "parent": 5})];
        ops.extend(imports);
        let mut steps = vec![json!({"kind": "apply", "changes": [{"id": "import", "ops": ops}], "expected": {"A": ["imp-0", "imp-1"]}})];
        if let Some(ids) = ids {
            let id = |i: usize| ids["imported"][format!("imp-{i}")].clone();
            let cues: Vec<Value> = (0..songs[k].len()).map(|i| super::filetags::read_cues(&songs[k][i]).unwrap_or(json!({"cues": [], "grid": null}))).collect();
            let slot0 = |i: usize| cues[i]["cues"].as_array().into_iter().flatten().find(|c| c["slot"] == json!(0)).map(|c| json!({"ms": c["ms"], "color": c["color"], "name": c["name"]})).unwrap_or(Value::Null);
            let mut edits = vec![
                json!({"type": "setTag", "asset": id(0), "field": "genre", "value": "Tech House", "was": ""}),
                json!({"type": "setTag", "asset": id(0), "field": "comments", "value": "A comment long enough to need more room than the tag has: ".repeat(16), "was": ""}),
                json!({"type": "setColor", "asset": id(1), "value": 0xFF99FF, "was": null}),
                json!({"type": "setCue", "asset": id(2), "slot": 0, "value": {"ms": 4321, "color": 0xCC0000, "name": "In"}, "was": slot0(2)}),
                json!({"type": "setTag", "asset": id(3), "field": "genre", "value": "Afro House", "was": ""}),
            ];
            if let Some(g) = cues[2]["grid"].as_array() {
                let moved: Vec<Value> = g.iter().map(|m| { let mut m = m.clone(); m["pos"] = json!(m["pos"].as_f64().unwrap_or(0.0) + 0.005); m }).collect();
                edits.push(json!({"type": "setGrid", "asset": id(2), "value": moved, "was": g}));
            }
            edits.push(json!({"type": "removeTrack", "asset": id(1), "deleteFile": false}));
            steps = vec![json!({"kind": "apply", "changes": [{"id": "edit", "ops": edits}], "expected": {"A": [id(0)]}})];
        }
        steps
    };
    let run_py = |k: usize, steps: Vec<Value>| -> Value {
        let (l, _, b, d) = side(if k == 0 { "py" } else { "rs" });
        py_json(PY_SERVER_APPLY, &json!({"lib": l, "backups": b, "data": d, "now": NOW, "steps": steps}).to_string(), &[])
    };
    let rs_backend = {
        let (l, _, b, d) = side("rs");
        let mut be = Backend::for_library(d, l, b, false);
        be.fixed_now = Some(NOW);
        be
    };
    let run_rs = |steps: Vec<Value>| -> Value {
        Value::Array(steps.into_iter().map(|s| if s["kind"] == json!("apply") {
            rust_call(&rs_backend, "POST", "/api/apply", Some(&json!({"changes": s["changes"], "expected": s["expected"], "expectedOrder": s.get("order")}))).1
        } else {
            rust_call(&rs_backend, "POST", "/api/apply/restore", Some(&json!({"backup": s["backup"]}))).1
        }).collect())
    };
    let norm = |v: &Value, name: &str| -> String {
        let mut t = v.to_string();
        for (k, path) in [("lib", side(name).0), ("music", side(name).1), ("backups", side(name).2)] {
            let full = path.to_string_lossy().into_owned();
            t = t.replace(&full, &format!("<{k}>"));
            t = t.replace(full.trim_start_matches('/'), &format!("<{k}>")); // Serato stores paths without the leading slash
        }
        // backup folders are named by the local time: "<backups>/2026-12-26 101500 before apply"
        let mut out = String::new();
        let mut rest = t.as_str();
        while let Some(i) = rest.find("<backups>/") {
            out.push_str(&rest[..i + 10]);
            rest = &rest[i + 10..];
            let end = rest.find(" before apply").map_or(0, |e| e + " before apply".len());
            out.push_str("<time> before apply");
            rest = &rest[end..];
        }
        out.push_str(rest);
        out
    };
    let check = |what: &str, a: &Value, b: &Value| {
        let (na, nb) = (norm(a, "py"), norm(b, "rs"));
        assert_eq!(na, nb, "{what}: answers differ");
        let (pa, ra) = (side("py").0, side("rs").0);
        let da = norm(&py_json(PY_DUMP, "", &[&pa.to_string_lossy()]), "py");
        let db = norm(&py_json(PY_DUMP, "", &[&ra.to_string_lossy()]), "rs");
        if da != db {
            let (ja, jb): (Value, Value) = (serde_json::from_str(&da).unwrap(), serde_json::from_str(&db).unwrap());
            for dbn in ["master.sqlite", "root.sqlite"] {
                for (t, rows) in ja[dbn].as_object().unwrap() {
                    if &jb[dbn][t] != rows {
                        let (ra, rb) = (rows.as_array().cloned().unwrap_or_default(), jb[dbn][t].as_array().cloned().unwrap_or_default());
                        for (x, y) in ra.iter().zip(&rb) {
                            if x != y {
                                eprintln!("{what}: {dbn}.{t}\n  Python {x}\n  Rust   {y}");
                                break;
                            }
                        }
                        if ra.len() != rb.len() {
                            eprintln!("{what}: {dbn}.{t}: {} rows vs {}", ra.len(), rb.len());
                        }
                    }
                }
            }
            panic!("{what}: databases differ");
        }
        for (x, y) in songs[0].iter().zip(&songs[1]) {
            assert_eq!(file_hash(Path::new(x)), file_hash(Path::new(y)), "{what}: {x} differs");
        }
    };
    let a = run_py(0, steps_for(0, None));
    let b = run_rs(steps_for(1, None));
    eprintln!("import: {}", norm(&a, "py").chars().take(300).collect::<String>());
    check("import", &a, &b);
    let a2 = run_py(0, steps_for(0, Some(&a[0])));
    let b2 = run_rs(steps_for(1, Some(&b[0])));
    eprintln!("edit: {}", norm(&a2, "py").chars().take(700).collect::<String>());
    check("edit", &a2, &b2);
    for (k, s) in songs.iter().enumerate() {
        assert_ne!(file_hash(Path::new(&s[0])), file_hash(&picks[0]), "side {k}: the first song's file was not written");
    }
    let restore = |r: &Value| vec![json!({"kind": "restore", "backup": r[0]["backup"]})];
    let a3 = run_py(0, restore(&a2));
    let b3 = run_rs(restore(&b2));
    check("restore", &a3, &b3);
    for (k, s) in songs.iter().enumerate() {
        for (i, p) in s.iter().enumerate() {
            assert_eq!(file_hash(Path::new(p)), file_hash(&picks[i]), "side {k}: {p} not restored");
        }
    }
    eprintln!("import, edit (files + databases) and restore: the same on both sides; files back as they were");
    let _ = std::fs::remove_dir_all(&base);
    let _ = std::fs::remove_dir_all(&data);
}

/// What each part of the backend keeps in memory (the process's footprint after each step).
#[test]
#[ignore]
fn memory_by_part() {
    let Some(data) = copy_data("rs-mem") else { return };
    let fp = || -> f64 {
        let out = Command::new("footprint").args(["-p", &std::process::id().to_string()]).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        let line = text.lines().find(|l| l.contains("Footprint:")).unwrap_or("").to_string();
        let mut it = line.split("Footprint: ").nth(1).unwrap_or("0 MB").split_whitespace();
        let n: f64 = it.next().unwrap_or("0").parse().unwrap_or(0.0);
        if it.next() == Some("KB") { n / 1024.0 } else { n }
    };
    let start = fp();
    let rs = Backend::new(data.clone());
    let after_new = fp();
    let lib = rs.ensure_library(false).unwrap();
    let after_lib = fp();
    drop(lib);
    let after_drop = fp();
    rs.folders(false).unwrap();
    let after_folders = fp();
    let _ = rs.spectrum_status(true);
    let _ = rs.audio_info.items();
    let after_quality = fp();
    eprintln!("start {start:.0} MB; Backend::new (caches) +{:.1}; library +{:.1} (answer dropped: +{:.1}); folders +{:.1}; quality items +{:.1}; total {:.0} MB",
        after_new - start, after_lib - after_new, after_drop - after_new, after_folders - after_drop, after_quality - after_folders, after_quality);
    let _ = std::fs::remove_dir_all(&data);
}
