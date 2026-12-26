//! The folders that hold the DJ music.
//!
//! The Folders view scans them, and finding missing files searches them plus ~/Music. They are saved
//! in settings.json ("musicFolders") once the user confirms them; until then a suggestion worked out
//! from where the songs in the Serato library are is used.

use super::{Fail, proc, settings};
use crate::i18n::tr;
use indexmap::IndexMap;
use serde_json::{Value, json};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

const KEY: &str = "musicFolders";
const MAX_FOLDERS: usize = 10;

/// The confirmed folders, or None when the user has not chosen yet.
pub fn saved(data_dir: &Path) -> Option<Vec<PathBuf>> {
    let value = settings::read(data_dir).get(KEY)?.as_array()?.clone();
    Some(value.iter().filter_map(Value::as_str).filter(|p| !p.is_empty()).map(PathBuf::from).collect())
}

pub fn save(data_dir: &Path, folders: &[PathBuf]) -> Result<(), Fail> {
    let list: Vec<Value> = folders.iter().map(|p| json!(p.to_string_lossy())).collect();
    settings::update(data_dir, &[(KEY, Value::Array(list))]).map_err(|e| Fail::Os(e.to_string()))
}

fn home() -> PathBuf {
    crate::server::home()
}

/// os.path.normpath for an absolute or relative path.
pub fn normpath(p: &str) -> String {
    let abs = p.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in p.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|l| *l != "..") {
                    parts.pop();
                } else if !abs {
                    parts.push("..");
                }
            }
            x => parts.push(x),
        }
    }
    let body = parts.join("/");
    // POSIX keeps exactly two leading slashes; three or more become one.
    let lead = if !abs {
        ""
    } else if p.starts_with("//") && !p.starts_with("///") {
        "//"
    } else {
        "/"
    };
    let out = format!("{lead}{body}");
    if out.is_empty() { ".".into() } else { out }
}

/// os.path.expanduser for "~" and "~/…".
pub fn expanduser(p: &str) -> String {
    if p == "~" {
        home().to_string_lossy().into_owned()
    } else if let Some(rest) = p.strip_prefix("~/") {
        format!("{}/{rest}", home().to_string_lossy().trim_end_matches('/'))
    } else {
        p.to_string()
    }
}

/// Path.parts as strings ("/" first for an absolute path).
fn parts(p: &Path) -> Vec<String> {
    p.components()
        .filter_map(|c| match c {
            Component::RootDir => Some("/".to_string()),
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            Component::CurDir => None,
            Component::ParentDir => Some("..".into()),
            Component::Prefix(_) => None,
        })
        .collect()
}

fn from_parts(parts: &[String]) -> PathBuf {
    parts.iter().collect()
}

/// Checks folders sent by the app: full paths of existing folders (~ allowed), no repeats, none
/// inside another.
pub fn clean(values: Option<&Value>) -> Result<Vec<PathBuf>, Fail> {
    let Some(values) = values.and_then(Value::as_array).filter(|v| !v.is_empty()) else {
        return Err(Fail::BadRequest(tr("folderSettings.noneChosen", &[])));
    };
    let mut found: Vec<PathBuf> = Vec::new();
    for value in values {
        let Some(s) = value.as_str().filter(|s| !s.trim().is_empty()) else {
            return Err(Fail::BadRequest(tr("folderSettings.invalid", &[])));
        };
        let p = PathBuf::from(normpath(&expanduser(s.trim())));
        if !p.is_absolute() {
            return Err(Fail::BadRequest(tr("folderSettings.notFullPath", &[("path", &s)])));
        }
        if !p.is_dir() {
            return Err(Fail::BadRequest(tr("folderSettings.folderMissing", &[("path", &s)])));
        }
        if !found.contains(&p) {
            found.push(p);
        }
    }
    found.sort_by(|a, b| (parts(a).len(), a.to_string_lossy()).cmp(&(parts(b).len(), b.to_string_lossy())));
    let mut kept: Vec<PathBuf> = Vec::new();
    for p in found {
        if !kept.iter().any(|k| p.starts_with(k)) {
            kept.push(p); // a folder inside another one is scanned already
        }
    }
    if kept.len() > MAX_FOLDERS {
        return Err(Fail::BadRequest(tr("folderSettings.tooMany", &[("n", &MAX_FOLDERS)])));
    }
    kept.sort_by(|a, b| a.to_string_lossy().cmp(&b.to_string_lossy()));
    Ok(kept)
}

