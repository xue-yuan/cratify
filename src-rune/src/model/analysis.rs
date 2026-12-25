//! What the views ask of the library after the plan: a song's values, searches, crate suggestions,
//! cleanup findings (duplicates, missing files, empty crates) and which songs count as classified.

use super::grid::Grid;
use super::{Base, Cue, FileCue, Id, Track, base_name, color_key, dir_of, norm, path_key};
use crate::i18n::{tr, trn};
use crate::model::Eff;
use std::collections::{BTreeMap, HashMap, HashSet};

// ---------- a song after the plan ----------

/// The song's colour after the plan (stored value, None = none).
pub fn color_of(eff: &Eff, t: &Track) -> Option<u32> {
    match eff.colors.get(&t.id) {
        Some(c) => *c,
        None => t.color,
    }
}

pub fn color_changed(eff: &Eff, t: &Track) -> bool {
    eff.colors.get(&t.id).is_some_and(|c| color_key(*c) != color_key(t.color))
}

/// The song's genre or comment after the plan.
pub fn tag_of<'a>(eff: &'a Eff, t: &'a Track, field: &str) -> &'a str {
    eff.tags.get(&t.id).and_then(|e| e.get(field)).map_or(t.tag(field), String::as_str)
}

pub fn tag_changed(eff: &Eff, t: &Track, field: &str) -> bool {
    eff.tags.get(&t.id).and_then(|e| e.get(field)).is_some_and(|v| v != t.tag(field))
}

/// A song's hot cues after the plan: slot → cue. `file`: what its file has.
pub fn cues_of(eff: &Eff, id: i64, file: &[FileCue]) -> BTreeMap<usize, Cue> {
    let mut out: BTreeMap<usize, Cue> = file.iter().map(|c| (c.slot, c.cue.clone())).collect();
    if let Some(edits) = eff.cues.get(&id) {
        for (slot, cue) in edits {
            match cue {
                Some(c) => {
                    out.insert(*slot, c.clone());
                }
                None => {
                    out.remove(slot);
                }
            }
        }
    }
    out
}

/// A song's beatgrid after the plan. `file`: what its file has.
pub fn grid_of<'a>(eff: &'a Eff, id: i64, file: Option<&'a Grid>) -> Option<&'a Grid> {
    eff.grids.get(&id).or(file)
}

pub fn effective_path<'a>(eff: &'a Eff, t: &'a Track) -> &'a str {
    eff.relocated.get(&t.id).map_or(&t.path, String::as_str)
}

pub fn live_tracks<'a>(base: &'a Base, eff: &'a Eff) -> impl Iterator<Item = &'a Track> + 'a {
    base.tracks.values().filter(|t| !eff.removed_tracks.contains_key(&t.id))
}

/// The crates the plan adds the song to.
pub fn added_in_plan(base: &Base, eff: &Eff, asset: i64) -> Vec<Id> {
    let before: HashSet<&Id> = base.base_crates_of.get(&asset).map(|v| v.iter().collect()).unwrap_or_default();
    eff.crates_of(asset).iter().filter(|c| !before.contains(c)).cloned().collect()
}

pub fn subtree_ids(eff: &Eff, id: &Id) -> Vec<Id> {
    let mut out = vec![id.clone()];
    for child in eff.children_of(id) {
        out.extend(subtree_ids(eff, child));
    }
    out
}

/// Whether the song matches a search (the genre the plan gives it too).
pub fn track_matches(eff: &Eff, t: &Track, q: &str) -> bool {
    if q.is_empty() {
        return true;
    }
    let hay = norm(&format!("{} {} {} {} {}", t.title, t.artist, t.remixer, tag_of(eff, t, "genre"), t.file_name));
    norm(q).split(' ').all(|w| hay.contains(w))
}

pub struct CrateHit {
    pub id: Id,
    pub path: String,
    pub score: f64,
}

