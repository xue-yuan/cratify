//! The folder report (folderReport.js): files found on disk matched to Serato songs, their status
//! rolled up per folder. Pure data, for the Overview and the Folders view.

use super::analysis::{AutoRule, Rules, effective_path, is_classified, live_tracks};
use super::quality::Quality;
use super::{Base, Eff, Id, Track, base_name, dir_of, norm, path_key};
use crate::i18n::t;
use indexmap::IndexSet;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Status {
    Classified,
    Unsorted,
    NotImported,
    Copy,
    Rejected,
    Missing,
}

pub const STATUSES: [Status; 6] = [Status::Classified, Status::Unsorted, Status::NotImported, Status::Copy, Status::Rejected, Status::Missing];
pub const BAR: [Status; 5] = [Status::Classified, Status::Unsorted, Status::NotImported, Status::Copy, Status::Rejected];

impl Status {
    pub fn label(self) -> String {
        t(match self {
            Status::Classified => "common.sorted",
            Status::Unsorted => "common.unsorted",
            Status::NotImported => "common.notImported",
            Status::Copy => "status.copy",
            Status::Rejected => "common.rejected",
            Status::Missing => "status.missing",
        })
    }

    pub fn hint(self) -> String {
        t(match self {
            Status::Classified => "status.sortedHint",
            Status::Unsorted => "status.unsortedHint",
            Status::NotImported => "status.notImportedHint",
            Status::Copy => "status.copyHint",
            Status::Rejected => "status.rejectedHint",
            Status::Missing => "status.missingHint",
        })
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Counts {
    pub classified: i64,
    pub unsorted: i64,
    pub not_imported: i64,
    pub copy: i64,
    pub rejected: i64,
    pub missing: i64,
    pub files: i64,
    pub low: i64,
    pub unreadable: i64,
    pub suspect: i64,
    pub kept: i64,
}

impl Counts {
    pub fn get(&self, s: Status) -> i64 {
        match s {
            Status::Classified => self.classified,
            Status::Unsorted => self.unsorted,
            Status::NotImported => self.not_imported,
            Status::Copy => self.copy,
            Status::Rejected => self.rejected,
            Status::Missing => self.missing,
        }
    }

    fn bump(&mut self, s: Status) {
        match s {
            Status::Classified => self.classified += 1,
            Status::Unsorted => self.unsorted += 1,
            Status::NotImported => self.not_imported += 1,
            Status::Copy => self.copy += 1,
            Status::Rejected => self.rejected += 1,
            Status::Missing => self.missing += 1,
        }
    }

    fn add(&mut self, o: &Counts) {
        self.classified += o.classified;
        self.unsorted += o.unsorted;
        self.not_imported += o.not_imported;
        self.copy += o.copy;
        self.rejected += o.rejected;
        self.missing += o.missing;
        self.files += o.files;
        self.low += o.low;
        self.unreadable += o.unreadable;
        self.suspect += o.suspect;
        self.kept += o.kept;
    }
}

pub struct FileEntry {
    pub path: String,
    pub name: String,
    pub size: f64,
    pub mtime: f64,
    pub group: Option<i64>,
    pub node: usize,
    pub status: Status,
    pub asset_id: Option<i64>,
    pub twins: Option<Vec<i64>>,
    pub same_copies: i64,
    /// In Serato: removed and trashed when the plan is applied.
    pub via_plan: bool,
    /// Serato songs that look like this file (importing it would make a duplicate).
    pub in_serato: Option<Vec<i64>>,
    pub kept: bool,
    pub quality: Option<Quality>,
}

pub struct Node {
    pub path: String,
    pub key: String,
    pub name: String,
    pub depth: usize,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub files: Vec<usize>,
    pub direct: Counts,
    pub total: Counts,
    pub ghost: bool,
    pub todo: i64,
    pub done: bool,
}

pub struct Report {
    pub nodes: Vec<Node>,
    pub files: Vec<FileEntry>,
    pub roots: Vec<usize>,
    pub by_key: HashMap<String, usize>,
    pub sum: Counts,
    pub outside_count: i64,
    pub outside_missing: i64,
    pub folder_crates: HashMap<String, Vec<Id>>,
}

/// Natural, case-insensitive name order ("Track 2" before "Track 10").
pub fn by_name(a: &str, b: &str) -> std::cmp::Ordering {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, _) => return std::cmp::Ordering::Less,
            (_, None) => return std::cmp::Ordering::Greater,
            (Some(p), Some(q)) if p.is_ascii_digit() && q.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(c) = x.peek().copied().filter(char::is_ascii_digit) {
                    na.push(c);
                    x.next();
                }
                let mut nb = String::new();
                while let Some(c) = y.peek().copied().filter(char::is_ascii_digit) {
                    nb.push(c);
                    y.next();
                }
                let (na, nb) = (na.trim_start_matches('0'), nb.trim_start_matches('0'));
                let o = na.len().cmp(&nb.len()).then_with(|| na.cmp(nb));
                if o != std::cmp::Ordering::Equal {
                    return o;
                }
            }
            (Some(p), Some(q)) => {
                if p != q {
                    return p.cmp(&q);
                }
                x.next();
                y.next();
            }
        }
    }
}