/// Where the library's songs are.
///
/// Songs are grouped by area: a folder in the home folder (~/Music, ~/Downloads…), a drive under
/// /Volumes, or a top-level folder. In each area the suggestion goes down (at most two levels) to
/// the deepest folder that still holds 80% of the area's songs. Areas are taken biggest first until
/// they hold 90% of the songs (at most 4; areas with under 3% of the songs are left out).
pub fn suggest(paths: &[String], home_dir: Option<&Path>) -> Vec<PathBuf> {
    let home_dir = home_dir.map(Path::to_path_buf).unwrap_or_else(home);
    let hp = parts(&home_dir);
    let mut groups: IndexMap<Vec<String>, Vec<Vec<String>>> = IndexMap::new();
    for p in paths {
        let parent = Path::new(p).parent().map(parts).unwrap_or_default();
        let n = if parent.len() > hp.len() && parent[..hp.len()] == hp[..] {
            hp.len() + 1
        } else if parent.len() > 2 && parent[0] == "/" && parent[1] == "Volumes" {
            3
        } else {
            parent.len().min(2)
        };
        groups.entry(parent[..n].to_vec()).or_default().push(parent);
    }
    let total: usize = groups.values().map(Vec::len).sum();
    let mut ordered: Vec<(&Vec<String>, &Vec<Vec<String>>)> = groups.iter().collect();
    ordered.sort_by_key(|(_, members)| std::cmp::Reverse(members.len())); // stable: ties keep their order
    let mut picked: Vec<PathBuf> = Vec::new();
    let mut covered = 0usize;
    for (anchor, members) in ordered {
        if covered as f64 >= 0.9 * total as f64 || picked.len() == 4 || (members.len() as f64) < 0.03 * total as f64 {
            break;
        }
        let mut node = anchor.clone();
        while node.len() < anchor.len() + 2 {
            // Counter(...).most_common(1): the first of the most frequent, in the order first seen.
            let mut below: IndexMap<Vec<String>, usize> = IndexMap::new();
            for m in members {
                if m.len() > node.len() && m[..node.len()] == node[..] {
                    *below.entry(m[..node.len() + 1].to_vec()).or_default() += 1;
                }
            }
            let Some((child, count)) = below.iter().fold(None::<(&Vec<String>, usize)>, |best, (k, &c)| match best {
                Some((_, bc)) if bc >= c => best,
                _ => Some((k, c)),
            }) else {
                break;
            };
            if (count as f64) < 0.8 * members.len() as f64 {
                break;
            }
            node = child.clone();
        }
        picked.push(from_parts(&node));
        covered += members.len();
    }
    if !picked.is_empty() {
        picked.sort_by(|a, b| a.to_string_lossy().cmp(&b.to_string_lossy()));
        return picked;
    }
    let music = home_dir.join("Music");
    vec![if music.is_dir() { music } else { home_dir }]
}

/// Where to look for missing files: the music folders and ~/Music (where music is usually kept).
pub fn relocate_roots(folders: &[PathBuf], home_dir: Option<&Path>) -> Vec<PathBuf> {
    let music = home_dir.map(Path::to_path_buf).unwrap_or_else(home).join("Music");
    if !music.is_dir() || folders.iter().any(|f| music.starts_with(f)) {
        return folders.to_vec();
    }
    folders.iter().filter(|f| !f.starts_with(&music)).cloned().chain(std::iter::once(music.clone())).collect()
}

/// AppleScript text for a quoted string.
pub fn applescript_quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Asks with the macOS folder dialog (osascript, so no extra permission). None when cancelled.
pub fn choose_folder() -> Option<String> {
    let prompt = applescript_quote(&tr("folderSettings.choosePrompt", &[]));
    let script = format!("POSIX path of (choose folder with prompt {prompt} default location (path to music folder))");
    // "activate" brings the dialog in front of the app window.
    let done = proc::run_args("osascript", &["-e", "activate", "-e", &script], Duration::from_secs(900)).ok()?;
    let path = done.stdout_text().trim().to_string();
    if !done.status.success() || path.is_empty() {
        return None;
    }
    let trimmed = path.trim_end_matches('/');
    Some(if trimmed.is_empty() { "/".into() } else { trimmed.to_string() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|p| p.to_string()).collect()
    }

    #[test]
    fn normpath_matches_python() {
        for (i, o) in [("/a/./b/../c/", "/a/c"), ("/../x", "/x"), ("a/../../b", "../b"), ("//a//b", "//a/b"), ("///a", "/a"), ("", "."), ("/", "/")] {
            assert_eq!(normpath(i), o, "{i}");
        }
    }

    #[test]
    fn suggestion_follows_the_songs() {
        let home = Path::new("/Users/u");
        let mut paths = Vec::new();
        for i in 0..90 {
            paths.push(format!("/Users/u/Music/DJ/{}/s{i}.mp3", if i % 2 == 0 { "2025" } else { "2026" }));
        }
        for i in 0..10 {
            paths.push(format!("/Volumes/USB/set/s{i}.mp3"));
        }
        // The first area already holds 90% of the songs (as Python answers: only ~/Music/DJ).
        assert_eq!(suggest(&paths, Some(home)), vec![PathBuf::from("/Users/u/Music/DJ")]);
        paths.extend((10..30).map(|i| format!("/Volumes/USB/set/s{i}.mp3")));
        assert_eq!(suggest(&paths, Some(home)), vec![PathBuf::from("/Users/u/Music/DJ"), PathBuf::from("/Volumes/USB/set")]);
        assert_eq!(suggest(&s(&["/Users/u/Downloads/a.mp3", "/Users/u/Downloads/b.mp3"]), Some(home)), vec![PathBuf::from("/Users/u/Downloads")]);
        assert_eq!(relocate_roots(&[PathBuf::from("/Users/u/Music/DJ")], Some(Path::new("/nonexistent"))), vec![PathBuf::from("/Users/u/Music/DJ")]);
    }
}