pub fn crate_search(eff: &Eff, query: &str, exclude: Option<&HashSet<Id>>, limit: usize) -> Vec<CrateHit> {
    let q = norm(query);
    let words: Vec<&str> = q.split(' ').filter(|w| !w.is_empty()).collect();
    let mut out = Vec::new();
    for id in eff.crates.keys() {
        if exclude.is_some_and(|e| e.contains(id)) {
            continue;
        }
        let path = eff.path_of(id);
        let hay = norm(&path);
        if !words.iter().all(|w| hay.contains(w)) {
            continue;
        }
        let leaf = norm(&eff.crates[id].name);
        let mut score = path.chars().count() as f64 / 100.0;
        if let Some(last) = words.last()
            && leaf.starts_with(last)
        {
            score -= 2.0;
        }
        if !words.is_empty() && leaf == words.join(" ") {
            score -= 3.0;
        }
        out.push(CrateHit { id: id.clone(), path, score });
    }
    out.sort_by(|a, b| a.score.total_cmp(&b.score).then_with(|| a.path.cmp(&b.path)));
    out.truncate(limit);
    out
}

// ---------- suggestions ----------

const STOP: [&str; 22] = [
    "the", "and", "feat", "ft", "mix", "music", "pack", "vol", "edit", "users", "download", "all", "by", "of", "x", "tbd", "temp", "inbox", "new", "crate", "spotify", "playlist",
];

fn words(s: &str, out: &mut HashSet<String>) {
    for w in norm(s).split(' ') {
        if w.chars().count() >= 2 && !STOP.contains(&w) && !w.bytes().all(|b| b.is_ascii_digit()) {
            out.insert(w.to_string());
        }
    }
}

fn content_words(eff: &Eff, t: &Track, out: &mut HashSet<String>) {
    words(tag_of(eff, t, "genre"), out);
    let dirs: Vec<&str> = t.path.split('/').collect();
    let dirs = &dirs[..dirs.len().saturating_sub(1)];
    let music = dirs.iter().rposition(|d| *d == "Music");
    let from = match music {
        Some(i) => i + 1,
        None => dirs.len().saturating_sub(2),
    };
    let tail = &dirs[from.min(dirs.len())..];
    let tail = &tail[tail.len().saturating_sub(2)..];
    words(&tail.join(" "), out);
}

fn split_artists(s: &str) -> Vec<String> {
    let n = norm(s);
    let mut parts = Vec::new();
    let mut cur = Vec::new();
    for w in n.split(' ') {
        if matches!(w, "feat" | "ft" | "vs" | "x" | "and") {
            parts.push(cur.join(" "));
            cur.clear();
        } else {
            cur.push(w);
        }
    }
    parts.push(cur.join(" "));
    parts.into_iter().map(|a| a.trim().to_string()).filter(|a| a.chars().count() > 1).collect()
}

pub struct Profile {
    pub name: HashSet<String>,
    pub freq: HashMap<String, f64>,
    pub artists: HashMap<String, usize>,
    pub bpm_lo: Option<f64>,
    pub bpm_hi: Option<f64>,
}

pub struct Profiles {
    pub profiles: Vec<(Id, Profile)>,
    pub df: HashMap<String, usize>,
    pub n: usize,
}

pub fn build_profiles(base: &Base, eff: &Eff) -> Profiles {
    let mut profiles = Vec::new();
    let mut df: HashMap<String, usize> = HashMap::new();
    for (id, list) in &eff.members {
        if list.is_empty() && !eff.children_of(id).is_empty() {
            continue; // a pure folder crate
        }
        let live: Vec<&Track> = list.iter().filter_map(|a| base.tracks.get(a)).collect();
        let mut freq: HashMap<String, f64> = HashMap::new();
        let mut artists: HashMap<String, usize> = HashMap::new();
        let mut bpms = Vec::new();
        for t in &live {
            let mut ws = HashSet::new();
            content_words(eff, t, &mut ws);
            for w in ws {
                *freq.entry(w).or_default() += 1.0;
            }
            for a in split_artists(&t.artist) {
                *artists.entry(a).or_default() += 1;
            }
            if let Some(b) = t.bpm {
                bpms.push(b);
            }
        }
        for v in freq.values_mut() {
            *v /= live.len().max(1) as f64;
        }
        let mut name = HashSet::new();
        words(&eff.path_of(id), &mut name);
        let mut seen: HashSet<&String> = name.iter().collect();
        for (w, f) in &freq {
            if *f >= 0.2 {
                seen.insert(w);
            }
        }
        for w in seen {
            *df.entry(w.clone()).or_default() += 1;
        }
        bpms.sort_by(f64::total_cmp);
        let enough = bpms.len() >= 3;
        let at = |q: f64| bpms[((bpms.len() as f64) * q).floor() as usize];
        profiles.push((
            id.clone(),
            Profile { name, freq, artists, bpm_lo: enough.then(|| at(0.1)), bpm_hi: enough.then(|| at(0.9)) },
        ));
    }
    let n = profiles.len();
    Profiles { profiles, df, n }
}

