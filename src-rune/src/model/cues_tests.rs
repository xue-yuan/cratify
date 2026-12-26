//! Hot cues in the plan, from tests/js/cues.test.mjs: snapping to Serato's beatgrid, the cues a song
//! has after the plan, their text, and carrying cues when duplicates are merged.

use super::analysis::cues_of;
use super::grid::{CueSource, Marker, carry_cues, cue_offset_ms, nearest_beat};
use super::plan_summary::{Ctx as SummaryCtx, Kind, summarize_plan};
use super::plan_text::{Ctx, op_text};
use super::{Cue, FileCue, apply_plan, build_base, changes_after_apply, clean_cue, cue_time};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

fn close(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-9, "{a} ≈ {b}");
}

fn cue(ms: i64, color: u32, name: &str) -> Cue {
    Cue { ms, color, name: name.into() }
}

fn file_cue(slot: usize, ms: i64, color: u32, name: &str) -> FileCue {
    FileCue { slot, cue: cue(ms, color, name) }
}

fn last(pos: f64, bpm: f64) -> Marker {
    Marker { pos, beats: 0, bpm: Some(bpm) }
}

#[test]
fn after_an_apply_cue_and_grid_edits_of_songs_whose_file_was_not_written_stay_in_the_plan() {
    let changes = vec![
        json!({"id": "a", "ops": [{"type": "setTag", "asset": 1, "field": "genre", "value": "House", "was": ""}, {"type": "setCue", "asset": 1, "slot": 0, "value": null, "was": null}]}),
        json!({"id": "b", "ops": [{"type": "setCue", "asset": 2, "slot": 1, "value": null, "was": null}]}),
        json!({"id": "c", "ops": [{"type": "setGrid", "asset": 1, "value": [], "was": []}, {"type": "later", "asset": 2}]}),
    ];
    let shape = |kept: Vec<Value>| -> Vec<(String, Vec<String>)> {
        kept.iter().map(|ch| (ch["id"].as_str().unwrap().into(), ch["ops"].as_array().unwrap().iter().map(|o| o["type"].as_str().unwrap().into()).collect())).collect()
    };
    assert_eq!(shape(changes_after_apply(&changes, &[1])), vec![("a".into(), vec!["setCue".to_string()]), ("c".into(), vec!["setGrid".to_string(), "later".to_string()])]);
    // all written: only what Apply does not do stays
    assert_eq!(changes_after_apply(&changes, &[]).iter().map(|c| c["id"].as_str().unwrap().to_string()).collect::<Vec<_>>(), vec!["c"]);
}

#[test]
fn a_cue_keeps_any_color_it_has_and_its_name_is_cleaned() {
    assert_eq!(clean_cue(&json!({"ms": 5, "color": 0x000000, "name": " Drop "})), Some(cue(5, 0, "Drop")));
    assert_eq!(clean_cue(&json!({"ms": 5, "color": 0xc02626, "name": ""})), Some(cue(5, 0xc02626, "")));
    assert_eq!(clean_cue(&json!({"ms": 5, "color": 0x1000000, "name": ""})), None);
    assert_eq!(clean_cue(&json!({"ms": -1, "color": 0xcc0000, "name": ""})), None);
}

#[test]
fn a_cue_snaps_to_the_nearest_beat_of_a_one_marker_grid_before_and_after_the_marker() {
    let grid = vec![last(0.5, 120.0)]; // a beat every 0.5 s from 0.5 s, and on back to 0
    close(nearest_beat(10.2, Some(&grid)).unwrap(), 10.0);
    close(nearest_beat(10.3, Some(&grid)).unwrap(), 10.5);
    close(nearest_beat(0.1, Some(&grid)).unwrap(), 0.0);
    assert_eq!(nearest_beat(3.0, None), None);
}

#[test]
fn a_grid_with_several_markers_keeps_each_stretch_to_its_own_beat_length() {
    let grid = vec![Marker { pos: 1.0, beats: 4, bpm: None }, last(3.0, 60.0)]; // 1 → 3: four beats of 0.5 s, then a beat a second
    close(nearest_beat(2.2, Some(&grid)).unwrap(), 2.0);
    close(nearest_beat(2.8, Some(&grid)).unwrap(), 3.0);
    close(nearest_beat(4.4, Some(&grid)).unwrap(), 4.0);
    close(nearest_beat(0.3, Some(&grid)).unwrap(), 0.5); // before the first marker the first stretch goes on
}

