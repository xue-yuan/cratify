//! The local Python server (app.py) that reads and writes Serato: started on launch on a fixed port,
//! stopped when the app quits. The bundled
//! Python when there is one, else a uv-managed interpreter (never the system one); asked to stop with
//! SIGTERM so an Apply in progress finishes, killed only if it does not stop in time.
//!
//! For development, CRATIFY_PORT picks another port and CRATIFY_ATTACH=1 uses a server that is
//! already running there (the sandbox copy) instead of starting one.

use crate::i18n::tr;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const DEFAULT_PORT: u16 = 47615;
const UV_PATHS: [&str; 2] = ["/opt/homebrew/bin/uv", "/usr/local/bin/uv"];
const UV_HOME_PATHS: [&str; 2] = [".local/bin/uv", ".cargo/bin/uv"];
const PYTHON_REQUEST: &str = ">=3.12";
/// How long quitting waits for the server to stop by itself: it first finishes an Apply in progress
/// (STOP_WAIT in serato_crates/server.py), so Serato's databases are never cut off mid-commit.
pub const STOP_WAIT: Duration = Duration::from_secs(305);

static CHILD: Mutex<Option<Child>> = Mutex::new(None);

pub fn port() -> u16 {
    std::env::var("CRATIFY_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(DEFAULT_PORT)
}

fn attach() -> bool {
    std::env::var("CRATIFY_ATTACH").is_ok_and(|v| v == "1")
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

/// The data folder (CRATIFY_DATA_DIR for development: the sandbox copy).
pub fn data_dir() -> PathBuf {
    match std::env::var_os("CRATIFY_DATA_DIR") {
        Some(d) => PathBuf::from(d),
        None => home().join("Library/Application Support/Cratify"),
    }
}

/// Appends a line to app.log in the data folder (the server writes server.log).
pub fn app_log(message: &str) {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(data_dir().join("app.log")) {
        let _ = writeln!(f, "{secs} {message}");
    }
}

pub fn port_open() -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port()));
    TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok()
}

/// The Server header of whatever answers on the app's port, e.g. "Cratify/0.1.8 Python/3.14.7".
fn port_owner() -> Option<String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port()));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(300)).ok()?;
    stream.set_read_timeout(Some(Duration::from_millis(800))).ok()?;
    stream.write_all(format!("HEAD / HTTP/1.0\r\nHost: 127.0.0.1:{}\r\n\r\n", port()).as_bytes()).ok()?;
    let mut reply = Vec::new();
    let _ = stream.take(4096).read_to_end(&mut reply);
    String::from_utf8_lossy(&reply).lines().find_map(|line| line.strip_prefix("Server: ").map(|v| v.trim().to_string()))
}

fn port_in_use_message() -> String {
    let key = match port_owner().as_deref() {
        Some(s) if s.starts_with("Backstage/") => "startup.backstageRunning",
        Some(s) if s.starts_with("Cratify/") => "startup.alreadyRunning",
        _ => "startup.portInUse",
    };
    tr(key, &[("port", &port())])
}

fn find_uv() -> Option<PathBuf> {
    let home = home();
    UV_PATHS.iter().map(PathBuf::from).chain(UV_HOME_PATHS.iter().map(|p| home.join(p))).find(|p| p.is_file())
}

/// Where app.py and serato_crates/ are: the app's Resources/server in a bundle, else the repo.
fn server_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("CRATIFY_SERVER_DIR") {
        return PathBuf::from(dir);
    }
    if let Some(resources) = resources_dir()
        && resources.join("server/app.py").is_file()
    {
        return resources.join("server");
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

/// Contents/Resources when running from an app bundle.
fn resources_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let contents = exe.parent()?.parent()?;
    Some(contents.join("Resources")).filter(|p| p.is_dir())
}

/// The Python bundled in the app (Resources/python), or a uv-managed interpreter.
fn find_python() -> Result<PathBuf, String> {
    if let Some(bundled) = resources_dir().map(|r| r.join("python/bin/python3")).filter(|p| p.is_file()) {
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
        return Err(tr("startup.pythonMissing", &[("request", &PYTHON_REQUEST), ("details", &String::from_utf8_lossy(&out.stderr).trim())]));
    }
    Ok(path)
}

/// Starts the server (or, with CRATIFY_ATTACH=1, checks one is there). The window opens either way
/// and shows the error, if any.
pub fn start() -> Result<(), String> {
    if attach() {
        return Ok(());
    }
    if port_open() {
        return Err(port_in_use_message());
    }
    let data = data_dir();
    std::fs::create_dir_all(&data).map_err(|e| tr("startup.createFolderFailed", &[("path", &data.display()), ("error", &e)]))?;
    let python = find_python()?;
    let dir = server_dir();
    app_log(&format!("python: {}; server: {}", python.display(), dir.display()));
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(data.join("server.log"))
        .map_err(|e| tr("startup.logFailed", &[("error", &e)]))?;
    let child = Command::new(&python)
        .arg("-B") // never write __pycache__ into the app bundle
        .args(["-E", "-s"]) // only the bundled standard library: no PYTHON* variables, no user site-packages
        .arg(dir.join("app.py"))
        .args(["--port", &port().to_string(), "--no-browser", "--exit-with-parent", "--data-dir"])
        .arg(&data)
        .current_dir(&dir)
        .stdin(Stdio::null())
        .stdout(log.try_clone().map_err(|e| e.to_string())?)
        .stderr(log)
        .spawn()
        .map_err(|e| tr("startup.startFailed", &[("program", &python.display()), ("error", &e)]))?;
    *CHILD.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);
    Ok(())
}

/// Whether the server started by `start` has exited (it failed to start).
pub fn exited() -> Option<String> {
    let mut guard = CHILD.lock().unwrap_or_else(|e| e.into_inner());
    let child = guard.as_mut()?;
    match child.try_wait() {
        Ok(Some(status)) => Some(format!("{status}")),
        _ => None,
    }
}

/// Stops the server: SIGTERM, wait until it has stopped, kill it only if it does not in time.
pub fn stop() {
    let Some(mut child) = CHILD.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
    let asked = Command::new("/bin/kill")
        .args(["-TERM", &child.id().to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if asked {
        let started = Instant::now();
        while started.elapsed() < STOP_WAIT {
            if let Ok(Some(_)) = child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        app_log("the server did not stop in time; killing it");
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Is `path` inside the server folder (for messages)?
#[allow(dead_code)]
pub fn is_server_file(path: &Path) -> bool {
    path.starts_with(server_dir())
}