impl Report {
    /// Child folders for the folder tree: by name, or the most left to do first ("todo");
    /// `hide_done` leaves out finished folders (except those with missing files and `keep`).
    pub fn folder_children(&self, node: usize, todo_first: bool, hide_done: bool, keep: Option<&str>) -> Vec<usize> {
        let mut list: Vec<usize> = self.nodes[node]
            .children
            .iter()
            .copied()
            .filter(|&c| {
                let n = &self.nodes[c];
                !hide_done || !n.done || n.total.missing > 0 || Some(n.key.as_str()) == keep
            })
            .collect();
        list.sort_by(|&a, &b| {
            let (na, nb) = (&self.nodes[a], &self.nodes[b]);
            if todo_first {
                nb.todo.cmp(&na.todo).then(nb.total.missing.cmp(&na.total.missing)).then_with(|| by_name(&na.name, &nb.name))
            } else {
                by_name(&na.name, &nb.name)
            }
        });
        list
    }

    /// Files of a folder, with its subfolders' (by name, depth first) when `include_sub`.
    pub fn folder_files(&self, node: usize, include_sub: bool) -> Vec<usize> {
        if !include_sub {
            return self.nodes[node].files.clone();
        }
        let mut out = Vec::new();
        self.walk(node, &mut out);
        out
    }

    fn walk(&self, node: usize, out: &mut Vec<usize>) {
        out.extend(&self.nodes[node].files);
        let mut kids = self.nodes[node].children.clone();
        kids.sort_by(|&a, &b| by_name(&self.nodes[a].name, &self.nodes[b].name));
        for k in kids {
            self.walk(k, out);
        }
    }
}

/// Whether a file matches a search: every word in its name or its song's title or artist.
pub fn file_matches(file: &FileEntry, track: Option<&Track>, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let hay = format!("{} {} {}", file.name, track.map_or("", |t| &t.title), track.map_or("", |t| &t.artist)).to_lowercase();
    query.to_lowercase().split_whitespace().all(|w| hay.contains(w))
}

const ARTIST_STOP: [&str; 10] = ["feat", "ft", "featuring", "vs", "x", "and", "with", "the", "dj", "mc"];

fn artist_words(s: &str) -> HashSet<String> {
    norm(s).split(' ').filter(|w| w.chars().count() > 1 && !ARTIST_STOP.contains(w)).map(str::to_string).collect()
}

fn stem_of(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if !name[i + 1..].contains('/') && i > 0 => &name[..i],
        _ => name,
    }
}

/// "Serato already has this song": Serato songs that are the same song as a file by name.
pub struct SongMatcher {
    by_file: HashMap<String, Vec<i64>>,
    by_title: HashMap<String, Vec<i64>>,
    artists: HashMap<i64, HashSet<String>>,
}

impl SongMatcher {
    pub fn new<'a>(tracks: impl Iterator<Item = &'a Track>) -> SongMatcher {
        let mut m = SongMatcher { by_file: HashMap::new(), by_title: HashMap::new(), artists: HashMap::new() };
        for t in tracks {
            let f = norm(stem_of(&t.file_name));
            if !f.is_empty() {
                m.by_file.entry(f).or_default().push(t.id);
            }
            let ti = norm(&t.title);
            if !ti.is_empty() {
                m.by_title.entry(ti).or_default().push(t.id);
            }
            m.artists.insert(t.id, artist_words(&t.artist));
        }
        m
    }

    pub fn find(&self, file_name: &str) -> Option<Vec<i64>> {
        let stem = stem_of(file_name);
        if let Some(ids) = self.by_file.get(&norm(stem)) {
            return Some(ids.clone());
        }
        if let Some(dash) = stem.find(" - ").filter(|d| *d > 0) {
            let artists = artist_words(&stem[..dash]);
            let same: Vec<i64> = self
                .by_title
                .get(&norm(&stem[dash + 3..]))
                .into_iter()
                .flatten()
                .copied()
                .filter(|id| {
                    let theirs = &self.artists[id];
                    theirs.is_empty() || artists.iter().any(|w| theirs.contains(w))
                })
                .collect();
            if !same.is_empty() {
                return Some(same);
            }
        }
        let title = norm(stem);
        if title.split(' ').count() >= 3 { self.by_title.get(&title).cloned() } else { None }
    }
}

