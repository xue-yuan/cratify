//! Data for the Sort view (sortSources.js): which songs a source holds, which are done, the tree of
//! unsorted crates and the next crate to sort. Pure functions of the library and the unsorted-crate
//! rules.

use super::analysis::{Rules, added_in_plan, effective_path, is_classified, live_tracks};
use super::folder_report::by_name;
use super::{Base, Eff, Id, Track, path_key};
use serde_json::{Value, json};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Uncategorized,
    Recent(i64),
    Folder(String),
    Crate(Id),
}

impl Source {
    pub fn from_value(v: &Value) -> Source {
        match v["kind"].as_str() {
            Some("recent") => Source::Recent(v["days"].as_i64().unwrap_or(7)),
            Some("folder") => v["path"].as_str().map_or(Source::Uncategorized, |p| Source::Folder(p.to_string())),
            Some("crate") => Id::from_value(&v["id"]).map_or(Source::Uncategorized, Source::Crate),
            _ => Source::Uncategorized,
        }
    }

    pub fn to_value(&self) -> Value {
        match self {
            Source::Uncategorized => json!({ "kind": "uncategorized" }),
            Source::Recent(d) => json!({ "kind": "recent", "days": d }),
            Source::Folder(p) => json!({ "kind": "folder", "path": p }),
            Source::Crate(id) => json!({ "kind": "crate", "id": id.to_value() }),
        }
    }

    pub fn crate_id(&self) -> Option<&Id> {
        match self {
            Source::Crate(id) => Some(id),
            _ => None,
        }
    }
}

/// Songs of a source. A crate keeps listing songs moved out of it in the plan (they show as sorted).
pub fn source_songs<'a>(base: &'a Base, eff: &'a Eff, src: &Source, now_secs: i64) -> Vec<&'a Track> {
    let list: Vec<&Track> = match src {
        Source::Uncategorized => base.tracks.values().filter(|t| base.base_crates_of.get(&t.id).is_none_or(Vec::is_empty)).collect(),
        Source::Recent(days) => {
            let cutoff = now_secs - days * 86400;
            base.tracks.values().filter(|t| t.added_at >= cutoff).collect()
        }
        Source::Folder(path) => {
            let prefix = format!("{}/", path_key(path));
            live_tracks(base, eff).filter(|t| path_key(effective_path(eff, t)).starts_with(&prefix)).collect()
        }
        Source::Crate(id) => {
            let mut seen = HashSet::new();
            base.members.get(id).into_iter().flatten().chain(eff.members_of(id)).filter(|a| seen.insert(**a)).filter_map(|a| base.tracks.get(a)).collect()
        }
    };
    list.into_iter().filter(|t| !eff.removed_tracks.contains_key(&t.id)).collect()
}

/// Whether a song of `src` is done. A song is done once it sits in a crate that is not unsorted; only
/// when reorganising an already-sorted crate does "got another crate / left this one" count.
pub fn is_done_in(base: &Base, eff: &Eff, rules: &Rules, src: &Source, t: &Track) -> bool {
    match src {
        Source::Crate(id) if !rules.skip.contains(id) => {
            if added_in_plan(base, eff, t.id).iter().any(|c| c != id) {
                return true;
            }
            !eff.members_of(id).contains(&t.id)
        }
        _ => is_classified(eff, rules, t.id),
    }
}

fn text_cmp(a: &str, b: &str) -> Ordering {
    a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b))
}

/// Songs in the chosen order: "added", "bpm", "artist", "title", or "order" (as listed in the crate).
pub fn sort_songs(list: &mut [&Track], sort: &str) {
    let name = |t: &Track| if t.title.is_empty() { t.file_name.clone() } else { t.title.clone() };
    match sort {
        "added" => list.sort_by(|a, b| b.added_at.cmp(&a.added_at).then(a.id.cmp(&b.id))),
        "bpm" => list.sort_by(|a, b| a.bpm.unwrap_or(999.0).partial_cmp(&b.bpm.unwrap_or(999.0)).unwrap_or(Ordering::Equal)),
        "artist" => list.sort_by(|a, b| {
            let (x, y) = (if a.artist.is_empty() { "\u{ffff}" } else { &a.artist }, if b.artist.is_empty() { "\u{ffff}" } else { &b.artist });
            text_cmp(x, y).then_with(|| text_cmp(&a.title, &b.title))
        }),
        "title" => list.sort_by(|a, b| text_cmp(&name(a), &name(b))),
        _ => {}
    }
}

/// Unsorted crates that still exist (Inbox and everything under it, plus any crate marked unsorted).
pub fn unsorted_crates(eff: &Eff, rules: &Rules) -> HashSet<Id> {
    rules.skip.iter().filter(|id| eff.crates.contains_key(*id)).cloned().collect()
}

