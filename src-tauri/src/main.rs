// Cratify Mac app: a native window around the existing local server.
//
// On launch it starts the bundled Python server (app.py) on a fixed local port, waits until it
// answers, then points the window at it. Python is a uv-managed interpreter located with
// `uv python find`; it is started directly (not via `uv run`) so quitting the app can stop it. The server stops when the app quits (and on its own if
// the app ever dies, via --exit-with-parent). The port is fixed so the page's saved settings
// (localStorage is per origin) survive restarts.
//
// Also: a menu bar that runs page commands (Cratify › Settings… ⌘,; View: ⌘R reload, ⌘1–8 and ⌘⇧[ ⌘⇧] tabs) and follows
// the page's language, the window's size and position remembered between launches, and the Dock icon badged with the
// number of unapplied changes.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::webview::{DownloadEvent, PageLoadEvent};
use tauri::{AppHandle, Manager, RunEvent, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};


const PORT: u16 = 47615;
// The page's tabs in order, then Notes and the Guide (ids as NAV in static/js/main.js); the View menu binds them to
// ⌘1–8. A tab with two views (New music, Cleanup) switches between them when chosen again.
const VIEWS: [(&str, &str); 8] = [
    ("home", "tab.overview"),
    ("new", "tab.newMusic"),
    ("structure", "tab.crates"),
    ("tags", "tab.songInfo"),
    ("cleanup", "tab.cleanup"),
    ("plan", "tab.plan"),
    ("notes", "tab.notes"),
    ("guide", "tab.guide"),
];
const DEFAULT_SIZE: (f64, f64) = (1440.0, 900.0);
const MIN_SIZE: (f64, f64) = (1024.0, 640.0);
// GUI apps get a minimal PATH, so look for uv where its installers put it.
const UV_PATHS: [&str; 2] = ["/opt/homebrew/bin/uv", "/usr/local/bin/uv"];
const UV_HOME_PATHS: [&str; 2] = [".local/bin/uv", ".cargo/bin/uv"];
const PYTHON_REQUEST: &str = ">=3.12";

struct Server(Mutex<Option<Child>>);

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

fn data_dir() -> PathBuf {
    home().join("Library/Application Support/Cratify")
}

/// Until 2026-11-28 the app was called Backstage, with the bundle id local.cratedesk.app. Carry its data
/// over once, when the old data folder exists and the new one does not: the data folder is moved (the
/// server's app.py moves the backups folder), and WebKit's website data is copied, because macOS keeps
/// it per bundle id and it holds the page's saved settings (localStorage). Called only while the old
/// app is not running, and before the window (and so WebKit) starts.
/// Returns a line for the log when something was carried over.
fn migrate_from_backstage(home: &Path, identifier: &str) -> Option<String> {
    let old = home.join("Library/Application Support/Backstage");
    let new = home.join("Library/Application Support/Cratify");
    if new.exists() || !old.is_dir() {
        return None;
    }
    let _ = std::fs::rename(&old, &new);
    // Cratify never ran with data yet, so a WebKit folder of its own (left by a start that failed)
    // holds no page data: the old folder's contents are copied into it.
    let old_webkit = home.join("Library/WebKit/local.cratedesk.app");
    let new_webkit = home.join("Library/WebKit").join(identifier);
    if !old_webkit.is_dir() {
        return Some(format!("moved {} to {}", old.display(), new.display()));
    }
    let _ = std::fs::create_dir_all(&new_webkit);
    let copied = Command::new("/bin/cp").arg("-Rp").arg(old_webkit.join(".")).arg(&new_webkit).stdin(Stdio::null()).status();
    Some(format!("moved {} to {}; copied {} to {}: {copied:?}", old.display(), new.display(), old_webkit.display(), new_webkit.display()))
}

/// Append a line to app.log in the data folder (the window side; the server writes server.log).
fn app_log(message: &str) {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(data_dir().join("app.log")) {
        let _ = writeln!(f, "{secs} {message}");
    }
}

/// Whether to show Chinese: the language chosen in the page (the server stores it in settings.json),
/// or, until one is chosen, the Mac's first preferred language, as the server does. Read on each
/// call because the page can switch while the app runs.
fn lang_is_zh() -> bool {
    let settings = std::fs::read_to_string(data_dir().join("settings.json")).ok();
    chinese_chosen(settings.as_deref()).unwrap_or_else(mac_prefers_chinese)
}

