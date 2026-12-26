//! The beatgrid functions, from tests/js/grid.test.mjs (the plan-text parts move with planText).

use super::grid::*;
use super::{apply_plan, build_base};
use serde_json::json;

fn close(a: f64, b: f64, eps: f64) {
    assert!((a - b).abs() < eps, "{a} ≈ {b}");
}

fn m(pos: f64, beats: i64) -> Marker {
    Marker { pos, beats, bpm: None }
}

fn last(pos: f64, bpm: f64) -> Marker {
    Marker { pos, beats: 0, bpm: Some(bpm) }
}

#[test]
fn grids_compare_as_the_file_stores_them() {
    let a = vec![last(0.029, 126.0)];
    assert!(same_grid(Some(&a), Some(&[last(f64::from(0.029f32), 126.0)])));
    assert!(!same_grid(Some(&a), Some(&[last(0.0291, 126.0)])));
    assert!(!same_grid(Some(&a), Some(&[last(0.029, 126.5)])));
    assert!(!same_grid(Some(&[m(0.0, 4), last(2.0, 120.0)]), Some(&[m(0.0, 8), last(2.0, 120.0)])));
    assert!(same_grid(None, None) && !same_grid(Some(&a), None));
}

#[test]
fn only_grids_serato_can_use_are_kept() {
    assert_eq!(clean_grid(&json!([{ "pos": -0.05, "bpm": 128, "extra": 1 }])), Some(vec![last(-0.05, 128.0)]));
    for bad in [
        json!([]),
        json!(null),
        json!([{ "pos": 0.1 }]),
        json!([{ "pos": 0.1, "bpm": 500 }]),
        json!([{ "pos": 2, "beats": 4 }, { "pos": 1, "bpm": 120 }]),
        json!([{ "pos": 0, "beats": 0 }, { "pos": 1, "bpm": 120 }]),
    ] {
        assert_eq!(clean_grid(&bad), None, "{bad}");
    }
}

#[test]
fn moving_a_grid_moves_every_marker() {
    let file = vec![m(0.5, 64), last(30.6, 127.5)];
    let moved = shift_grid(&file, 0.012);
    close(moved[0].pos, 0.512, 1e-9);
    close(moved[1].pos, 30.612, 1e-9);
    assert_eq!(moved[0].beats, 64);
    assert_eq!(grid_shift_ms(Some(&moved), Some(&file)), Some(12.0));
    assert_eq!(grid_shift_ms(Some(&shift_grid(&file, -0.0031)), Some(&file)), Some(-3.1));
    assert_eq!(grid_shift_ms(Some(&[m(0.512, 64), last(30.7, 127.5)]), Some(&file)), None);
    assert_eq!(grid_shift_ms(Some(&[last(0.5, 127.5)]), Some(&file)), None);
    assert_eq!(grid_bpm(&file, 10.0), Some(60.0 * 64.0 / 30.1));
    assert_eq!(grid_bpm(&file, 40.0), Some(127.5));
}

#[test]
fn the_first_beat_can_be_any_spot() {
    let grid = vec![last(0.046, 126.0)];
    let moved = first_beat_grid(&grid, 45.77).unwrap();
    close(moved[0].pos, 45.77, 1e-9);
    assert_eq!(moved[0].bpm, Some(126.0));
    let beats = grid_beats(&moved, 45.0, 46.5, 2000);
    let first = beats.iter().find(|b| b.1 == 0).unwrap();
    close(first.0, 45.77, 1e-9);
    assert!(beats.iter().any(|b| b.1 < 0), "beats before the first are numbered below 0");
    assert_eq!(first_beat_grid(&[m(0.0, 4), last(2.0, 120.0)], 1.0), None);
}

#[test]
fn beats_count_from_the_first_marker() {
    let grid = vec![last(10.0, 120.0)];
    assert_eq!(beat_at(&grid, 10.0), Some(0));
    assert_eq!(beat_at(&grid, 10.49), Some(0));
    assert_eq!(beat_at(&grid, 10.5), Some(1));
    assert_eq!(beat_at(&grid, 9.99), Some(-1));
    assert_eq!(beat_at(&grid, 9.5), Some(-1));
    assert_eq!(beat_at(&grid, 9.49), Some(-2));
    assert_eq!(beat_at(&[], 1.0), None);
    // tempo changes: 4 beats of 0.5 s, then 120 BPM from 2.0
    let two = vec![m(0.0, 4), last(2.0, 120.0)];
    assert_eq!(beat_at(&two, 1.99), Some(3));
    assert_eq!(beat_at(&two, 2.0), Some(4));
    assert_eq!(beat_at(&two, 2.5), Some(5));
    // as grid_beats numbers them
    for (t, n) in grid_beats(&two, 0.0, 5.0, 100) {
        assert_eq!(beat_at(&two, t), Some(n));
    }
}