/// (lo, hi) when the crate or one of its parents is named like "120-129".
fn bpm_range_of(eff: &Eff, id: &Id) -> Option<(f64, f64)> {
    let mut cur = Some(id.clone());
    while let Some(c) = cur.filter(|c| eff.crates.contains_key(c)) {
        let name = eff.crates[&c].name.trim().to_string();
        let parts: Vec<&str> = name.split(['-', '–', '~']).map(str::trim).collect();
        if parts.len() == 2
            && parts.iter().all(|p| (2..=3).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
            && let (Ok(lo), Ok(hi)) = (parts[0].parse::<f64>(), parts[1].parse::<f64>())
            && lo < hi
        {
            return Some((lo, hi));
        }
        cur = Some(eff.crates[&c].parent.clone());
    }
    None
}

pub struct Suggestion {
    pub id: Id,
    pub score: f64,
    pub reasons: Vec<String>,
}

pub fn suggest_crates(eff: &Eff, model: &Profiles, track: &Track, limit: usize, exclude: Option<&HashSet<Id>>) -> Vec<Suggestion> {
    let have: HashSet<&Id> = eff.crates_of(track.id).iter().collect();
    let mut toks = HashSet::new();
    content_words(eff, track, &mut toks);
    for c in &have {
        words(&eff.path_of(c), &mut toks);
    }
    let artists = split_artists(&track.artist);
    let mut scored = Vec::new();
    for (id, p) in &model.profiles {
        if have.contains(id) || exclude.is_some_and(|e| e.contains(id)) || !eff.crates.contains_key(id) {
            continue;
        }
        let mut score = 0.0;
        let mut best: Option<(f64, String)> = None;
        for w in &toks {
            let in_name = p.name.contains(w);
            let m = if in_name { 1.0 } else { 0.0 } + p.freq.get(w).copied().unwrap_or(0.0);
            if m == 0.0 {
                continue;
            }
            let s = m * (1.0 + model.n as f64 / *model.df.get(w).unwrap_or(&1) as f64).ln();
            score += s;
            if best.as_ref().is_none_or(|b| s > b.0) {
                let text = if in_name { tr("model.nameMatches", &[("word", w)]) } else { tr("model.genreFolder", &[("word", w)]) };
                best = Some((s, text));
            }
        }
        let mut reasons: Vec<String> = best.map(|b| vec![b.1]).unwrap_or_default();
        let hits: usize = artists.iter().map(|a| p.artists.get(a).copied().unwrap_or(0)).sum();
        if hits > 0 {
            score += hits.min(3) as f64 * 0.6;
            reasons.push(trn(hits as i64, "model.songsBySameArtist", &[]));
        }
        let range = bpm_range_of(eff, id);
        if let Some((lo, hi)) = range {
            match track.bpm {
                Some(b) if b >= lo && b < hi + 1.0 => {}
                _ => continue, // never suggest the wrong range
            }
            score += if norm(&eff.crates[id].name) == "all" { 1.6 } else { 0.9 };
            let bpm = (track.bpm.unwrap_or(0.0) * 10.0).round() / 10.0;
            reasons.insert(0, tr("model.bpmInRange", &[("bpm", &bpm), ("lo", &lo), ("hi", &hi)]));
        }
        if score == 0.0 {
            continue;
        }
        if let (Some(b), Some(lo), Some(hi)) = (track.bpm, p.bpm_lo, p.bpm_hi)
            && hi - lo <= 35.0
        {
            let within = |x: f64| x >= lo - 2.0 && x <= hi + 2.0;
            if within(b) {
                score += 0.5;
                if range.is_none() {
                    reasons.push(format!("BPM {}–{}", lo.round(), hi.round()));
                }
            } else if within(b * 2.0) || within(b / 2.0) {
                score += 0.1;
            } else {
                score -= 0.8;
            }
        }
        if score > 0.5 {
            scored.push(Suggestion { id: id.clone(), score, reasons });
        }
    }
    scored.sort_by(|a, b| b.score.total_cmp(&a.score));
    scored.truncate(limit);
    scored
}

// ---------- cleanup ----------

pub struct DuplicateGroup {
    pub key: String,
    pub tracks: Vec<i64>,
    pub spread_ms: f64,
    pub keeper: i64,
}

const LOSSLESS: [&str; 4] = ["wav", "aiff", "aif", "flac"];

/// The copy to keep: the file there, then quality (`quality`: a score from the real codec), crates,
/// plays.
pub fn pick_keeper(eff: &Eff, list: &[&Track], quality: &dyn Fn(&Track) -> Option<f64>) -> i64 {
    let file_score = |t: &Track| {
        quality(t).unwrap_or_else(|| if LOSSLESS.contains(&t.format.to_lowercase().as_str()) { 2000.0 } else { 0.0 } + t.bit_rate / 1000.0)
    };
    let score = |t: &Track| {
        (if t.exists || eff.relocated.contains_key(&t.id) { 10_000.0 } else { 0.0 })
            + file_score(t)
            + eff.crates_of(t.id).len() as f64 * 20.0
            + t.plays as f64 * 10.0
    };
    let mut best = list[0];
    for t in &list[1..] {
        if score(t) > score(best) {
            best = t;
        }
    }
    best.id
}

pub fn find_duplicates(base: &Base, eff: &Eff, quality: &dyn Fn(&Track) -> Option<f64>) -> Vec<DuplicateGroup> {
    let mut groups: indexmap::IndexMap<String, Vec<&Track>> = indexmap::IndexMap::new();
    for t in live_tracks(base, eff) {
        let title = norm(t.name());
        if title.is_empty() {
            continue;
        }
        groups.entry(format!("{}|{}", norm(&t.artist), title)).or_default().push(t);
    }
    let mut out = Vec::new();
    for (key, list) in groups {
        if list.len() < 2 {
            continue;
        }
        let lengths: Vec<f64> = list.iter().map(|t| t.length_ms).filter(|l| *l > 0.0).collect();
        let spread = if lengths.is_empty() { 0.0 } else { lengths.iter().copied().fold(f64::MIN, f64::max) - lengths.iter().copied().fold(f64::MAX, f64::min) };
        let keeper = pick_keeper(eff, &list, quality);
        out.push(DuplicateGroup { key, tracks: list.iter().map(|t| t.id).collect(), spread_ms: spread, keeper });
    }
    out.sort_by(|a, b| a.spread_ms.total_cmp(&b.spread_ms).then(b.tracks.len().cmp(&a.tracks.len())));
    out
}

pub fn find_missing<'a>(base: &'a Base, eff: &'a Eff) -> Vec<&'a Track> {
    live_tracks(base, eff).filter(|t| !t.exists).collect()
}

pub fn find_empty_crates(eff: &Eff) -> Vec<Id> {
    eff.crates.keys().filter(|id| eff.members_of(id).is_empty() && eff.children_of(id).is_empty()).cloned().collect()
}

pub fn find_uncategorized<'a>(base: &'a Base, eff: &'a Eff) -> Vec<&'a Track> {
    live_tracks(base, eff).filter(|t| eff.crates_of(t.id).is_empty()).collect()
}

// ---------- classification rules ----------

/// Inbox crates at the top level: names like these.
pub fn is_inbox_name(name: &str) -> bool {
    matches!(name.to_lowercase().as_str(), "tbd" | "temp" | "inbox" | "new" | "待整理" | "未分類")
}

const FOLDER_CRATE_COVERAGE: f64 = 0.6;

#[derive(Clone, Debug)]
pub enum AutoRule {
    Inbox,
    Folder { dir: String, n: usize, total: usize },
}

pub struct Rules {
    pub auto: HashMap<Id, AutoRule>,
    pub skip: HashSet<Id>,
    pub overrides: HashMap<String, String>,
}

/// Which crates do not count for "classified": inbox crates (and all under them), crates that are a
/// whole disk folder dragged into Serato, and the user's overrides ('count' | 'skip', inherited).
pub fn classification_rules(base: &Base, eff: &Eff, overrides: &HashMap<String, String>) -> Rules {
    let mut auto: HashMap<Id, AutoRule> = HashMap::new();
    for id in eff.children_of(&eff.root_id) {
        if is_inbox_name(&eff.crates[id].name) {
            auto.insert(id.clone(), AutoRule::Inbox);
        }
    }
    let in_inbox = |auto: &HashMap<Id, AutoRule>, id: &Id| {
        let mut cur = Some(id.clone());
        while let Some(c) = cur.filter(|c| eff.crates.contains_key(c)) {
            if matches!(auto.get(&c), Some(AutoRule::Inbox)) {
                return true;
            }
            cur = Some(eff.crates[&c].parent.clone());
        }
        false
    };
    let mut per_dir: HashMap<String, usize> = HashMap::new();
    let mut dir_of_track: HashMap<i64, (String, String)> = HashMap::new();
    for t in live_tracks(base, eff) {
        let p = effective_path(eff, t);
        let d = dir_of(p);
        let k = path_key(d);
        *per_dir.entry(k.clone()).or_default() += 1;
        dir_of_track.insert(t.id, (k, d.to_string()));
    }
    let mut folder_rules = Vec::new();
    for (id, list) in &eff.members {
        if list.is_empty() || in_inbox(&auto, id) {
            continue;
        }
        let mut counts: indexmap::IndexMap<&str, (usize, &str)> = indexmap::IndexMap::new();
        for a in list {
            let Some((k, d)) = dir_of_track.get(a) else { continue };
            let e = counts.entry(k.as_str()).or_insert((0, d.as_str()));
            e.0 += 1;
        }
        let mut best: Option<(&str, usize, &str)> = None;
        for (k, (n, d)) in &counts {
            if best.is_none_or(|b| *n > b.1) {
                best = Some((k, *n, d));
            }
        }
        let Some((k, n, d)) = best else { continue };
        let total = per_dir.get(k).copied().unwrap_or(0);
        if total > 0 && norm(&eff.crates[id].name) == norm(base_name(d)) && n as f64 / total as f64 >= FOLDER_CRATE_COVERAGE {
            folder_rules.push((id.clone(), AutoRule::Folder { dir: d.to_string(), n, total }));
        }
    }
    auto.extend(folder_rules);
    let mut skip = HashSet::new();
    for id in eff.crates.keys() {
        let mut cur = Some(id.clone());
        let mut decided = false;
        while let Some(c) = cur.filter(|c| eff.crates.contains_key(c)) {
            if let Some(o) = overrides.get(&c.to_string()) {
                decided = o == "skip";
                break;
            }
            if auto.contains_key(&c) {
                decided = true;
                break;
            }
            cur = Some(eff.crates[&c].parent.clone());
        }
        if decided {
            skip.insert(id.clone());
        }
    }
    Rules { auto, skip, overrides: overrides.clone() }
}

pub fn is_classified(eff: &Eff, rules: &Rules, asset: i64) -> bool {
    eff.crates_of(asset).iter().any(|c| !rules.skip.contains(c))
}