/// The language saved in settings.json: Some(true) for Chinese, Some(false) for English, None if none is chosen.
fn chinese_chosen(settings: Option<&str>) -> Option<bool> {
    let v: serde_json::Value = serde_json::from_str(settings?).ok()?;
    match v.get("lang")?.as_str()? {
        "zh" => Some(true),
        "en" => Some(false),
        _ => None,
    }
}

/// The Mac's first preferred language is Chinese (`defaults read -g AppleLanguages`), read once.
fn mac_prefers_chinese() -> bool {
    static ZH: OnceLock<bool> = OnceLock::new();
    *ZH.get_or_init(|| {
        Command::new("defaults")
            .args(["read", "-g", "AppleLanguages"])
            .stdin(Stdio::null())
            .output()
            .map(|out| first_language_is_chinese(&String::from_utf8_lossy(&out.stdout)))
            .unwrap_or(false)
    })
}

/// From the output of `defaults read -g AppleLanguages`, e.g. ( "zh-Hant-TW", "en-TW" ): is the first tag Chinese?
fn first_language_is_chinese(defaults_output: &str) -> bool {
    let first = defaults_output.trim_start_matches(|c: char| c == '(' || c.is_whitespace()).trim_start_matches('"');
    first.to_ascii_lowercase().starts_with("zh")
}

// Interface text shared with the page and the server, embedded at build time.
const EN_JSON: &str = include_str!("../../static/locales/en.json");
const ZH_JSON: &str = include_str!("../../static/locales/zh-Hant.json");

fn text_table(zh: bool) -> &'static serde_json::Map<String, serde_json::Value> {
    static EN: OnceLock<serde_json::Map<String, serde_json::Value>> = OnceLock::new();
    static ZH: OnceLock<serde_json::Map<String, serde_json::Value>> = OnceLock::new();
    let (cell, json) = if zh { (&ZH, ZH_JSON) } else { (&EN, EN_JSON) };
    cell.get_or_init(|| serde_json::from_str(json).unwrap_or_default())
}

/// The text for `key` (Chinese when the page is in Chinese, else English), with {name} placeholders
/// filled in. A counted entry gives its "other" form; an unknown key is shown as is, so a gap is visible.
fn tr(key: &str, args: &[(&str, &dyn std::fmt::Display)]) -> String {
    text(key, lang_is_zh(), args)
}

/// tr() for a given language.
fn text(key: &str, zh: bool, args: &[(&str, &dyn std::fmt::Display)]) -> String {
    let lookup = |zh: bool| -> Option<String> {
        match text_table(zh).get(key)? {
            serde_json::Value::String(s) => Some(s.clone()),
            serde_json::Value::Object(forms) => forms.get("other")?.as_str().map(str::to_string),
            _ => None,
        }
    };
    let mut out = if zh { lookup(true) } else { None }.or_else(|| lookup(false)).unwrap_or_else(|| key.to_string());
    for (name, value) in args {
        out = out.replace(&format!("{{{name}}}"), &value.to_string());
    }
    out
}

/// The Server header of whatever answers on the app's port, e.g. "Cratify/0.1.0 Python/3.14.7".
fn port_owner() -> Option<String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], PORT));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(300)).ok()?;
    stream.set_read_timeout(Some(Duration::from_millis(800))).ok()?;
    stream.write_all(format!("HEAD / HTTP/1.0\r\nHost: 127.0.0.1:{PORT}\r\n\r\n").as_bytes()).ok()?;
    let mut reply = Vec::new();
    let _ = stream.take(4096).read_to_end(&mut reply);
    String::from_utf8_lossy(&reply).lines().find_map(|line| line.strip_prefix("Server: ").map(|v| v.trim().to_string()))
}

/// Why the app's port is taken, in words the user can act on.
fn port_in_use_message() -> String {
    tr(port_in_use_key(port_owner().as_deref()), &[("port", &PORT)])
}

/// The message for the program that answers on the app's port, by its Server header.
fn port_in_use_key(server_header: Option<&str>) -> &'static str {
    match server_header {
        Some(s) if s.starts_with("Backstage/") => "startup.backstageRunning",
        Some(s) if s.starts_with("Cratify/") => "startup.alreadyRunning",
        _ => "startup.portInUse",
    }
}

