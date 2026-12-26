//! The translation files (static/locales/en.json, zh-Hant.json) match the code that uses them, from
//! tests/test_translations.py (tools/check_i18n.py): both have the same keys, forms and placeholders,
//! every key the app asks for (t, tr, trn) exists, and no key is left unused. While the web front end
//! (static/js) and the Python server (serato_crates/, app.py) are still in the repository, the keys
//! they name count as used too; their own calls are checked by tools/check_i18n.py.

use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

fn table(name: &str) -> Map<String, Value> {
    serde_json::from_slice(&std::fs::read(root().join("static/locales").join(name)).unwrap()).unwrap()
}

/// The {name} placeholders of a text (or of each form of a counted one).
fn placeholders(v: &Value) -> BTreeSet<String> {
    let texts: Vec<&str> = match v {
        Value::Object(forms) => forms.values().filter_map(Value::as_str).collect(),
        other => other.as_str().into_iter().collect(),
    };
    let mut out = BTreeSet::new();
    for t in texts {
        let b = t.as_bytes();
        for (i, _) in t.match_indices('{') {
            let n = b[i + 1..].iter().take_while(|c| c.is_ascii_alphanumeric() || **c == b'_').count();
            if n > 0 && b.get(i + 1 + n) == Some(&b'}') {
                out.insert(t[i + 1..i + 1 + n].to_string());
            }
        }
    }
    out
}

/// Key-shaped string literals ("area.name", "applyError.name") with their offset:
/// `[a-z][A-Za-z0-9]*\.[A-Za-z0-9]+` between matching quotes (any of " ' `). (tools/check_i18n.py
/// took only lowercase areas in the app and counted the others through the Python server's calls.)
fn keys_in(src: &str, quotes: &[u8]) -> Vec<(usize, String)> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    for (i, &q) in b.iter().enumerate() {
        if !quotes.contains(&q) {
            continue;
        }
        let area = b[i + 1..].iter().take_while(|c| c.is_ascii_alphanumeric()).count();
        if area == 0 || !b[i + 1].is_ascii_lowercase() || b.get(i + 1 + area) != Some(&b'.') {
            continue;
        }
        let start = i + 2 + area;
        let name = b[start..].iter().take_while(|c| c.is_ascii_alphanumeric()).count();
        if name > 0 && b.get(start + name) == Some(&q) {
            out.push((i, src[i + 1..start + name].to_string()));
        }
    }
    out
}

/// The app's functions that take a key.
const RUST_CALLS: [&str; 3] = ["t", "tr", "trn"];
/// The Guide's (assets/guide.mjs): a label, a quoted Chinese one, a quoted English one.
const GUIDE_CALLS: [&str; 3] = ["_", "q", "qe"];

/// The function of `names` a key literal at `at` is passed to as its first argument, or (trn)
/// after one argument: `t("k")`, `tr("k", …)`, `trn(n, "k", …)`.
fn called_with<'a>(src: &'a str, at: usize, names: &[&str]) -> Option<&'a str> {
    let before = src[..at].trim_end();
    let open = if let Some(b) = before.strip_suffix('(') {
        b
    } else {
        let b = before.strip_suffix(',')?;
        let arg = b.rfind(['(', ')', ','])?;
        if !b[arg + 1..].trim().is_empty() && &b[arg..=arg] == "(" { &b[..arg] } else { return None }
    };
    let name_len = open.bytes().rev().take_while(|c| c.is_ascii_alphanumeric() || *c == b'_').count();
    let name = &open[open.len() - name_len..];
    names.contains(&name).then_some(name)
}

fn files(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            if p.file_name().is_some_and(|n| n != "locales") {
                files(&p, ext, out);
            }
        } else if p.extension().is_some_and(|x| x == ext) {
            out.push(p);
        }
    }
}