/// Matches the scan (/api/folders) to the library after the plan. `quality_of(path, track)`:
/// counts low-quality files. `reject` / `keep`: the screening marks of files not in Serato.
pub fn build_report(
    scan: &Value,
    base: &Base,
    eff: &Eff,
    rules: &Rules,
    quality_of: &dyn Fn(&str, Option<&Track>) -> Quality,
    reject: &IndexSet<String>,
    keep: &IndexSet<String>,
) -> Report {
    let tracks: Vec<&Track> = live_tracks(base, eff).collect();
    let mut assets_at: HashMap<String, Vec<i64>> = HashMap::new();
    for t in &tracks {
        assets_at.entry(path_key(effective_path(eff, t))).or_default().push(t.id);
    }
    let classified = |id: i64| is_classified(eff, rules, id);
    let mut rejected_at: HashMap<String, i64> = HashMap::new();
    for id in &eff.rejected_tracks {
        if let Some(t) = base.tracks.get(id) {
            rejected_at.insert(path_key(effective_path(eff, t)), *id);
        }
    }
    let arr = |k: &str| scan.get(k).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    let dirs: Vec<String> = arr("dirs").iter().map(|d| d.as_str().unwrap_or("").to_string()).collect();
    let files_raw = arr("files");
    let outside = arr("outside");

    let mut group_assets: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut group_size: HashMap<i64, i64> = HashMap::new();
    let mut add_group = |g: i64, path: &str| {
        *group_size.entry(g).or_default() += 1;
        if let Some(ids) = assets_at.get(&path_key(path)) {
            group_assets.entry(g).or_default().extend(ids);
        }
    };
    for f in files_raw {
        if let (Some(d), Some(name), Some(g)) = (f.get(0).and_then(Value::as_u64), f.get(1).and_then(Value::as_str), f.get(4).and_then(Value::as_i64)) {
            add_group(g, &format!("{}/{name}", dirs.get(d as usize).map_or("", String::as_str)));
        }
    }
    for o in outside {
        if let (Some(p), Some(g)) = (o.get(0).and_then(Value::as_str), o.get(1).and_then(Value::as_i64)) {
            add_group(g, p);
        }
    }

    let gone: HashSet<String> = arr("goneDirs").iter().filter_map(|d| d.as_str().map(path_key)).collect();
    let mut nodes: Vec<Node> = Vec::new();
    let mut by_key: HashMap<String, usize> = HashMap::new();
    let roots_paths: Vec<String> = arr("roots").iter().filter_map(|r| r.as_str().map(str::to_string)).collect();
    let mut roots = Vec::new();
    for path in &roots_paths {
        let key = path_key(path);
        let i = nodes.len();
        nodes.push(Node {
            path: path.clone(),
            key: key.clone(),
            name: crate::fmt::short_path(path),
            depth: 0,
            parent: None,
            children: Vec::new(),
            files: Vec::new(),
            direct: Counts::default(),
            total: Counts::default(),
            ghost: false,
            todo: 0,
            done: false,
        });
        by_key.insert(key, i);
        roots.push(i);
    }
    let root_for = |p: &str, nodes: &[Node]| -> Option<usize> {
        let k = path_key(p);
        roots.iter().copied().find(|&r| k.starts_with(&format!("{}/", nodes[r].key)))
    };
    fn ensure(path: &str, nodes: &mut Vec<Node>, by_key: &mut HashMap<String, usize>, gone: &HashSet<String>) -> usize {
        let key = path_key(path);
        if let Some(&i) = by_key.get(&key) {
            return i;
        }
        let parent = ensure(dir_of(path), nodes, by_key, gone);
        let i = nodes.len();
        nodes.push(Node {
            path: path.to_string(),
            key: key.clone(),
            name: base_name(path).to_string(),
            depth: nodes[parent].depth + 1,
            parent: Some(parent),
            children: Vec::new(),
            files: Vec::new(),
            direct: Counts::default(),
            total: Counts::default(),
            ghost: gone.contains(&key),
            todo: 0,
            done: false,
        });
        nodes[parent].children.push(i);
        by_key.insert(key, i);
        i
    }

    let mut matched: HashSet<String> = HashSet::new();
    let mut matcher: Option<SongMatcher> = None;
    let dir_nodes: Vec<Option<usize>> = dirs
        .iter()
        .map(|d| if root_for(d, &nodes).is_some() || by_key.contains_key(&path_key(d)) { Some(ensure(d, &mut nodes, &mut by_key, &gone)) } else { None })
        .collect();
    let mut files: Vec<FileEntry> = Vec::new();
    for f in files_raw {
        let Some(d) = f.get(0).and_then(Value::as_u64) else { continue };
        let Some(Some(node)) = dir_nodes.get(d as usize).copied() else { continue };
        let name = f.get(1).and_then(Value::as_str).unwrap_or("").to_string();
        let path = format!("{}/{name}", dirs[d as usize]);
        let k = path_key(&path);
        let group = f.get(4).and_then(Value::as_i64);
        let mut fe = FileEntry {
            path: path.clone(),
            name: name.clone(),
            size: f.get(2).and_then(Value::as_f64).unwrap_or(0.0),
            mtime: f.get(3).and_then(Value::as_f64).unwrap_or(0.0),
            group,
            node,
            status: Status::NotImported,
            asset_id: None,
            twins: None,
            same_copies: group.map_or(0, |g| group_size.get(&g).copied().unwrap_or(1) - 1),
            via_plan: false,
            in_serato: None,
            kept: false,
            quality: None,
        };
        if let Some(ids) = assets_at.get(&k) {
            matched.insert(k.clone());
            fe.asset_id = ids.iter().copied().find(|&id| classified(id)).or(ids.first().copied());
            fe.status = if ids.iter().any(|&id| classified(id)) { Status::Classified } else { Status::Unsorted };
        } else if let Some(&id) = rejected_at.get(&k) {
            matched.insert(k.clone());
            fe.status = Status::Rejected;
            fe.via_plan = true;
            fe.asset_id = Some(id);
        } else if reject.contains(&path) {
            fe.status = Status::Rejected;
        } else if let Some(tw) = group.and_then(|g| group_assets.get(&g)).filter(|v| !v.is_empty()) {
            fe.status = Status::Copy;
            fe.twins = Some(tw.clone());
        }
        if fe.status == Status::NotImported {
            let m = matcher.get_or_insert_with(|| SongMatcher::new(tracks.iter().copied()));
            fe.in_serato = m.find(&name);
        }
        if matches!(fe.status, Status::NotImported | Status::Copy) && keep.contains(&path) {
            fe.kept = true;
            nodes[node].direct.kept += 1;
        }
        let q = quality_of(&path, fe.asset_id.and_then(|a| base.tracks.get(&a)));
        if q.low {
            nodes[node].direct.low += 1;
        }
        if q.unreadable {
            nodes[node].direct.unreadable += 1;
        }
        if q.suspect.is_some() {
            nodes[node].direct.suspect += 1;
        }
        fe.quality = Some(q);
        nodes[node].direct.bump(fe.status);
        nodes[node].files.push(files.len());
        files.push(fe);
    }

    let (mut outside_count, mut outside_missing) = (0, 0);
    for t in &tracks {
        let path = effective_path(eff, t);
        if matched.contains(&path_key(path)) {
            continue;
        }
        let missing = !t.exists && !eff.relocated.contains_key(&t.id);
        if !missing {
            outside_count += 1; // Serato reads it from somewhere the scan does not cover
            continue;
        }
        if root_for(path, &nodes).is_none() {
            outside_missing += 1;
            continue;
        }
        let node = ensure(dir_of(path), &mut nodes, &mut by_key, &gone);
        nodes[node].files.push(files.len());
        nodes[node].direct.missing += 1;
        files.push(FileEntry {
            path: path.to_string(),
            name: base_name(path).to_string(),
            size: 0.0,
            mtime: 0.0,
            group: None,
            node,
            status: Status::Missing,
            asset_id: Some(t.id),
            twins: None,
            same_copies: 0,
            via_plan: false,
            in_serato: None,
            kept: false,
            quality: None,
        });
    }

    fn total(i: usize, nodes: &mut Vec<Node>) -> Counts {
        let mut sum = nodes[i].direct;
        sum.files = nodes[i].files.len() as i64 - nodes[i].direct.missing;
        for c in nodes[i].children.clone() {
            let cs = total(c, nodes);
            sum.add(&cs);
        }
        let n = &mut nodes[i];
        n.total = sum;
        n.todo = sum.unsorted + sum.not_imported;
        n.done = sum.files > 0 && n.todo == 0;
        sum
    }
    for &r in &roots {
        total(r, &mut nodes);
    }

    let mut folder_crates: HashMap<String, Vec<Id>> = HashMap::new();
    for (id, a) in &rules.auto {
        if let AutoRule::Folder { dir, .. } = a
            && eff.crates.contains_key(id)
        {
            folder_crates.entry(path_key(dir)).or_default().push(id.clone());
        }
    }
    let visible: Vec<usize> = roots.into_iter().filter(|&r| nodes[r].total.files > 0 || nodes[r].total.missing > 0).collect();
    let mut sum = Counts::default();
    for &r in &visible {
        sum.add(&nodes[r].total);
    }
    Report { nodes, files, roots: visible, by_key, sum, outside_count, outside_missing, folder_crates }
}