fn port_open() -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], PORT));
    TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok()
}

fn find_uv() -> Option<PathBuf> {
    let home = home();
    UV_PATHS
        .iter()
        .map(PathBuf::from)
        .chain(UV_HOME_PATHS.iter().map(|p| home.join(p)))
        .find(|p| p.is_file())
}

/// The Python that runs the server: the one bundled in the app (Resources/python, copied by
/// tools/bundle_python.sh), or, for a build without it, a uv-managed interpreter (never the system one).
fn find_python(resource_dir: &Path) -> Result<PathBuf, String> {
    if let Some(bundled) = bundled_python(resource_dir) {
        return Ok(bundled);
    }
    let uv = find_uv().ok_or_else(|| tr("startup.uvMissing", &[]))?;
    let out = Command::new(&uv)
        .args(["python", "find", "--no-project", "--managed-python", PYTHON_REQUEST])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| tr("startup.runFailed", &[("program", &uv.display()), ("error", &e)]))?;
    let path = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    if !out.status.success() || !path.is_file() {
        return Err(tr(
            "startup.pythonMissing",
            &[("request", &PYTHON_REQUEST), ("details", &String::from_utf8_lossy(&out.stderr).trim())],
        ));
    }
    Ok(path)
}

/// The Python bundled in the app's resources, if there is one.
fn bundled_python(resource_dir: &Path) -> Option<PathBuf> {
    Some(resource_dir.join("python/bin/python3")).filter(|p| p.is_file())
}

fn start_server(server_dir: &Path, data_dir: &Path) -> Result<Child, String> {
    if port_open() {
        return Err(port_in_use_message());
    }
    let python = find_python(server_dir.parent().unwrap_or(server_dir))?;
    app_log(&format!("python: {}", python.display()));
    std::fs::create_dir_all(data_dir).map_err(|e| tr("startup.createFolderFailed", &[("path", &data_dir.display()), ("error", &e)]))?;
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(data_dir.join("server.log"))
        .map_err(|e| tr("startup.logFailed", &[("error", &e)]))?;
    Command::new(&python)
        .arg("-B") // never write __pycache__ into the app bundle
        .args(["-E", "-s"]) // ignore PYTHON* variables and the user's site-packages: only the bundled standard library
        .arg(server_dir.join("app.py"))
        .args(["--port", &PORT.to_string(), "--no-browser", "--exit-with-parent", "--data-dir"])
        .arg(data_dir)
        .current_dir(server_dir)
        .stdin(Stdio::null())
        .stdout(log.try_clone().map_err(|e| e.to_string())?)
        .stderr(log)
        .spawn()
        .map_err(|e| tr("startup.startFailed", &[("program", &python.display()), ("error", &e)]))
}

// ---------- menu bar ----------

/// The language the menu bar was built in: 0 = not built yet, 1 = English, 2 = Chinese.
static MENU_LANG: AtomicU8 = AtomicU8::new(0);

fn menu_lang_code(zh: bool) -> u8 {
    if zh { 2 } else { 1 }
}