#[test]
fn units_count_one_up_from_the_first_beat_and_minus_one_down_before_it() {
    assert_eq!(beat_label(0, 8), (1, 1));
    assert_eq!(beat_label(4, 8), (1, 5));
    assert_eq!(beat_label(7, 8), (1, 8));
    assert_eq!(beat_label(8, 8), (2, 1));
    assert_eq!(beat_label(-1, 8), (-1, 8));
    assert_eq!(beat_label(-8, 8), (-1, 1));
    assert_eq!(beat_label(-9, 8), (-2, 8));
    assert_eq!(beat_label(5, 4), (2, 2));
    assert_eq!(beat_label(-3, 4), (-1, 2));
}

#[test]
fn snapping_keeps_every_beat() {
    let grid = vec![last(0.5, 120.0)];
    close(nearest_beat(10.27, Some(&grid)).unwrap(), 10.5, 1e-9);
    let moved = first_beat_grid(&grid, nearest_beat(11.02, Some(&grid)).unwrap()).unwrap();
    let before: Vec<f64> = grid_beats(&grid, 0.0, 20.0, 2000).iter().map(|b| b.0).collect();
    for (i, b) in grid_beats(&moved, 0.0, 20.0, 2000).iter().enumerate() {
        close(b.0, before[i], 1e-9);
    }
    assert!(grid_beats(&moved, 10.9, 11.1, 2000).iter().any(|b| (b.0 - 11.0).abs() < 1e-9 && b.1 == 0));
    assert_eq!(cue_ms_at(10.27, 0.0, Some(&grid), true), 10500);
    assert_eq!(cue_ms_at(10.27, 0.0, Some(&shift_grid(&grid, 0.02)), true), 10520);
}

#[test]
fn the_plans_grid_replaces_the_files() {
    let base = build_base(&json!({ "rootId": 0, "tracks": [{ "id": 1, "title": "A", "artist": "B", "fileName": "a.mp3", "path": "/m/a.mp3" }], "crates": [], "memberships": [], "snapshot": {} }));
    let file = vec![last(0.029, 126.0)];
    let fv = grid_to_value(&file);
    let changes = vec![
        json!({ "id": "a", "at": 1, "ops": [{ "type": "setGrid", "asset": 1, "value": grid_to_value(&shift_grid(&file, 0.004)), "was": fv }] }),
        json!({ "id": "b", "at": 2, "ops": [{ "type": "setGrid", "asset": 1, "value": grid_to_value(&shift_grid(&file, 0.012)), "was": fv }] }),
    ];
    let eff = apply_plan(&base, &changes);
    assert!(eff.issues.is_empty());
    close(super::analysis::grid_of(&eff, 1, Some(&file)).unwrap()[0].pos, 0.041, 1e-9);
    assert_eq!(super::analysis::grid_of(&eff, 2, Some(&file)), Some(&file));
    let bad = apply_plan(&base, &[json!({ "id": "a", "ops": [{ "type": "setGrid", "asset": 1, "value": [{ "pos": 0.5, "beats": 0 }, { "pos": 32.5, "bpm": 120 }], "was": fv }] })]);
    assert_eq!(bad.issues.len(), 1);
}

#[test]
fn bar_markers_are_added_moved_and_removed() {
    let grid = vec![last(0.5, 120.0)];
    let (two, at) = add_grid_marker(&grid, 33.2).unwrap();
    assert_eq!(at, 1);
    assert_eq!(two, vec![m(0.5, 64), last(32.5, 120.0)]);
    let before = grid_beats(&grid, 0.0, 60.0, 2000);
    for (i, b) in grid_beats(&two, 0.0, 60.0, 2000).iter().enumerate() {
        close(b.0, before[i].0, 1e-9);
        assert_eq!(b.1, before[i].1);
    }
    assert_eq!(add_grid_marker(&two, 10.4).unwrap().0, vec![m(0.5, 20), m(10.5, 44), last(32.5, 120.0)]);
    assert_eq!(add_grid_marker(&[last(8.5, 120.0)], 2.6), Some((vec![m(2.5, 12), last(8.5, 120.0)], 0)));
    assert_eq!(add_grid_marker(&[last(1.5, 120.0)], 0.2), Some((vec![last(1.5, 120.0)], 0)));
    assert_eq!(add_grid_marker(&two, 32.9).unwrap(), (two.clone(), 1));
    assert_eq!(add_grid_marker(&[], 3.0), None);

    let g3 = vec![m(0.5, 64), m(32.5, 32), last(48.5, 120.0)];
    let moved = move_grid_marker(&g3, 1, 32.6).unwrap();
    assert_eq!(moved.iter().map(|x| x.pos).collect::<Vec<_>>(), vec![0.5, 32.6, 48.5]);
    close(grid_bpm(&moved, 10.0).unwrap(), 60.0 * 64.0 / 32.1, 1e-9);
    close(grid_bpm(&moved, 40.0).unwrap(), 60.0 * 32.0 / 15.9, 1e-9);
    assert_eq!(grid_bpm(&move_grid_marker(&g3, 2, 48.7).unwrap(), 50.0), Some(120.0));
    assert_eq!(move_grid_marker(&g3, 1, 48.6), None);
    assert_eq!(move_grid_marker(&g3, 1, 0.6), None);
    assert_eq!(move_grid_marker(&[last(0.5, 120.0)], 0, 0.52), Some(vec![last(0.52, 120.0)]));

    let g4 = vec![m(0.5, 64), m(32.6, 32), last(48.5, 120.0)];
    assert_eq!(remove_grid_marker(&g4, 1), Some(vec![m(0.5, 96), last(48.5, 120.0)]));
    let l = remove_grid_marker(&g4, 2).unwrap();
    assert_eq!(l.len(), 2);
    close(l[1].bpm.unwrap(), 60.0 * 32.0 / 15.9, 1e-9);
    assert_eq!(remove_grid_marker(&g4, 0), Some(vec![m(32.6, 32), last(48.5, 120.0)]));
    assert_eq!(remove_grid_marker(&[last(0.5, 120.0)], 0), None);
}

