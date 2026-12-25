//! planText, from tests/js/plan_text.test.mjs.

use super::plan_text::*;
use super::{Base, apply_plan, build_base};
use serde_json::{Value, json};

fn base() -> Base {
    build_base(&json!({
        "rootId": 0,
        "tracks": [
            { "id": 1, "title": "Night Shift", "artist": "Maren Vos", "fileName": "night.wav", "path": "/m/night.wav" },
            { "id": 2, "title": "", "artist": "", "fileName": "loop.wav", "path": "/m/loop.wav" }
        ],
        "crates": [
            { "id": 10, "name": "House", "parent": 0, "order": 1 },
            { "id": 11, "name": "Opening", "parent": 10, "order": 2 },
            { "id": 12, "name": "Techno", "parent": 0, "order": 3 }
        ],
        "memberships": [[11, 1]],
        "snapshot": {}
    }))
}

fn quality(id: i64) -> Option<String> {
    Some(if id == 1 { "WAV 24-bit".into() } else { "?".into() })
}

/// op_text of op `oi` of change `ci`, with the names recorded at that step.
fn step(changes: &[Value], ci: usize, oi: usize) -> String {
    crate::i18n::set_zh(false);
    let b = base();
    let eff = apply_plan(&b, changes);
    let ctx = Ctx { base: &b, eff: &eff, changes, quality: &quality };
    op_text(&ctx, &changes[ci]["ops"][oi], eff.step_names.get(&(ci, oi)))
}

fn alone(op: Value) -> String {
    crate::i18n::set_zh(false);
    let b = base();
    let eff = apply_plan(&b, &[]);
    let ctx = Ctx { base: &b, eff: &eff, changes: &[], quality: &quality };
    op_text(&ctx, &op, None)
}

fn title(change: Value) -> String {
    crate::i18n::set_zh(false);
    let b = base();
    let changes = vec![change];
    let eff = apply_plan(&b, &[]);
    let ctx = Ctx { base: &b, eff: &eff, changes: &changes, quality: &quality };
    change_title(&ctx, 0)
}

#[test]
fn songs_and_crates_are_named_from_the_library() {
    crate::i18n::set_zh(false);
    let b = base();
    let eff = apply_plan(&b, &[]);
    let ctx = Ctx { base: &b, eff: &eff, changes: &[], quality: &quality };
    assert_eq!(track_name(&ctx, &json!(1)), "Maren Vos – Night Shift");
    assert_eq!(track_name(&ctx, &json!(2)), "loop.wav");
    assert_eq!(crate_name(&ctx, &json!(11)), "House › Opening");
}

#[test]
fn each_step_names_crates_as_they_are_at_that_step() {
    crate::i18n::set_zh(false);
    let changes = vec![
        json!({ "id": "a", "ops": [{ "type": "add", "crate": 11, "asset": 1 }, { "type": "renameCrate", "crate": 10, "name": "Deep House", "from": "House" }] }),
        json!({ "id": "b", "ops": [{ "type": "add", "crate": 11, "asset": 2 }, { "type": "moveCrate", "crate": 11, "parent": 12 }, { "type": "remove", "crate": 11, "asset": 2 }] }),
    ];
    assert_eq!(step(&changes, 0, 0), "Add to \"House › Opening\": Maren Vos – Night Shift");
    assert_eq!(step(&changes, 0, 1), "Rename \"House\" → \"Deep House\"");
    assert_eq!(step(&changes, 1, 0), "Add to \"Deep House › Opening\": loop.wav");
    assert_eq!(step(&changes, 1, 1), "Move \"Deep House › Opening\" under \"Techno\"");
    assert_eq!(step(&changes, 1, 2), "Remove from \"Techno › Opening\": loop.wav");
    let merged = vec![json!({ "id": "a", "ops": [{ "type": "mergeCrate", "from": 11, "into": 12 }] })];
    assert_eq!(step(&merged, 0, 0), "Merge \"House › Opening\" into \"Techno\"");
    let created = vec![json!({ "id": "a", "ops": [{ "type": "createCrate", "id": "new-x", "name": "Closing", "parent": 10 }, { "type": "deleteCrate", "crate": "new-x" }] })];
    assert_eq!(step(&created, 0, 1), "Delete crate \"House › Closing\"");
    let moved = vec![json!({ "id": "a", "ops": [{ "type": "moveCrate", "crate": 11, "parent": 12 }, { "type": "moveCrate", "crate": 12, "parent": 0, "before": 10, "reorder": true }] })];
    assert_eq!(step(&moved, 0, 0), "Move \"House › Opening\" under \"Techno\"");
    assert_eq!(step(&moved, 0, 1), "Reorder: \"Techno\" before \"House\"");
}