fn build_menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let zh = lang_is_zh();
    MENU_LANG.store(menu_lang_code(zh), Ordering::SeqCst);
    let t = |s: &str| text(s, zh, &[]);
    let sep = || PredefinedMenuItem::separator(app);
    let app_menu = Submenu::with_items(
        app,
        "Cratify",
        true,
        &[
            &PredefinedMenuItem::about(app, Some(&t("menu.about")), None)?,
            &sep()?,
            &MenuItem::with_id(app, "settings", t("menu.settings"), true, Some("CmdOrCtrl+,"))?,
            &sep()?,
            &PredefinedMenuItem::services(app, Some(&t("menu.services")))?,
            &sep()?,
            &PredefinedMenuItem::hide(app, Some(&t("menu.hide")))?,
            &PredefinedMenuItem::hide_others(app, Some(&t("menu.hideOthers")))?,
            &PredefinedMenuItem::show_all(app, Some(&t("menu.showAll")))?,
            &sep()?,
            &PredefinedMenuItem::quit(app, Some(&t("menu.quit")))?,
        ],
    )?;
    let edit = Submenu::with_items(
        app,
        t("menu.edit"),
        true,
        &[
            &PredefinedMenuItem::undo(app, Some(&t("menu.undo")))?,
            &PredefinedMenuItem::redo(app, Some(&t("menu.redo")))?,
            &sep()?,
            &PredefinedMenuItem::cut(app, Some(&t("menu.cut")))?,
            &PredefinedMenuItem::copy(app, Some(&t("menu.copy")))?,
            &PredefinedMenuItem::paste(app, Some(&t("menu.paste")))?,
            &PredefinedMenuItem::select_all(app, Some(&t("menu.selectAll")))?,
        ],
    )?;
    // Item ids are the page commands (window.__cratify.command in static/js/main.js).
    let view = Submenu::new(app, t("menu.view"), true)?;
    view.append(&MenuItem::with_id(app, "reload", t("menu.reload"), true, Some("CmdOrCtrl+R"))?)?;
    view.append(&sep()?)?;
    for (i, (id, label)) in VIEWS.iter().enumerate() {
        view.append(&MenuItem::with_id(app, format!("view:{id}"), t(label), true, Some(format!("CmdOrCtrl+{}", (i + 1) % 10)))?)?;
    }
    view.append(&MenuItem::with_id(app, "tab:prev", t("menu.previousTab"), true, Some("CmdOrCtrl+Shift+["))?)?;
    view.append(&MenuItem::with_id(app, "tab:next", t("menu.nextTab"), true, Some("CmdOrCtrl+Shift+]"))?)?;
    view.append(&sep()?)?;
    view.append(&PredefinedMenuItem::fullscreen(app, Some(&t("menu.fullScreen")))?)?;
    let window = Submenu::with_items(
        app,
        t("menu.window"),
        true,
        &[
            &PredefinedMenuItem::minimize(app, Some(&t("menu.minimize")))?,
            &PredefinedMenuItem::maximize(app, Some(&t("menu.zoom")))?,
            &sep()?,
            &PredefinedMenuItem::close_window(app, Some(&t("menu.closeWindow")))?,
        ],
    )?;
    Menu::with_items(app, &[&app_menu, &edit, &view, &window])
}

/// Rebuild the menu bar if the page's language is no longer the one it was built in. Switching the language saves it
/// on the server and reloads the page, so this runs when a page has loaded.
fn follow_page_language(app: &AppHandle) {
    if MENU_LANG.load(Ordering::SeqCst) == menu_lang_code(lang_is_zh()) {
        return;
    }
    match build_menu(app).and_then(|menu| app.set_menu(menu)) {
        Ok(_) => app_log("menu bar rebuilt in the page's language"),
        Err(e) => app_log(&format!("menu bar not rebuilt: {e}")),
    }
}

fn run_page_command(app: &AppHandle, id: &str) {
    if !matches!(id, "reload" | "settings" | "tab:next" | "tab:prev") && !id.starts_with("view:") {
        return;
    }
    if let Some(window) = app.get_webview_window("main") {
        // Before the page has loaded (the bundled loading page) there is no __cratify: nothing happens.
        let _ = window.eval(format!("window.__cratify?.command?.({})", js_string(id)));
    }
}

// ---------- window size and position ----------

/// Logical size and outer position of the window when it was last normal (not zoomed / full screen).
#[derive(Clone, Copy, Default)]
struct Geometry {
    width: f64,
    height: f64,
    x: f64,
    y: f64,
    maximized: bool,
}

struct WindowGeometry(Arc<Mutex<Geometry>>);

fn geometry_path() -> PathBuf {
    data_dir().join("window-state.json")
}

fn load_geometry() -> Option<Geometry> {
    parse_geometry(&std::fs::read_to_string(geometry_path()).ok()?)
}

fn parse_geometry(text: &str) -> Option<Geometry> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    let num = |k: &str| v.get(k).and_then(|n| n.as_f64());
    Some(Geometry {
        width: num("width")?,
        height: num("height")?,
        x: num("x")?,
        y: num("y")?,
        maximized: v.get("maximized").and_then(|m| m.as_bool()).unwrap_or(false),
    })
}

fn save_geometry(g: &Geometry) {
    if let Some(json) = geometry_json(g) {
        let _ = std::fs::write(geometry_path(), json);
    }
}

