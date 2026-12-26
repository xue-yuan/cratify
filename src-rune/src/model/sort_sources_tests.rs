//! The Sort view's data (sort_sources.rs) and the folder helpers (folder_report.rs), from
//! tests/js/sort_sources.test.mjs.

use super::analysis::{Rules, classification_rules};
use super::folder_report::{Counts, FileEntry, Node as Folder, Report, Status, file_matches};
use super::sort_sources::*;
use super::{Base, Eff, Id, apply_plan, build_base};
use serde_json::{Value, json};
use std::collections::HashMap;

// Inbox (unsorted) holds two crates; House is a sorting crate. s1 is already sorted (also in House).
fn base() -> Base {
    let song = |id: i64, title: &str, added: i64, artist: &str| json!({"id": id, "title": title, "artist": artist, "fileName": format!("{title}.wav"), "path": format!("/m/{title}.wav"), "addedAt": added, "exists": true});
    build_base(&json!({
        "rootId": 0,
        "tracks": [song(1, "s1", 300, ""), song(2, "s2", 200, "B"), song(3, "s3", 100, "A"), song(4, "s4", 50, "")],
        "crates": [
            {"id": 10, "name": "Inbox", "parent": 0, "order": 1},
            {"id": 11, "name": "Week 1", "parent": 10, "order": 2},
            {"id": 12, "name": "Week 2", "parent": 10, "order": 3},
            {"id": 20, "name": "House", "parent": 0, "order": 4},
        ],
        "memberships": [[11, 1], [11, 2], [12, 3], [20, 1]],
        "snapshot": {},
    }))
}

fn state(b: &Base, changes: &[Value]) -> (Eff, Rules) {
    let eff = apply_plan(b, changes);
    let rules = classification_rules(b, &eff, &HashMap::new());
    (eff, rules)
}

fn ids(list: &[&super::Track]) -> Vec<i64> {
    list.iter().map(|t| t.id).collect()
}

fn crate_src(id: i64) -> Source {
    Source::Crate(Id::Num(id))
}

#[test]
fn a_crate_source_lists_its_songs_done_means_sorted_into_a_crate_that_is_not_unsorted() {
    let b = base();
    let (eff, rules) = state(&b, &[]);
    let src = crate_src(11);
    let songs = source_songs(&b, &eff, &src, 0);
    let mut got = ids(&songs);
    got.sort();
    assert_eq!(got, vec![1, 2]);
    assert_eq!(songs.iter().filter(|t| is_done_in(&b, &eff, &rules, &src, t)).map(|t| t.id).collect::<Vec<_>>(), vec![1]);
}

#[test]
fn songs_in_no_crate_and_recently_added_songs() {
    let b = base();
    let (eff, _) = state(&b, &[]);
    assert_eq!(ids(&source_songs(&b, &eff, &Source::Uncategorized, 0)), vec![4]);
    let now = 250 + 86400; // one day back is 250 s: only s1 (added at 300) is recent
    assert_eq!(ids(&source_songs(&b, &eff, &Source::Recent(1), now)), vec![1]);
}

#[test]
fn a_song_removed_in_the_plan_is_no_longer_listed() {
    let b = base();
    let (eff, _) = state(&b, &[json!({"id": "a", "ops": [{"type": "removeTrack", "asset": 2, "reason": ""}]})]);
    assert_eq!(ids(&source_songs(&b, &eff, &crate_src(11), 0)), vec![1]);
}

#[test]
fn sort_orders() {
    let b = base();
    let (eff, _) = state(&b, &[]);
    let mut all = source_songs(&b, &eff, &Source::Uncategorized, 0);
    all.extend(source_songs(&b, &eff, &crate_src(11), 0));
    all.extend(source_songs(&b, &eff, &crate_src(12), 0));
    let titles = |list: &[&super::Track]| list.iter().map(|t| t.title.clone()).collect::<Vec<_>>();
    let mut added = all.clone();
    sort_songs(&mut added, "added");
    assert_eq!(titles(&added), ["s1", "s2", "s3", "s4"]);
    let mut by_artist = all.clone();
    sort_songs(&mut by_artist, "artist");
    assert_eq!(titles(&by_artist), ["s3", "s2", "s1", "s4"]);
    let mut kept = all.clone();
    sort_songs(&mut kept, "order");
    assert_eq!(titles(&kept), titles(&all));
}