#[test]
fn a_typed_tempo() {
    let one = vec![last(0.046, 125.92)];
    assert_eq!(set_grid_tempo(&one, 90.0, 126.0), Some(vec![last(0.046, 126.0)]));
    assert_eq!(set_grid_tempo(&one, 0.0, 19.0), None);
    assert_eq!(set_grid_tempo(&one, 0.0, 401.0), None);
    assert_eq!(set_grid_tempo(&one, 0.0, f64::NAN), None);
    let two = vec![m(0.0, 64), m(32.0, 64), last(62.0, 128.0)];
    let got = set_grid_tempo(&two, 10.0, 124.0).unwrap();
    close(got[1].pos, 60.0 * 64.0 / 124.0, 1e-9);
    assert_eq!(got[2].pos, 62.0);
    close(grid_bpm(&got, 10.0).unwrap(), 124.0, 1e-9);
    assert!(grid_bpm(&got, 40.0) < grid_bpm(&two, 40.0));
    assert_eq!(set_grid_tempo(&two, 70.0, 127.0).unwrap()[2], last(62.0, 127.0));
    assert_eq!(set_grid_tempo(&two, 10.0, 30.0), None);
}

/// From tests/js/wave.test.mjs: the beats the waveform draws, and Serato's time against the player's.
#[test]
fn the_beats_of_a_one_marker_grid_go_back_to_0_and_on_past_the_marker() {
    let grid = vec![last(1.0, 120.0)]; // a beat every 0.5 s, first marker at 1 s
    assert_eq!(grid_beats(&grid, 0.0, 2.2, 10_000), vec![(0.0, -2), (0.5, -1), (1.0, 0), (1.5, 1), (2.0, 2)]);
    assert_eq!(grid_beats(&[], 0.0, 10.0, 10_000), vec![]);
}

#[test]
fn a_grid_with_several_markers_counts_beats_across_them() {
    let grid = vec![m(1.0, 4), last(3.0, 60.0)]; // 1 → 3: four beats of 0.5 s, then a beat a second
    let beats = grid_beats(&grid, 2.6, 6.1, 10_000);
    assert_eq!(beats, vec![(3.0, 4), (4.0, 5), (5.0, 6), (6.0, 7)]);
    assert_eq!(beats.iter().filter(|b| b.1 % 4 == 0).count(), 1); // the second marker starts bar 2
    assert_eq!(grid_beats(&grid, 0.0, 100.0, 10).len(), 10); // capped
}

#[test]
fn a_cue_set_by_ear_goes_into_seratos_time() {
    let grid = vec![last(0.5, 120.0)]; // Serato hears a beat at 10.0 s where the player is at 9.962 s
    assert_eq!(cue_ms_at(9.962, 38.0, Some(&grid), false), 10000);
    assert_eq!(cue_ms_at(9.9, 38.0, Some(&grid), true), 10000); // snapped in Serato's time: 9.938 → beat 10.0
    close(to_player_time(10.0, 38.0), 9.962, 1e-9);
    close(to_serato_time(to_player_time(3.21, 38.0), 38.0), 3.21, 1e-9);
    assert_eq!(cue_ms_at(12.3456, 0.0, None, true), 12346); // no grid: where it was heard
    assert_eq!(to_player_time(5.0, 0.0), 5.0);
    assert_eq!(cue_ms_at(0.01, 38.0, Some(&grid), false), 48);
    assert_eq!(cue_ms_at(-1.0, 0.0, None, false), 0);
}