/// What window-state.json holds; None for a size that was never recorded (smaller than the minimum).
fn geometry_json(g: &Geometry) -> Option<String> {
    if g.width < MIN_SIZE.0 || g.height < MIN_SIZE.1 {
        return None;
    }
    Some(serde_json::json!({ "width": g.width, "height": g.height, "x": g.x, "y": g.y, "maximized": g.maximized }).to_string())
}

/// The saved title bar still lies on a connected display (a monitor may have been unplugged).
fn on_screen(app: &AppHandle, g: &Geometry) -> bool {
    let Ok(monitors) = app.available_monitors() else {
        return false;
    };
    let (px, py) = (g.x + 80.0, g.y + 12.0);
    monitors.iter().any(|m| {
        let s = m.scale_factor();
        let (mx, my) = (m.position().x as f64 / s, m.position().y as f64 / s);
        let (mw, mh) = (m.size().width as f64 / s, m.size().height as f64 / s);
        px >= mx && px < mx + mw && py >= my && py < my + mh
    })
}

fn remember_geometry(window: &WebviewWindow, geometry: &Mutex<Geometry>) {
    let (Ok(maximized), Ok(fullscreen), Ok(minimized)) = (window.is_maximized(), window.is_fullscreen(), window.is_minimized()) else {
        return;
    };
    if fullscreen || minimized {
        return;
    }
    let mut g = geometry.lock().unwrap();
    g.maximized = maximized;
    if maximized {
        return; // keep the size to return to
    }
    if let (Ok(scale), Ok(size), Ok(pos)) = (window.scale_factor(), window.inner_size(), window.outer_position()) {
        g.width = size.width as f64 / scale;
        g.height = size.height as f64 / scale;
        g.x = pos.x as f64 / scale;
        g.y = pos.y as f64 / scale;
    }
}

// ---------- Dock badge ----------

/// Number of unapplied changes in the plan (the count the Plan tab shows).
fn plan_change_count(path: &Path) -> Option<i64> {
    count_changes(&std::fs::read_to_string(path).ok()?)
}

fn count_changes(plan_json: &str) -> Option<i64> {
    let v: serde_json::Value = serde_json::from_str(plan_json).ok()?;
    Some(v.get("changes")?.as_array()?.len() as i64)
}

/// Watch plan.json (the server rewrites it on every change) and badge the Dock icon with its count.
fn watch_plan_for_badge(window: WebviewWindow, plan: PathBuf) {
    thread::spawn(move || {
        let mut seen: Option<SystemTime> = None;
        let mut shown: i64 = -1;
        loop {
            let modified = std::fs::metadata(&plan).and_then(|m| m.modified()).ok();
            if modified != seen {
                let count = if modified.is_some() { plan_change_count(&plan) } else { Some(0) };
                if let Some(n) = count {
                    seen = modified;
                    if n != shown {
                        shown = n;
                        let _ = window.set_badge_count(if n > 0 { Some(n) } else { None });
                    }
                } // unreadable for a moment: try again on the next tick
            }
            thread::sleep(Duration::from_secs(2));
        }
    });
}

/// How long quitting waits for the server to stop by itself: it first finishes an Apply in progress (STOP_WAIT in
/// serato_crates/server.py), so Serato's two databases are never cut off in the middle of a commit.
const SERVER_STOP_WAIT: Duration = Duration::from_secs(305);

