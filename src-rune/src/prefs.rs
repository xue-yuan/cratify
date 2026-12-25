//! Interface settings kept between launches (the web version keeps them in localStorage): the open
//! view, each tab's last view, the waveform's zoom. A small JSON file in the data folder.

use serde_json::{Map, Value};
use std::path::PathBuf;

pub struct Prefs {
    values: Map<String, Value>,
}

fn path() -> PathBuf {
    crate::server::data_dir().join("native-prefs.json")
}

impl Prefs {
    pub fn load() -> Prefs {
        let values = std::fs::read_to_string(path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        Prefs { values }
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.values.get(key)
    }

    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.values.get(key)?.as_str()
    }

    pub fn get_f64(&self, key: &str) -> Option<f64> {
        self.values.get(key)?.as_f64()
    }

    pub fn get_bool(&self, key: &str) -> Option<bool> {
        self.values.get(key)?.as_bool()
    }

    pub fn set(&mut self, key: &str, value: Value) {
        if self.values.get(key) == Some(&value) {
            return;
        }
        self.values.insert(key.to_string(), value);
        self.save();
    }

    pub fn set_str(&mut self, key: &str, value: &str) {
        self.set(key, Value::String(value.to_string()));
    }

    fn save(&self) {
        // A tiny file written on a change (a click), not every frame.
        let _ = std::fs::write(path(), Value::Object(self.values.clone()).to_string());
    }
}