#[test]
fn reasons_titles_and_older_plans() {
    crate::i18n::set_zh(false);
    assert_eq!(reason_text("cleanup.duplicate"), "Duplicate");
    assert_eq!(reason_text("重複"), "重複");
    assert_eq!(
        alone(json!({ "type": "removeTrack", "asset": 1, "reason": "common.missingFile" })),
        "Remove from the Serato library (file kept): Maren Vos – Night Shift (Missing file)"
    );
    assert_eq!(
        alone(json!({ "type": "removeTrack", "asset": 1, "reason": "common.reject", "deleteFile": true })),
        "Reject (remove from Serato, move the file to the Trash): Maren Vos – Night Shift"
    );
    assert_eq!(title(json!({ "title": { "key": "cleanup.removeMissing", "n": 1 }, "ops": [] })), "Remove 1 missing song");
    assert_eq!(title(json!({ "title": { "key": "cleanup.removeMissing", "n": 3 }, "ops": [] })), "Remove 3 missing songs");
    assert_eq!(
        title(json!({ "title": { "key": "sort.addedTo", "params": { "name": "Night Shift", "crate": "House" }, "extra": [{ "key": "sort.removedFromSource" }] }, "ops": [] })),
        "\"Night Shift\" → House (removed from the source)"
    );
    assert_eq!(
        title(json!({ "title": { "key": "cleanup.mergeDuplicatesChange", "params": { "title": "Night Shift", "quality": { "quality": 1 } } }, "ops": [] })),
        "Merge duplicates: Night Shift (keep WAV 24-bit)"
    );
    assert_eq!(
        title(json!({ "title": { "fromOp": true }, "ops": [{ "type": "moveCrate", "crate": 12, "parent": 0, "before": 10, "reorder": true }] })),
        "Reorder: \"Techno\" before \"House\""
    );
    assert_eq!(title(json!({ "label": "「Night Shift」→ House", "ops": [] })), "「Night Shift」→ House");
    let renames = vec![json!({ "id": "r", "ops": [{ "type": "renameCrate", "crate": 12, "name": "Tekno", "text": "重新命名「Techno」→「Tekno」" }] })];
    assert_eq!(step(&renames, 0, 0), "Rename \"Techno\" → \"Tekno\"");
    assert_eq!(alone(json!({ "type": "deleteCrate", "crate": 12, "text": "刪除 crate「Techno」" })), "Delete crate \"Techno\"");
}

#[test]
fn a_crate_name_with_a_slash_reads_as_one_crate() {
    let b = build_base(&json!({
        "rootId": 0, "tracks": [],
        "crates": [
            { "id": 20, "name": "Open Format", "parent": 0, "order": 1 },
            { "id": 21, "name": "Dance / Bass", "parent": 20, "order": 2 },
            { "id": 22, "name": "Dance", "parent": 20, "order": 3 },
            { "id": 23, "name": "Bass", "parent": 22, "order": 4 }
        ],
        "memberships": [], "snapshot": {}
    }));
    let eff = apply_plan(&b, &[]);
    assert_eq!(eff.path_of(&super::Id::Num(21)), "Open Format › Dance / Bass");
    assert_eq!(eff.path_of(&super::Id::Num(23)), "Open Format › Dance › Bass");
}

#[test]
fn grid_change_texts() {
    use super::grid::*;
    crate::i18n::set_zh(false);
    let last = |pos: f64, bpm: f64| Marker { pos, beats: 0, bpm: Some(bpm) };
    let m = |pos: f64, beats: i64| Marker { pos, beats, bpm: None };
    let two = vec![m(0.5, 64), last(32.5, 120.0)];
    let file = vec![last(0.5, 120.0)];
    assert!(grid_change_text(&two, &file).contains("1 → 2"));
    assert!(grid_change_text(&remove_grid_marker(&two, 1).unwrap(), &two).contains("2 → 1"));
    assert!(grid_change_text(&move_grid_marker(&two, 1, 32.6).unwrap(), &two).contains("1 marker moved"));
    assert!(grid_change_text(&shift_grid(&two, 0.003), &two).contains("3.0 ms later"));
    let one = vec![last(0.046, 125.92)];
    assert_eq!(grid_change_text(&set_grid_tempo(&one, 0.0, 126.0).unwrap(), &one), "tempo 125.92 → 126.00 BPM");
}