/// Stop the server: ask with SIGTERM, wait until it has stopped, and only kill it if it does not stop in time.
fn stop_server(child: &mut Child) {
    let asked = Command::new("/bin/kill")
        .args(["-TERM", &child.id().to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if asked {
        let started = Instant::now();
        while started.elapsed() < SERVER_STOP_WAIT {
            if let Ok(Some(_)) = child.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        app_log("the server did not stop in time; killing it");
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn show_error(window: &WebviewWindow, message: &str) {
    let js = format!("showError({})", js_string(message));
    let _ = window.eval(js);
}

/// A JavaScript string literal for `s` (JSON), for scripts run in the page.
fn js_string(s: &str) -> String {
    serde_json::Value::String(s.to_string()).to_string()
}

fn main() {
    let app = tauri::Builder::default()
        .menu(|handle| build_menu(handle))
        .on_menu_event(|handle, event| run_page_command(handle, event.id().as_ref()))
        .setup(|app| {
            // With the port taken (e.g. the old app still open) nothing is moved or created; start_server explains.
            let port_busy = port_open();
            if !port_busy {
                if let Some(line) = migrate_from_backstage(&home(), &app.config().identifier) {
                    app_log(&line);
                }
            }
            let data_dir = data_dir();
            if !port_busy {
                let _ = std::fs::create_dir_all(&data_dir);
            }
            // Navigate to the server only after the bundled loading page has finished loading;
            // navigating earlier can be overridden by that first load.
            let loading_done = Arc::new(AtomicBool::new(false));
            let loading_flag = loading_done.clone();
            let saved = load_geometry().filter(|g| g.width >= MIN_SIZE.0 && g.height >= MIN_SIZE.1);
            let mut builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                .title("Cratify")
                .min_inner_size(MIN_SIZE.0, MIN_SIZE.1);
            builder = match saved {
                Some(g) => {
                    let b = builder.inner_size(g.width, g.height).maximized(g.maximized);
                    if on_screen(app.handle(), &g) { b.position(g.x, g.y) } else { b.center() }
                }
                None => builder.inner_size(DEFAULT_SIZE.0, DEFAULT_SIZE.1),
            };
            let window = builder
                // Let the page's own drag & drop work (moving crates in the Crates view); Tauri's native
                // file-drop handler would otherwise swallow the drop events.
                .disable_drag_drop_handler()
                .on_page_load(move |window, payload| {
                    if payload.event() == PageLoadEvent::Finished {
                        app_log(&format!("page loaded: {}", payload.url()));
                        if payload.url().scheme() != "http" {
                            let _ = window.eval(format!("setStatus({})", js_string(&tr("startup.starting", &[]))));
                            loading_flag.store(true, Ordering::SeqCst);
                        } else {
                            follow_page_language(window.app_handle());
                        }
                    }
                })
                // Plan exports (JSON / Markdown) download into ~/Downloads.
                .on_download(|webview, event| {
                    if let DownloadEvent::Finished { path: Some(path), success: true, .. } = event {
                        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        let msg = js_string(&tr("download.saved", &[("name", &name)]));
                        let _ = webview.eval(format!("window.__cratify?.toast?.({msg})"));
                    }
                    true
                })
                .build()?;

            let geometry = Arc::new(Mutex::new(saved.unwrap_or_default()));
            remember_geometry(&window, &geometry);
            {
                let (w, g) = (window.clone(), geometry.clone());
                window.on_window_event(move |event| {
                    if matches!(event, WindowEvent::Resized(_) | WindowEvent::Moved(_)) {
                        remember_geometry(&w, &g);
                    }
                });
            }
            app.manage(WindowGeometry(geometry));
            watch_plan_for_badge(window.clone(), data_dir.join("plan.json"));

            let server_dir = app.path().resource_dir()?.join("server");
            app_log(&format!("starting server from {}", server_dir.display()));
            match start_server(&server_dir, &data_dir) {
                Ok(child) => {
                    app.manage(Server(Mutex::new(Some(child))));
                    thread::spawn(move || {
                        let started = Instant::now();
                        while !(port_open() && loading_done.load(Ordering::SeqCst)) {
                            if started.elapsed() > Duration::from_secs(20) {
                                app_log("timed out waiting for the server / loading page");
                                let log = data_dir.join("server.log");
                                show_error(&window, &tr("startup.timeout", &[("path", &log.display())]));
                                return;
                            }
                            thread::sleep(Duration::from_millis(100));
                        }
                        let url = Url::parse(&format!("http://127.0.0.1:{PORT}/")).expect("valid url");
                        app_log(&format!("server ready after {:?}, navigating", started.elapsed()));
                        if let Err(e) = window.navigate(url) {
                            app_log(&format!("navigate failed: {e}"));
                            show_error(&window, &tr("startup.openFailed", &[("error", &e)]));
                        }
                    });
                }
                Err(message) => {
                    app_log(&format!("server did not start: {message}"));
                    app.manage(Server(Mutex::new(None)));
                    let w = window.clone();
                    // Wait a moment so the loading page has defined showError().
                    thread::spawn(move || {
                        thread::sleep(Duration::from_millis(400));
                        show_error(&w, &message);
                    });
                }
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to build Cratify");

    app.run(|handle, event| {
        if let RunEvent::Exit = event {
            if let Some(geometry) = handle.try_state::<WindowGeometry>() {
                save_geometry(&geometry.0.lock().unwrap());
            }
            if let Some(server) = handle.try_state::<Server>() {
                if let Some(mut child) = server.0.lock().unwrap().take() {
                    stop_server(&mut child);
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh, empty folder under the system temp folder (removed by the test that uses it).
    fn temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("cratify-test-{name}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn both_text_tables_are_embedded_with_the_same_keys() {
        let (en, zh) = (text_table(false), text_table(true));
        assert!(en.len() > 800, "en.json did not parse: {} keys", en.len());
        let mut en_keys: Vec<_> = en.keys().collect();
        let mut zh_keys: Vec<_> = zh.keys().collect();
        en_keys.sort();
        zh_keys.sort();
        assert_eq!(en_keys, zh_keys);
    }

    #[test]
    fn every_key_this_app_uses_has_text_in_both_languages() {
        let all = include_str!("main.rs");
        let source = &all[..all.find("#[cfg(test)]").unwrap()]; // the app's code, not these tests
        let mut used: Vec<&str> = VIEWS.iter().map(|(_, key)| *key).collect();
        for (i, _) in source.match_indices("(\"") {
            // calls of tr("…") and of the menu's t("…")
            let start = source[..i].rfind(|c: char| !(c.is_alphanumeric() || c == '_')).map_or(0, |p| p + 1);
            if matches!(&source[start..i], "tr" | "t") {
                let rest = &source[i + 2..];
                used.push(&rest[..rest.find('"').unwrap()]);
            }
        }
        assert!(used.len() > 30, "found only {} keys", used.len());
        for key in used {
            for zh in [false, true] {
                assert!(text_table(zh).contains_key(key), "{key} is missing (zh: {zh})");
            }
        }
    }

    #[test]
    fn text_fills_placeholders_in_the_chosen_language() {
        assert_eq!(text("menu.quit", false, &[]), "Quit Cratify");
        assert_eq!(text("menu.quit", true, &[]), "結束 Cratify");
        assert_eq!(text("download.saved", false, &[("name", &"plan.md")]), "Saved to Downloads: plan.md");
        assert_eq!(text("startup.portInUse", true, &[("port", &PORT)]), text_table(true)["startup.portInUse"].as_str().unwrap().replace("{port}", "47615"));
    }

    #[test]
    fn counted_texts_give_their_other_form_and_unknown_keys_show_as_is() {
        assert_eq!(text("plan.actionCount", false, &[("n", &3)]), "3 actions");
        assert_eq!(text("no.such.key", true, &[]), "no.such.key");
    }

    #[test]
    fn the_language_chosen_in_the_page_wins() {
        assert_eq!(chinese_chosen(Some(r#"{"lang": "zh", "musicFolders": []}"#)), Some(true));
        assert_eq!(chinese_chosen(Some(r#"{"lang":"en"}"#)), Some(false));
        // Not chosen yet, or unreadable: follow the Mac.
        assert_eq!(chinese_chosen(Some(r#"{"musicFolders": ["/Music"]}"#)), None);
        assert_eq!(chinese_chosen(Some(r#"{"lang": "fr"}"#)), None);
        assert_eq!(chinese_chosen(Some("not json")), None);
        assert_eq!(chinese_chosen(None), None);
        // A "lang" inside another value is not the setting (the old text search would have found it).
        assert_eq!(chinese_chosen(Some(r#"{"musicFolders": ["/lang/zh"], "note": "\"lang\": \"zh\""}"#)), None);
    }

    #[test]
    fn the_macs_first_language_decides_until_one_is_chosen() {
        assert!(first_language_is_chinese("(\n    \"zh-Hant-TW\",\n    \"en-TW\"\n)\n"));
        assert!(first_language_is_chinese("(\n    \"zh-Hans-CN\"\n)"));
        assert!(!first_language_is_chinese("(\n    \"en-TW\",\n    \"zh-Hant-TW\"\n)\n"));
        assert!(first_language_is_chinese("(\n    zh-Hant\n)")); // bare tags have no quotes
        assert!(!first_language_is_chinese(""));
    }

    #[test]
    fn a_taken_port_is_explained_by_who_holds_it() {
        assert_eq!(port_in_use_key(Some("Backstage/0.9 Python/3.14.0")), "startup.backstageRunning");
        assert_eq!(port_in_use_key(Some("Cratify/0.1.1 Python/3.14.7")), "startup.alreadyRunning");
        assert_eq!(port_in_use_key(Some("nginx/1.25")), "startup.portInUse");
        assert_eq!(port_in_use_key(None), "startup.portInUse");
    }

    #[test]
    fn quitting_waits_for_the_server_to_finish_instead_of_killing_it() {
        // A stand-in server: on SIGTERM it finishes its "apply" (0.5 s) and only then exits 0.
        let dir = temp_dir("stop");
        let done = dir.join("done");
        let script = format!("trap 'sleep 0.5; touch \"{}\"; exit 0' TERM; while true; do sleep 0.05; done", done.display());
        let mut child = Command::new("/bin/sh").args(["-c", &script]).spawn().unwrap();
        thread::sleep(Duration::from_millis(200)); // the trap is set
        let started = Instant::now();
        stop_server(&mut child);
        assert!(done.exists(), "the work finished before the process went away");
        assert!(started.elapsed() >= Duration::from_millis(400));
        assert_eq!(child.try_wait().unwrap().and_then(|s| s.code()), Some(0)); // it exited by itself, not killed
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_bundled_python_is_used_when_present() {
        let dir = temp_dir("python");
        assert_eq!(bundled_python(&dir), None);
        std::fs::create_dir_all(dir.join("python/bin")).unwrap();
        std::fs::write(dir.join("python/bin/python3"), "").unwrap();
        assert_eq!(bundled_python(&dir), Some(dir.join("python/bin/python3")));
        assert_eq!(find_python(&dir), Ok(dir.join("python/bin/python3")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn window_geometry_round_trips_and_small_sizes_are_not_kept() {
        let g = Geometry { width: 1440.0, height: 900.0, x: 20.0, y: 40.0, maximized: true };
        let back = parse_geometry(&geometry_json(&g).unwrap()).unwrap();
        assert_eq!((back.width, back.height, back.x, back.y, back.maximized), (1440.0, 900.0, 20.0, 40.0, true));
        assert_eq!(geometry_json(&Geometry { width: 300.0, height: 200.0, ..g }), None);
        assert!(parse_geometry(r#"{"width": 1200}"#).is_none());
        let old = parse_geometry(r#"{"width": 1200, "height": 800, "x": 0, "y": 0}"#).unwrap(); // from before "maximized"
        assert!(!old.maximized);
    }

    #[test]
    fn the_dock_badge_counts_the_plans_changes() {
        assert_eq!(count_changes(r#"{"version": 1, "changes": [{"id": "a"}, {"id": "b"}], "rev": 7}"#), Some(2));
        assert_eq!(count_changes(r#"{"version": 1, "changes": []}"#), Some(0));
        assert_eq!(count_changes(r#"{"changes": "#), None); // half written: try again later
    }

    #[test]
    fn messages_reach_the_page_as_string_literals() {
        let message = "Line 1\nQuote \" backslash \\ tab\t 中文 \u{1}";
        let literal = js_string(message);
        assert_eq!(serde_json::from_str::<String>(&literal).unwrap(), message);
        assert!(!literal.contains('\n'));
    }

    #[test]
    fn backstage_data_is_moved_once() {
        let home = temp_dir("home");
        let old = home.join("Library/Application Support/Backstage");
        let new = home.join("Library/Application Support/Cratify");
        let old_webkit = home.join("Library/WebKit/local.cratedesk.app/WebsiteData");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("plan.json"), "{}").unwrap();
        std::fs::create_dir_all(&old_webkit).unwrap();
        std::fs::write(old_webkit.join("localstorage.sqlite3"), "x").unwrap();

        assert!(migrate_from_backstage(&home, "dev.xueyuan.cratify").is_some());
        assert!(!old.exists());
        assert_eq!(std::fs::read_to_string(new.join("plan.json")).unwrap(), "{}");
        assert!(home.join("Library/WebKit/dev.xueyuan.cratify/WebsiteData/localstorage.sqlite3").is_file());

        // Once Cratify has its folder, an old one that reappears is left alone.
        std::fs::create_dir_all(&old).unwrap();
        assert!(migrate_from_backstage(&home, "dev.xueyuan.cratify").is_none());
        assert!(old.exists());
        std::fs::remove_dir_all(home).unwrap();
    }
}