#[test]
fn the_plans_cues_lay_over_the_files_slot_by_slot() {
    crate::i18n::set_zh(false);
    let base = build_base(&json!({"rootId": 0, "tracks": [{"id": 1, "title": "A", "artist": "B", "fileName": "a.mp3", "path": "/m/a.mp3"}], "crates": [], "memberships": [], "snapshot": {}}));
    let file = vec![file_cue(0, 1000, 0xcc0000, ""), file_cue(2, 5000, 0x0000cc, "Out")];
    let changes = vec![
        json!({"id": "a", "at": 1, "ops": [{"type": "setCue", "asset": 1, "slot": 0, "value": null, "was": {"ms": 1000, "color": 0xcc0000, "name": ""}}]}),
        json!({"id": "b", "at": 2, "ops": [{"type": "setCue", "asset": 1, "slot": 4, "value": {"ms": 61234, "color": 0x00cc00, "name": "Drop"}, "was": null}]}),
    ];
    let eff = apply_plan(&base, &changes);
    let got: Vec<(usize, Cue)> = cues_of(&eff, 1, &file).into_iter().collect();
    assert_eq!(got, vec![(2, cue(5000, 0x0000cc, "Out")), (4, cue(61234, 0x00cc00, "Drop"))]);
    assert_eq!(cue_time(61234), "1:01.2");
    let quality = |_: i64| -> Option<String> { None };
    let ctx = Ctx { base: &base, eff: &eff, changes: &changes, quality: &quality };
    let text = op_text(&ctx, &changes[1]["ops"][0], None);
    assert!(text.contains("B – A") && text.contains("1:01.2"), "{text}");
    let skip = HashSet::new();
    let label = |_: i64| "B – A".to_string();
    let ot = |ci: usize, oi: usize| op_text(&ctx, &changes[ci]["ops"][oi], None);
    let groups = summarize_plan(&SummaryCtx { changes: &changes, base: &base, eff: &eff, skip: &skip, track_label: &label, op_text: &ot });
    let cues = groups.iter().find(|g| matches!(g.kind, Kind::Cues)).expect("a hot cue group");
    assert_eq!(cues.items.len(), 1); // one item per song
    let t = &cues.items[0].text;
    let one = t.find("1 →").expect("slot 1");
    assert!(t[one..].contains("5 → 1:01.2"), "{t}");
}

#[test]
fn merging_duplicates_lines_the_copies_up_by_their_shifts_and_with_the_same_tempo_their_beatgrids() {
    // an MP3 Serato plays 38 ms late and an M4A of the same audio: the same spot is 38 ms earlier in the M4A
    assert_eq!(cue_offset_ms(38.0, None, 0.0, None), -38.0);
    // same tempo: the beats line up (5 ms of encoder delay)
    let beat = 60.0 / 128.0;
    close(cue_offset_ms(0.0, Some(&[last(0.1, 128.0)]), 0.0, Some(&[last(0.105 + 8.0 * beat, 128.0)])), 5.0);
    // far apart (more than 50 ms off the beat) or other tempos: the shifts alone
    assert_eq!(cue_offset_ms(0.0, Some(&[last(0.1, 128.0)]), 0.0, Some(&[last(0.3, 128.0)])), 0.0);
    assert_eq!(cue_offset_ms(0.0, Some(&[last(0.1, 128.0)]), 0.0, Some(&[last(0.105, 126.0)])), 0.0);
}

#[test]
fn merging_duplicates_puts_cues_into_their_own_slot_or_the_first_free_one_never_twice() {
    let keeper: BTreeMap<usize, Cue> = [(0, cue(1000, 0xcc0000, "")), (1, cue(5000, 0xcc8800, ""))].into_iter().collect();
    let from = || CueSource {
        shift_ms: 0.0,
        grid: None,
        cues: vec![
            file_cue(0, 1010, 0xcc0000, ""),     // the keeper has it already (10 ms off)
            file_cue(1, 9000, 0x00cc00, "Drop"), // slot taken: the first free one
            file_cue(4, 20000, 0x0000cc, ""),    // its own slot
        ],
    };
    let got = carry_cues(&[from()], &keeper, 0.0, None);
    assert_eq!(got.moves, vec![(2, cue(9000, 0x00cc00, "Drop")), (4, cue(20000, 0x0000cc, ""))]);
    assert_eq!((got.had, got.full), (1, 0));
    // a second copy with the same cues adds nothing
    assert_eq!(carry_cues(&[from(), from()], &keeper, 0.0, None).moves.len(), 2);
    // a full keeper
    let full: BTreeMap<usize, Cue> = (0..8).map(|s| (s, cue(100_000 + s as i64 * 1000, 0, ""))).collect();
    let got = carry_cues(&[from()], &full, 0.0, None);
    assert_eq!((got.moves.len(), got.had, got.full), (0, 0, 3));
    // shifted into the keeper's time
    let shifted = CueSource { shift_ms: 38.0, ..from() };
    assert_eq!(carry_cues(&[shifted], &BTreeMap::new(), 0.0, None).moves[0].1.ms, 1010 - 38);
}