#[test]
fn translations_are_consistent() {
    let (en, zh) = (table("en.json"), table("zh-Hant.json"));
    let mut problems = Vec::new();
    for key in en.keys().filter(|k| !zh.contains_key(*k)) {
        problems.push(format!("locales: {key} has no Chinese text"));
    }
    for key in zh.keys().filter(|k| !en.contains_key(*k)) {
        problems.push(format!("locales: {key} has no English text"));
    }
    for (key, e) in en.iter().filter(|(k, _)| zh.contains_key(*k)) {
        let z = &zh[key];
        if let Value::Object(forms) = e
            && (forms.keys().any(|f| f != "one" && f != "other") || !forms.contains_key("other"))
        {
            problems.push(format!("locales: {key} must have the forms one and other"));
        }
        let extra: Vec<String> = placeholders(z).difference(&placeholders(e)).cloned().collect();
        if !extra.is_empty() {
            problems.push(format!("locales: {key} uses placeholders the English text does not have: {extra:?}"));
        }
        let other = e.get("other").unwrap_or(e);
        let missing: Vec<String> = placeholders(other).difference(&placeholders(z)).cloned().collect();
        if !missing.is_empty() {
            problems.push(format!("locales: {key} misses placeholders in Chinese: {missing:?}"));
        }
    }
    // The app: every key it asks for exists, counted ones with their forms.
    let root = root();
    let mut used = BTreeSet::new();
    let mut rust = Vec::new();
    files(&root.join("src-rune/src"), "rs", &mut rust);
    rust.sort();
    for path in &rust {
        // comments (doc examples such as tr("area.name", ..)) are not uses
        let src: String = std::fs::read_to_string(path).unwrap().lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
        let rel = path.strip_prefix(&root).unwrap().display();
        for (at, key) in keys_in(&src, b"\"") {
            match called_with(&src, at, &RUST_CALLS) {
                Some(_) if !en.contains_key(&key) => problems.push(format!("Rune app: {rel} uses unknown key {key:?}")),
                Some("trn") if !en[&key].is_object() => problems.push(format!("Rune app: {rel} counts {key}, which has no one/other forms")),
                _ => {}
            }
            used.insert(key);
        }
    }
    // The Guide's text, which names buttons and views by their labels.
    let guide = std::fs::read_to_string(root.join("src-rune/assets/guide.mjs")).unwrap();
    for (at, key) in keys_in(&guide, b"'\"`") {
        if called_with(&guide, at, &GUIDE_CALLS).is_some() && !en.contains_key(&key) {
            problems.push(format!("Guide: src-rune/assets/guide.mjs uses unknown key {key:?}"));
        }
        used.insert(key);
    }
    // The web front end and the Python server, while they are still here.
    let mut others = Vec::new();
    files(&root.join("static/js"), "js", &mut others);
    files(&root.join("serato_crates"), "py", &mut others);
    others.push(root.join("app.py"));
    for path in others.iter().filter(|p| p.exists()) {
        used.extend(keys_in(&std::fs::read_to_string(path).unwrap(), b"\"'`").into_iter().map(|(_, k)| k));
    }
    for key in en.keys().filter(|k| !used.contains(*k)) {
        problems.push(format!("locales: {key} is not used"));
    }
    assert!(problems.is_empty(), "{} problem(s):\n{}", problems.len(), problems.join("\n"));
}

#[test]
fn the_checks_helpers() {
    assert_eq!(placeholders(&serde_json::json!({"one": "{n} song", "other": "{n} songs in {crate}"})), ["crate", "n"].map(String::from).into());
    let src = r#"let a = tr("check.missing", &[]); trn(n, "check.gridsPassed", &[]); x("tab.plan"); t( "tab.sort" ); f(a, "tab.x"); "a.mp3"; tr("applyError.database", &[])"#;
    let found: Vec<(Option<&str>, String)> = keys_in(src, b"\"").into_iter().map(|(at, k)| (called_with(src, at, &RUST_CALLS), k)).collect();
    assert_eq!(found, vec![
        (Some("tr"), "check.missing".into()),
        (Some("trn"), "check.gridsPassed".into()),
        (None, "tab.plan".into()),
        (Some("t"), "tab.sort".into()),
        (None, "tab.x".into()),
        (None, "a.mp3".into()),
        (Some("tr"), "applyError.database".into()),
    ]);
    let guide = "`In ${q('tab.sort')}:` + qe('tab.cleanup') + _('common.undo') + seq('tab.x') + 'a.mp3'";
    let found: Vec<(Option<&str>, String)> = keys_in(guide, b"'\"`").into_iter().map(|(at, k)| (called_with(guide, at, &GUIDE_CALLS), k)).collect();
    assert_eq!(found, vec![
        (Some("q"), "tab.sort".into()),
        (Some("qe"), "tab.cleanup".into()),
        (Some("_"), "common.undo".into()),
        (None, "tab.x".into()),
        (None, "a.mp3".into()),
    ]);
}
