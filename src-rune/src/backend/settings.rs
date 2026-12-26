//! settings.json in the data folder: the interface language ("lang"), the music folders
//! ("musicFolders") and the chosen ffmpeg ("ffmpegPath").

use super::json;
use serde_json::{Map, Value};
use std::path::Path;
use std::sync::Mutex;

static LOCK: Mutex<()> = Mutex::new(());

/// The settings, or an empty map when the file is missing or unreadable.
pub fn read(data_dir: &Path) -> Map<String, Value> {
    match json::read(&data_dir.join("settings.json")) {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

/// Sets some keys and keeps the others (written atomically).
pub fn update(data_dir: &Path, values: &[(&str, Value)]) -> std::io::Result<()> {
    let _held = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut settings = read(data_dir);
    for (k, v) in values {
        settings.insert((*k).to_string(), v.clone());
    }
    json::write_atomic(&data_dir.join("settings.json"), &json::dumps(&Value::Object(settings), 2))
}

/// The saved language ("en" or "zh"), or None when it was never chosen.
pub fn saved_lang(data_dir: &Path) -> Option<&'static str> {
    match read(data_dir).get("lang").and_then(Value::as_str) {
        Some("en") => Some("en"),
        Some("zh") => Some("zh"),
        _ => None,
    }
}
