//! Interface text, from the same tables as the web front end and the server
//! (static/locales/en.json and zh-Hant.json): `tr("area.name", args)` and counted `trn(n, ..)`.
//! A counted English entry is { one, other }; {name} placeholders are filled from the arguments.
//! The language is the one chosen in the app (saved by the server in settings.json), else the Mac's
//! first preferred language, and can be switched while the app runs.

use serde_json::{Map, Value};
use std::fmt::Display;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

const EN_JSON: &str = include_str!("../../static/locales/en.json");
const ZH_JSON: &str = include_str!("../../static/locales/zh-Hant.json");

static ZH: AtomicBool = AtomicBool::new(false);

fn table(zh: bool) -> &'static Map<String, Value> {
    static EN: OnceLock<Map<String, Value>> = OnceLock::new();
    static ZHT: OnceLock<Map<String, Value>> = OnceLock::new();
    let (cell, json) = if zh { (&ZHT, ZH_JSON) } else { (&EN, EN_JSON) };
    cell.get_or_init(|| serde_json::from_str(json).unwrap_or_default())
}

#[cfg(test)]
thread_local! {
    /// Tests run in parallel: each sets its own language.
    static TEST_ZH: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

pub fn is_zh() -> bool {
    #[cfg(test)]
    if let Some(zh) = TEST_ZH.with(std::cell::Cell::get) {
        return zh;
    }
    ZH.load(Ordering::Relaxed)
}

pub fn set_zh(zh: bool) {
    #[cfg(test)]
    TEST_ZH.with(|c| c.set(Some(zh)));
    ZH.store(zh, Ordering::Relaxed);
}

/// Picks the language at launch: settings.json's choice, else the Mac's.
pub fn init() {
    let saved = std::fs::read_to_string(crate::server::data_dir().join("settings.json")).ok();
    set_zh(chinese_chosen(saved.as_deref()).unwrap_or_else(mac_prefers_chinese));
}

fn chinese_chosen(settings: Option<&str>) -> Option<bool> {
    let v: Value = serde_json::from_str(settings?).ok()?;
    match v.get("lang")?.as_str()? {
        "zh" => Some(true),
        "en" => Some(false),
        _ => None,
    }
}

fn mac_prefers_chinese() -> bool {
    Command::new("defaults")
        .args(["read", "-g", "AppleLanguages"])
        .stdin(Stdio::null())
        .output()
        .map(|out| {
            let s = String::from_utf8_lossy(&out.stdout).to_string();
            let first = s.trim_start_matches(|c: char| c == '(' || c.is_whitespace()).trim_start_matches('"');
            first.to_ascii_lowercase().starts_with("zh")
        })
        .unwrap_or(false)
}

fn entry(key: &str) -> Option<&'static Value> {
    let zh = is_zh();
    if zh && let Some(v) = table(true).get(key) {
        return Some(v);
    }
    table(false).get(key)
}

/// Whether `key` is a known text.
pub fn has(key: &str) -> bool {
    table(false).contains_key(key)
}

fn fill(mut text: String, args: &[(&str, &dyn Display)]) -> String {
    for (name, value) in args {
        let pat = format!("{{{name}}}");
        if text.contains(&pat) {
            text = text.replace(&pat, &value.to_string());
        }
    }
    text
}

/// The text for `key` with {placeholders} filled in; a counted entry gives its "other" form; an
/// unknown key is shown as is, so a gap is visible.
pub fn tr(key: &str, args: &[(&str, &dyn Display)]) -> String {
    let text = match entry(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Object(forms)) => forms.get("other").and_then(Value::as_str).unwrap_or(key).to_string(),
        _ => key.to_string(),
    };
    fill(text, args)
}

/// `tr` without placeholders.
pub fn t(key: &str) -> String {
    tr(key, &[])
}

/// Count-aware text: the entry's "one" or "other" form, {n} filled with the grouped number.
pub fn trn(n: i64, key: &str, args: &[(&str, &dyn Display)]) -> String {
    let text = match entry(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Object(forms)) => {
            let form = if n == 1 && !is_zh() { "one" } else { "other" };
            forms.get(form).or_else(|| forms.get("other")).and_then(Value::as_str).unwrap_or(key).to_string()
        }
        _ => key.to_string(),
    };
    let grouped = group(n);
    let mut all: Vec<(&str, &dyn Display)> = args.to_vec();
    all.push(("n", &grouped));
    fill(text, &all)
}

/// 4645 → "4,645".
pub fn group(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    if n < 0 {
        out.push('-');
    }
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod check_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_counts_and_fallbacks() {
        set_zh(false);
        assert_eq!(group(4645), "4,645");
        assert_eq!(group(-1200), "-1,200");
        assert_eq!(t("no.such.key"), "no.such.key");
        assert!(!t("tab.overview").is_empty());
        set_zh(true);
        assert_ne!(t("tab.overview"), "tab.overview");
    }
}