#[test]
fn the_unsorted_crate_tree_counts_songs_left_and_finds_the_next_crate() {
    let b = base();
    let (eff, rules) = state(&b, &[]);
    let mut rank = Rank::default();
    let tree = order_crate_tree(unsorted_crate_tree(&b, &eff, &rules, Some(&Id::Num(11)), 0), &eff, &mut rank);
    assert_eq!(tree.len(), 1); // Inbox
    let inbox = &tree[0];
    let shape: Vec<(Id, usize, usize)> = inbox.children.iter().map(|n| (n.id.clone(), n.total, n.left)).collect();
    assert_eq!(shape, vec![(Id::Num(11), 2, 1), (Id::Num(12), 1, 1)]);
    let mut left: Vec<i64> = inbox.left_ids.iter().copied().collect();
    left.sort();
    assert_eq!(left, vec![2, 3]);
    assert_eq!(next_crate(&tree), Some(Id::Num(12)));
    // Positions stay as first seen, so the list does not jump around while sorting.
    let again = order_crate_tree(unsorted_crate_tree(&b, &eff, &rules, Some(&Id::Num(12)), 0), &eff, &mut rank);
    assert_eq!(again[0].children.iter().map(|n| n.id.clone()).collect::<Vec<_>>(), vec![Id::Num(11), Id::Num(12)]);
}

#[test]
fn songs_already_sorted_but_still_in_an_unsorted_crate() {
    let b = base();
    let (eff, rules) = state(&b, &[]);
    assert_eq!(stale_songs(&eff, &rules, &Id::Num(11)), vec![1]);
    assert_eq!(stale_songs(&eff, &rules, &Id::Num(20)), Vec::<i64>::new()); // House is not unsorted
}

#[test]
fn folder_children_files_and_search() {
    let file = |name: &str, node: usize| FileEntry {
        path: format!("/m/{name}"),
        name: name.into(),
        size: 0.0,
        mtime: 0.0,
        group: None,
        node,
        status: Status::NotImported,
        asset_id: None,
        twins: None,
        same_copies: 0,
        via_plan: false,
        in_serato: None,
        kept: false,
        quality: None,
    };
    let folder = |name: &str, files: Vec<usize>, children: Vec<usize>, done: bool, todo: i64| Folder {
        path: format!("/{name}"),
        key: name.into(),
        name: name.into(),
        depth: 0,
        parent: None,
        children,
        files,
        direct: Counts::default(),
        total: Counts::default(),
        ghost: false,
        todo,
        done,
    };
    // nodes: 0 root, 1 b (done), 2 a10, 3 a2; files: root.wav, b1.wav, a.wav
    let report = Report {
        nodes: vec![folder("root", vec![0], vec![1, 2, 3], false, 0), folder("b", vec![1], vec![], true, 0), folder("a10", vec![2], vec![], false, 3), folder("a2", vec![], vec![], false, 5)],
        files: vec![file("root.wav", 0), file("b1.wav", 1), file("a.wav", 2)],
        roots: vec![0],
        by_key: HashMap::new(),
        sum: Counts::default(),
        outside_count: 0,
        outside_missing: 0,
        folder_crates: HashMap::new(),
    };
    let names = |list: Vec<usize>| list.into_iter().map(|i| report.nodes[i].name.clone()).collect::<Vec<_>>();
    assert_eq!(names(report.folder_children(0, false, false, None)), ["a2", "a10", "b"]);
    assert_eq!(names(report.folder_children(0, true, true, None)), ["a2", "a10"]);
    assert_eq!(names(report.folder_children(0, false, true, Some("b"))), ["a2", "a10", "b"]);
    let files = |list: Vec<usize>| list.into_iter().map(|i| report.files[i].name.clone()).collect::<Vec<_>>();
    assert_eq!(files(report.folder_files(0, false)), ["root.wav"]);
    assert_eq!(files(report.folder_files(0, true)), ["root.wav", "a.wav", "b1.wav"]);
    let b = build_base(&json!({"rootId": 0, "tracks": [{"id": 1, "title": "Night Shift", "artist": "Maren Vos", "fileName": "n.wav", "path": "/m/n.wav"}], "crates": [], "memberships": [], "snapshot": {}}));
    let track = b.tracks.get(&1);
    assert!(file_matches(&file("Night Shift.wav", 0), track, "maren night"));
    assert!(!file_matches(&file("x.wav", 0), None, "maren"));
}
