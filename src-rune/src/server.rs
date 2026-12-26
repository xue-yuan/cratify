//! The app's backend: reading and writing Serato, the data folder, the music files (backend/). It
//! runs inside the app; quitting waits for an Apply in progress, so Serato's databases are never cut
//! off in the middle of a commit. Only one copy of the app uses a data folder at a time.
//!
//! For development, CRATIFY_DATA_DIR picks another data folder (a copy, for testing), and
//! CRATIFY_ATTACH=1 sends the requests to a Python server already running on CRATIFY_PORT instead
//! (serato_crates/, `uv run app.py --port …`), to compare the two.

use crate::backend::Backend;
use crate::i18n::tr;
use std::fs::OpenOptions;
use std::io::Write;
use std::net::{SocketAddr, TcpStream};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const DEFAULT_PORT: u16 = 47615;
/// How long quitting waits for an Apply in progress.
pub const STOP_WAIT: Duration = Duration::from_secs(300);

static BACKEND: OnceLock<Backend> = OnceLock::new();
/// The data folder's lock, held while the app runs.
static LOCK: Mutex<Option<std::fs::File>> = Mutex::new(None);

pub fn port() -> u16 {
    std::env::var("CRATIFY_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(DEFAULT_PORT)
}

/// Requests go to a Python server on CRATIFY_PORT (development only).
pub fn attach() -> bool {
    std::env::var("CRATIFY_ATTACH").is_ok_and(|v| v == "1")
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

fn default_data_dir() -> PathBuf {
    home().join("Library/Application Support/Cratify")
}

/// The data folder (CRATIFY_DATA_DIR for development: the sandbox copy).
pub fn data_dir() -> PathBuf {
    match std::env::var_os("CRATIFY_DATA_DIR") {
        Some(d) => PathBuf::from(d),
        None => default_data_dir(),
    }
}

/// The backend, made on first use.
pub fn backend() -> &'static Backend {
    BACKEND.get_or_init(|| Backend::new(data_dir()))
}

/// Appends a line to app.log in the data folder.
pub fn app_log(message: &str) {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(data_dir().join("app.log")) {
        let _ = writeln!(f, "{secs} {message}");
    }
}

/// Whether the attached Python server answers (CRATIFY_ATTACH=1).
pub fn port_open() -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port()));
    TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok()
}

/// Until 2026-11-28 the app was called Backstage: its folders are moved over once (renamed, not
/// copied). Only for the real data folder, never a test one.
pub fn migrate_from_backstage() {
    if std::env::var_os("CRATIFY_DATA_DIR").is_some() {
        return;
    }
    let (data, old_data) = (default_data_dir(), home().join("Library/Application Support/Backstage"));
    if !data.exists() && old_data.is_dir() {
        let _ = std::fs::rename(&old_data, &data);
    }
    let (backups, old_backups) = (crate::backend::backups_dir(), home().join("Backstage Backups"));
    if !backups.exists() && old_backups.is_dir() && std::fs::rename(&old_backups, &backups).is_ok() {
        let old_serato = backups.join("Serato 資料庫");
        let serato = crate::backend::serato_backups();
        if old_serato.is_dir() && !serato.exists() {
            let _ = std::fs::rename(old_serato, serato);
        }
    }
}

unsafe extern "C" {
    fn flock(fd: std::ffi::c_int, operation: std::ffi::c_int) -> std::ffi::c_int;
}

/// Gets the data folder ready (and locked for this copy of the app) and starts the backend. The
/// window opens either way and shows the error, if any.
pub fn start() -> Result<(), String> {
    if attach() {
        return Ok(());
    }
    let data = data_dir();
    std::fs::create_dir_all(&data).map_err(|e| tr("startup.createFolderFailed", &[("path", &data.display()), ("error", &e)]))?;
    let file = OpenOptions::new().create(true).truncate(false).write(true).open(data.join(".cratify.lock")).map_err(|e| tr("startup.createFolderFailed", &[("path", &data.display()), ("error", &e)]))?;
    // SAFETY: the descriptor belongs to `file`, which stays open (and locked) until the app quits.
    if unsafe { flock(file.as_raw_fd(), 2 | 4) } != 0 {
        // LOCK_EX | LOCK_NB taken: another copy of Cratify uses this data folder
        return Err(tr("startup.alreadyRunning", &[]));
    }
    *LOCK.lock().unwrap_or_else(|e| e.into_inner()) = Some(file);
    backend();
    Ok(())
}

/// Before quitting: waits until nothing is being written to Serato (at most STOP_WAIT).
pub fn stop() {
    if attach() {
        return;
    }
    if let Some(b) = BACKEND.get()
        && !b.wait_idle(STOP_WAIT)
    {
        app_log("an apply was still writing when the app quit");
    }
}