#[derive(Clone, Debug)]
pub struct Node {
    pub id: Id,
    pub total: usize,
    pub left: usize,
    /// Songs left in the whole subtree.
    pub left_ids: HashSet<i64>,
    pub children: Vec<Node>,
    pub active: bool,
    pub has_active: bool,
}

/// The unsorted crates as a tree, in no particular order. A crate with no songs of its own, no child
/// crates and not the current source is left out.
pub fn unsorted_crate_tree(base: &Base, eff: &Eff, rules: &Rules, active: Option<&Id>, now_secs: i64) -> Vec<Node> {
    fn build(base: &Base, eff: &Eff, rules: &Rules, active: Option<&Id>, now: i64, id: &Id) -> Option<Node> {
        let src = Source::Crate(id.clone());
        let tracks = source_songs(base, eff, &src, now);
        let left: Vec<i64> = tracks.iter().filter(|t| !is_done_in(base, eff, rules, &src, t)).map(|t| t.id).collect();
        let children: Vec<Node> = eff.children_of(id).iter().filter(|c| rules.skip.contains(*c)).filter_map(|c| build(base, eff, rules, active, now, c)).collect();
        let mut left_ids: HashSet<i64> = left.iter().copied().collect();
        for c in &children {
            left_ids.extend(c.left_ids.iter().copied());
        }
        let is_active = active == Some(id);
        let has_active = is_active || children.iter().any(|c| c.has_active);
        (tracks.len() > 0 || !children.is_empty() || is_active).then(|| Node { id: id.clone(), total: tracks.len(), left: left.len(), left_ids, children, active: is_active, has_active })
    }
    let all = unsorted_crates(eff, rules);
    let mut roots: Vec<&Id> = all.iter().filter(|id| !rules.skip.contains(&eff.crates[*id].parent)).collect();
    roots.sort_by_key(|id| eff.crates.get_index_of(*id));
    roots.into_iter().filter_map(|id| build(base, eff, rules, active, now_secs, id)).collect()
}

/// Positions crates keep once listed, so rows do not jump while you sort.
#[derive(Default)]
pub struct Rank {
    pub ids: HashMap<Id, usize>,
    pub next: usize,
}

/// Orders a crate tree so it stays stable while songs get sorted: a crate keeps the position it got
/// when first seen, and new crates come in by songs left, then by name.
pub fn order_crate_tree(mut nodes: Vec<Node>, eff: &Eff, rank: &mut Rank) -> Vec<Node> {
    let mut fresh: Vec<usize> = (0..nodes.len()).filter(|i| !rank.ids.contains_key(&nodes[*i].id)).collect();
    fresh.sort_by(|a, b| {
        let (x, y) = (&nodes[*a], &nodes[*b]);
        y.left_ids.len().cmp(&x.left_ids.len()).then_with(|| by_name(&eff.path_of(&x.id), &eff.path_of(&y.id)))
    });
    for i in fresh {
        rank.ids.insert(nodes[i].id.clone(), rank.next);
        rank.next += 1;
    }
    for n in &mut nodes {
        let kids = std::mem::take(&mut n.children);
        n.children = order_crate_tree(kids, eff, rank);
    }
    nodes.sort_by_key(|n| rank.ids[&n.id]);
    nodes
}

/// Crates with songs of their own, in list order (collapsed and finished ones included).
pub fn crate_order(nodes: &[Node]) -> Vec<&Node> {
    fn walk<'a>(nodes: &'a [Node], out: &mut Vec<&'a Node>) {
        for n in nodes {
            if n.total > 0 {
                out.push(n);
            }
            walk(&n.children, out);
        }
    }
    let mut out = Vec::new();
    walk(nodes, &mut out);
    out
}

/// The next crate after the active one (in list order, wrapping) that still has songs to sort.
pub fn next_crate(nodes: &[Node]) -> Option<Id> {
    let list = crate_order(nodes);
    let i = list.iter().position(|n| n.active);
    let n = list.len();
    (1..=n).map(|k| list[(i.map_or(n - 1, |i| i) + k) % n]).find(|x| !x.active && x.left > 0).map(|x| x.id.clone())
}

/// Songs of an unsorted crate that are already sorted elsewhere but still sit in it.
pub fn stale_songs(eff: &Eff, rules: &Rules, crate_id: &Id) -> Vec<i64> {
    if !rules.skip.contains(crate_id) {
        return Vec::new();
    }
    eff.members_of(crate_id).iter().copied().filter(|a| is_classified(eff, rules, *a)).collect()
}
