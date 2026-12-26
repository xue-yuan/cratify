//! Genre, comment, color, hot cues and beatgrids written into music files built byte by byte in the
//! layouts found in a real library (MP3 / WAV / AIFF with ID3 tags, and M4A), from
//! tests/test_filetags.py, tests/test_cues.py and tests/test_grid.py (the file part).

use super::serato::{CUE_NAME_MAX, CUE_SLOTS, Cue, CueEdits, Marker, entries, s32_decode, s32_encode};
use super::*;
use crate::backend::testlib::*;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};

const WHITE: u32 = 0xFFFFFF;

fn tags(path: &str) -> (String, String, Option<u32>) {
    read_tags(path).unwrap()
}

fn tag_edit(genre: Option<&str>, comment: Option<&str>, color: Option<u32>) -> Edit {
    Edit { genre: genre.map(str::to_string), comment: comment.map(str::to_string), color, ..Edit::default() }
}

/// Plans and writes an edit.
fn edit(path: &str, e: &Edit) -> Plan {
    let plan = plan_edit(path, e).unwrap();
    super::write(&plan).unwrap();
    plan
}

fn bytes(path: &str) -> Vec<u8> {
    std::fs::read(path).unwrap()
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn s(text: &str) -> String {
    text.to_string()
}

/// The data of the file's first GEOB frame with this description.
fn geob_data(path: &str, desc: &[u8]) -> Option<Vec<u8>> {
    let Tag::Id3(t) = read_tag(path).unwrap() else { panic!("an ID3 tag") };
    t.geobs(desc).first().map(|&(k, at)| t.frames[k].data[at..].to_vec())
}

fn m4a_tag(path: &str) -> mp4::M4a {
    let Tag::M4a(m) = read_tag(path).unwrap() else { panic!("an M4A file") };
    m
}

// ---------- genre, comment and color (test_filetags.py) ----------

#[test]
fn serato32_round_trips() {
    for c in [0xFF99FF, 0x99FFFF, 0xBBBBBB, 0xFFFFFF, 0x000000, 0x123456] {
        assert_eq!(s32_decode(&s32_encode(c)), c);
    }
}

#[test]
fn mp3_tags_are_written_in_place_and_the_audio_is_untouched() {
    let dir = tmp_dir("ft");
    for version in [3, 4] {
        let tag = id3(&Id3Opts { version, ..Id3Opts::default() });
        let path = put(&dir, &format!("v{version}.mp3"), &[tag.clone(), audio()].concat());
        assert_eq!(tags(&path), (s("House"), s("https://open.spotify.com/track/x"), Some(0x99FFFF)));
        let plan = edit(&path, &tag_edit(Some("Tech House"), Some("開場用"), Some(0xFF9999)));
        assert!(plan.pieces.is_none());
        let data = bytes(&path);
        assert_eq!(data.len(), tag.len() + audio().len());
        assert_eq!(data[tag.len()..], audio()[..]);
        assert_eq!(tags(&path), (s("Tech House"), s("開場用"), Some(0xFF9999)));
        // the older Serato block got the same color
        let t = id3::Id3::parse(&data[..tag.len()]).unwrap();
        let [(k, at)] = t.geobs(b"Serato Markers_")[..] else { panic!("one Markers_ block") };
        assert_eq!(s32_decode(&t.frames[k].data[at + 6 + 14 * 22..at + 10 + 14 * 22]), 0xFF9999);
    }
}

#[test]
fn every_empty_description_comment_is_set_and_eng_is_added() {
    let dir = tmp_dir("ft");
    let tag = id3(&Id3Opts { comments: vec![("XXX", "", "spotify"), ("eng", "iTunNORM", " 0000"), ("eng", "ID3v1 Comment", "spotify")], ..Id3Opts::default() });
    let path = put(&dir, "c.mp3", &[tag, audio()].concat());
    edit(&path, &tag_edit(None, Some(""), None));
    let t = id3::Id3::parse(&bytes(&path)).unwrap();
    let comms: HashMap<([u8; 3], String), String> = t.comms().unwrap().into_iter().map(|(_, lang, desc, text)| ((lang, desc), text)).collect();
    assert_eq!(comms[&(*b"XXX", s(""))], "");
    assert_eq!(comms[&(*b"eng", s(""))], "");
    assert_eq!(comms[&(*b"eng", s("iTunNORM"))], " 0000"); // other comments are left alone
    assert_eq!(comms[&(*b"eng", s("ID3v1 Comment"))], "spotify");
    assert_eq!(tags(&path).1, "");
}

#[test]
fn a_tag_without_room_is_rebuilt_and_the_audio_copied_after_it() {
    let dir = tmp_dir("ft");
    let path = put(&dir, "full.mp3", &[id3(&Id3Opts { padding: 0, ..Id3Opts::default() }), audio()].concat());
    let plan = edit(&path, &tag_edit(None, Some(&"a much longer comment than the room the tag has left ".repeat(3)), None));
    assert!(plan.pieces.is_some());
    let data = bytes(&path);
    assert!(data.ends_with(&audio()));
    assert_eq!(data.len() as u64, plan.size);
    assert!(tags(&path).1.starts_with("a much longer"));
}

#[test]
fn unusual_tags_are_refused_and_left_alone() {
    let dir = tmp_dir("ft");
    let mut unsync = id3(&Id3Opts::default());
    unsync[5] = 0x80;
    let mut short = id3(&Id3Opts { padding: 0, ..Id3Opts::default() });
    let n = id3::syncsafe(&short[6..10]).unwrap() - 3; // the last frame runs past the tag
    short[6..10].copy_from_slice(&id3::to_syncsafe(n).unwrap());
    let cases = [("unsync.mp3", [unsync, audio()].concat()), ("none.mp3", audio()), ("x.flac", [b"fLaC".to_vec(), audio()].concat()), ("short.mp3", [short, audio()].concat())];
    for (name, data) in cases {
        let path = put(&dir, name, &data);
        assert!(plan_edit(&path, &tag_edit(Some("x"), None, None)).is_err(), "{name}");
        assert_eq!(bytes(&path), data, "{name}");
    }
}

#[test]
fn a_file_changed_after_planning_is_not_written() {
    let dir = tmp_dir("ft");
    let path = put(&dir, "late.mp3", &[id3(&Id3Opts::default()), audio()].concat());
    let plan = plan_edit(&path, &tag_edit(Some("Techno"), None, None)).unwrap();
    std::fs::write(&path, [id3(&Id3Opts { genre: Some("Trance"), ..Id3Opts::default() }), audio()].concat()).unwrap();
    assert!(super::write(&plan).is_err());
    assert_eq!(tags(&path).0, "Trance");
}

#[test]
fn no_serato_data_means_the_color_cannot_go_into_the_file() {
    let dir = tmp_dir("ft");
    let path = put(&dir, "plain.mp3", &[id3(&Id3Opts { color: None, ..Id3Opts::default() }), audio()].concat());
    let plan = edit(&path, &tag_edit(Some("House"), None, Some(0xFF9999)));
    assert!(plan.warnings.contains(&"noSeratoData"));
    assert_eq!(tags(&path), (s("House"), s("https://open.spotify.com/track/x"), None));
}

#[test]
fn wav_and_aiff() {
    let dir = tmp_dir("ft");
    for (name, big) in [("a.wav", false), ("a.aif", true)] {
        let path = put(&dir, name, &riff(&id3(&Id3Opts::default()), big));
        let size = bytes(&path).len();
        edit(&path, &tag_edit(Some("Bass House"), Some(""), Some(0x9999FF)));
        let data = bytes(&path);
        assert_eq!(data.len(), size, "{name}");
        assert!(find(&data, &audio()).is_some(), "{name}");
        assert_eq!(tags(&path), (s("Bass House"), s(""), Some(0x9999FF)), "{name}");
    }
}

#[test]
fn wav_whose_id3_chunk_must_grow_at_the_end() {
    let dir = tmp_dir("ft");
    let path = put(&dir, "grow.wav", &riff(&id3(&Id3Opts { padding: 0, ..Id3Opts::default() }), false));
    let plan = edit(&path, &tag_edit(None, Some(&"x".repeat(300)), None));
    let data = bytes(&path);
    assert_eq!(u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize, data.len() - 8); // the RIFF size follows
    assert!(find(&data, &audio()).is_some());
    assert_eq!(tags(&path).1, "x".repeat(300));
    assert_eq!(data.len() as u64, plan.size);
}

#[test]
fn m4a_uses_the_free_atom_and_the_audio_does_not_move() {
    let dir = tmp_dir("ft");
    let data = m4a_tags(0xBBFF99, 2000, "Dance / Pop");
    let path = put(&dir, "a.m4a", &data);
    assert_eq!(tags(&path), (s("Dance / Pop"), s(""), Some(0xBBFF99)));
    edit(&path, &tag_edit(Some("Afro House"), Some("opener"), Some(0xFF99DD)));
    let new = bytes(&path);
    assert_eq!(new.len(), data.len());
    assert_eq!(find(&new, b"mdat"), find(&data, b"mdat"));
    assert!(new.ends_with(&audio()));
    assert_eq!(tags(&path), (s("Afro House"), s("opener"), Some(0xFF99DD)));
    edit(&path, &tag_edit(Some(""), Some(""), None));
    assert_eq!(tags(&path), (s(""), s(""), Some(0xFF99DD)));
}

#[test]
fn undoing_an_m4a_edit_gives_back_the_original_file() {
    let dir = tmp_dir("ft");
    let mut data = m4a_tags(0xBBFF99, 2000, "Dance / Pop");
    let ilst = find(&data, b"ilst").unwrap();
    let k = ilst + find(&data[ilst..], b"free").unwrap();
    let size = u32::from_be_bytes(data[k - 4..k].try_into().unwrap()) as usize;
    data[k + 4..k - 4 + size].fill(1); // padding filled with 0x01, as some taggers write it
    let path = put(&dir, "undo.m4a", &data);
    edit(&path, &tag_edit(Some("Hip-Hop/Rap"), Some("test"), Some(0x9999FF)));
    edit(&path, &tag_edit(Some("Dance / Pop"), Some(""), Some(0xBBFF99)));
    assert_eq!(bytes(&path), data);
}

#[test]
fn m4a_without_room_is_written_again_with_room() {
    // (m4a_without_room_is_written_again_and_the_chunk_offsets_follow_the_audio checks the offsets)
    let dir = tmp_dir("ft");
    let path = put(&dir, "tight.m4a", &m4a_tags(0xBBFF99, 8, "Dance / Pop"));
    let plan = edit(&path, &tag_edit(None, Some("a comment that does not fit in eight bytes"), None));
    assert!(plan.pieces.is_some());
    assert_eq!(tags(&path).1, "a comment that does not fit in eight bytes");
    assert!(bytes(&path).ends_with(&audio()));
}

#[test]
fn batch_backs_up_writes_and_restores() {
    let dir = tmp_dir("ft");
    let a = put(&dir, "a.mp3", &[id3(&Id3Opts::default()), audio()].concat());
    let b = put(&dir, "b.m4a", &m4a_tags(0xBBFF99, 2000, "Dance / Pop"));
    let c = put(&dir, "c.flac", &[b"fLaC".to_vec(), audio()].concat());
    let originals: Vec<(String, Vec<u8>)> = [&a, &b, &c].iter().map(|p| (p.to_string(), bytes(p))).collect();
    let items: Vec<Map<String, Value>> = [
        json!({"asset": 1, "path": a, "song": "A", "genre": "Techno", "color": null}),
        json!({"asset": 2, "path": b, "song": "B", "comments": "x"}),
        json!({"asset": 3, "path": c, "song": "C", "genre": "x"}),
    ]
    .into_iter()
    .map(|v| v.as_object().unwrap().clone())
    .collect();
    let (plans, skipped) = plan_files(&items);
    assert_eq!(skipped.iter().map(|s| s["song"].as_str().unwrap()).collect::<Vec<_>>(), ["C"]);
    let backup = dir.join("backup").join("files");
    backup_files(&plans.iter().map(|(_, p)| p.path.clone()).collect::<Vec<_>>(), &backup).unwrap();
    let (written, failed) = write_files(plans, &backup);
    assert_eq!((written.len(), failed.len()), (2, 0));
    assert_eq!(tags(&a).2, Some(NO_COLOR)); // "no color" is white in the file, as Serato writes it
    assert_eq!(tags(&b).1, "x");
    let manifest: Value = serde_json::from_slice(&std::fs::read(backup.join(MANIFEST)).unwrap()).unwrap();
    assert_eq!(manifest.as_array().unwrap().len(), 2);
    let (mut restored, failed) = restore_files(&backup, None);
    restored.sort();
    let mut want = vec![a.clone(), b.clone()];
    want.sort();
    assert_eq!((restored, failed.len()), (want, 0));
    for (p, data) in originals {
        assert_eq!(bytes(&p), data, "{p}");
    }
}

// ---------- hot cues (test_cues.py) ----------

fn c(ms: i64, color: u32, name: &str) -> Option<Cue> {
    Some(Cue { ms, color: i64::from(color), name: name.into() })
}

fn edits<const N: usize>(list: [(i64, Option<Cue>); N]) -> CueEdits {
    list.into_iter().collect()
}

fn plan_cues(path: &str, edits: CueEdits, was: CueEdits, color: Option<u32>) -> Result<Plan, TagError> {
    plan_edit(path, &Edit { cues: Some(CuesEdit { edits, was, color }), ..Edit::default() })
}

fn write_cues(path: &str, edits: CueEdits, was: CueEdits, color: Option<u32>) -> Plan {
    let plan = plan_cues(path, edits, was, color).unwrap();
    super::write(&plan).unwrap();
    plan
}

/// slot -> (ms, color, name), as read back.
fn cues(path: &str) -> BTreeMap<i64, (i64, u32, String)> {
    read_cues(path).unwrap()["cues"].as_array().unwrap().iter().map(|c| (c["slot"].as_i64().unwrap(), (c["ms"].as_i64().unwrap(), c["color"].as_u64().unwrap() as u32, c["name"].as_str().unwrap().to_string()))).collect()
}

fn want<const N: usize>(list: [(i64, i64, u32, &str); N]) -> BTreeMap<i64, (i64, u32, String)> {
    list.into_iter().map(|(slot, ms, color, name)| (slot, (ms, color, name.to_string()))).collect()
}

/// An MP3 whose Markers2 block has these entries (newer layout, white).
fn mp3_with(entries: &[Vec<u8>], grid: Option<&[u8]>) -> Vec<u8> {
    mp3(Some(&blob(&payload(entries, WHITE, true), false)), None, grid, 1500)
}

/// The decoded Markers2 payload of an MP3.
fn markers2_payload(path: &str) -> Vec<u8> {
    let raw = geob_data(path, b"Serato Markers2").unwrap();
    let text = raw[2..].split(|&b| b == 0).next().unwrap();
    b64::decode_laid_out(text).unwrap()
}

#[test]
fn cues_are_read_with_the_beatgrid() {
    let dir = tmp_dir("cue");
    let path = put(&dir, "a.mp3", &mp3_with(&[cue(0, 1133, RED, ""), cue(2, 52823, BLUE, "Drop")], Some(&grid_data(0.029, 126.0))));
    let got = read_cues(&path).unwrap();
    assert_eq!(cues(&path), want([(0, 1133, RED, ""), (2, 52823, BLUE, "Drop")]));
    assert_eq!(got["block"], json!(true));
    assert!((got["grid"][0]["pos"].as_f64().unwrap() - 0.029).abs() < 5e-6);
    assert_eq!(got["grid"][0]["bpm"], json!(126.0));
}

#[test]
fn serato_runs_behind_the_player_on_mp3s_with_a_gapless_info_frame() {
    let dir = tmp_dir("cue");
    let tag = {
        let m = mp3(None, None, None, 1500);
        m[..m.len() - audio().len()].to_vec()
    };
    let shift = |first: &[u8], gap: &[u8]| read_cues(&put(&dir, "s.mp3", &[&tag[..], gap, first, &audio()].concat())).unwrap()["shiftMs"].as_f64().unwrap();
    let close = |a: f64, b: f64| assert!((a - b).abs() < 0.005, "{a} ≈ {b}");
    let stereo_44k = [&[0xffu8, 0xfb, 0x90, 0x00][..], &[0; 32]].concat(); // MPEG-1 layer III, 128 kb/s, 44.1 kHz, side info of 32 bytes
    close(shift(&[&stereo_44k[..], b"Info"].concat(), b""), 1681.0 / 44.1); // 38.1 ms
    close(shift(&[&stereo_44k[..], b"Xing"].concat(), &[0; 7]), 1681.0 / 44.1); // zeros before the frame
    close(shift(&[&[0xffu8, 0xfb, 0x94, 0xc0][..], &[0; 17], b"Info"].concat(), b""), 1681.0 / 48.0); // mono, 48 kHz
    close(shift(&[&[0xffu8, 0xfa, 0x90, 0x00][..], &[0; 2 + 32], b"Info"].concat(), b""), 1681.0 / 44.1); // with a CRC after the header
    assert_eq!(shift(&[&stereo_44k[..], &[0; 4]].concat(), b""), 0.0); // a plain audio frame first
    assert_eq!(shift(b"", b""), 0.0); // no frame found
    let m4a_path = put(&dir, "s.m4a", &m4a(b"", 3000, false));
    assert_eq!(read_cues(&m4a_path).unwrap()["shiftMs"], json!(0.0));
}

#[test]
fn set_change_and_remove_in_place_keeping_everything_else() {
    let dir = tmp_dir("cue");
    for newer in [true, false] {
        let data = payload(&[cue(0, 1000, RED, ""), cue(3, 9000, 0xCCCC00, "Out"), loop_entry()], 0x99FFFF, newer);
        let path = put(&dir, "a.mp3", &mp3(Some(&blob(&data, false)), None, None, 1500));
        let before = bytes(&path);
        let plan = write_cues(&path, edits([(1, c(5000, ORANGE, "Build")), (3, None), (0, c(1200, RED, ""))]), CueEdits::new(), None);
        assert!(plan.pieces.is_none()); // fits: patched in place
        let after = bytes(&path);
        assert_eq!(after.len(), before.len());
        assert!(after.ends_with(&audio()));
        assert_eq!(cues(&path), want([(0, 1200, RED, ""), (1, 5000, ORANGE, "Build")]));
        let new = markers2_payload(&path);
        let names: Vec<Vec<u8>> = entries(&new).unwrap().into_iter().map(|e| e.0).collect();
        // The cues stay where they were among the other entries; LOOP, COLOR and BPMLOCK are untouched.
        let expected: Vec<&[u8]> = if newer { vec![b"COLOR", b"BPMLOCK", b"CUE", b"CUE", b"LOOP"] } else { vec![b"COLOR", b"CUE", b"CUE", b"LOOP", b"BPMLOCK"] };
        assert_eq!(names, expected.iter().map(|n| n.to_vec()).collect::<Vec<_>>(), "newer {newer}");
        assert!(find(&new, &loop_entry()).is_some());
        assert_eq!(tags(&path).2, Some(0x99FFFF));
        assert!(new.ends_with(&[0])); // the byte after the last entry is kept
    }
}

#[test]
fn undoing_an_edit_gives_back_the_same_bytes() {
    let dir = tmp_dir("cue");
    for eq in [false, true] {
        let path = put(&dir, "a.mp3", &mp3(Some(&blob(&payload(&[cue(0, 1000, RED, "Intro")], WHITE, true), eq)), None, None, 1500));
        let original = bytes(&path);
        write_cues(&path, edits([(5, c(3000, 0xCC00CC, ""))]), CueEdits::new(), None);
        assert_ne!(bytes(&path), original);
        write_cues(&path, edits([(5, None)]), CueEdits::new(), None);
        assert_eq!(bytes(&path), original, "eq {eq}"); // layout ('=' or not, lines of 72) as Serato's
    }
}

#[test]
fn a_block_that_outgrows_its_padding_grows() {
    let dir = tmp_dir("cue");
    let path = put(&dir, "a.mp3", &mp3_with(&[], None));
    let name = "x".repeat(CUE_NAME_MAX);
    write_cues(&path, (0..CUE_SLOTS).map(|s| (s, c(1000 * s, RED, &name))).collect(), CueEdits::new(), None);
    assert_eq!(cues(&path), (0..CUE_SLOTS).map(|s| (s, (1000 * s, RED, name.clone()))).collect());
    assert!(bytes(&path).ends_with(&audio()));
}

#[test]
fn the_older_block_keeps_the_first_five_slots_in_step() {
    let dir = tmp_dir("cue");
    let markers = blob(&payload(&[cue(0, 1133, RED, ""), cue(1, 8515, ORANGE, "")], WHITE, true), false);
    let path = put(&dir, "a.mp3", &mp3(Some(&markers), Some(&v1_id3(&[(0, 1133, RED), (1, 8515, ORANGE)], WHITE)), None, 1500));
    write_cues(&path, edits([(0, None), (2, c(52823, BLUE, "n")), (6, c(99000, PURPLE, ""))]), CueEdits::new(), None);
    assert_eq!(geob_data(&path, b"Serato Markers_").unwrap(), v1_id3(&[(1, 8515, ORANGE), (2, 52823, BLUE)], WHITE)); // slot 6 is not in the older block
    assert_eq!(cues(&path), want([(1, 8515, ORANGE, ""), (2, 52823, BLUE, "n"), (6, 99000, PURPLE, "")]));
}

#[test]
fn an_older_block_in_an_unknown_layout_is_not_touched() {
    let dir = tmp_dir("cue");
    let mut odd = v1_id3(&[], WHITE);
    odd[6..28].fill(1);
    let path = put(&dir, "a.mp3", &mp3(Some(&blob(&payload(&[], WHITE, true), false)), Some(&odd), None, 1500));
    assert!(plan_cues(&path, edits([(0, c(1, RED, ""))]), CueEdits::new(), None).is_err());
}

#[test]
fn a_file_without_cue_data_gets_a_block_like_serato_starts_one() {
    let dir = tmp_dir("cue");
    let path = put(&dir, "a.mp3", &mp3(None, None, None, 1500));
    write_cues(&path, edits([(0, c(2500, RED, ""))]), CueEdits::new(), Some(0xFF99FF));
    assert_eq!(cues(&path), want([(0, 2500, RED, "")]));
    assert_eq!(tags(&path).2, Some(0xFF99FF)); // the song's color starts the block
    assert_eq!(geob_data(&path, b"Serato Markers2").unwrap().len(), 470);
    assert_eq!(geob_data(&path, b"Serato Markers_"), None); // Serato 4 only starts the newer one
    let path = put(&dir, "b.mp3", &mp3(None, None, None, 1500));
    write_cues(&path, edits([(0, c(2500, RED, ""))]), CueEdits::new(), None);
    assert_eq!(tags(&path).2, Some(NO_COLOR));
}

#[test]
fn a_cue_changed_in_serato_meanwhile_is_not_overwritten() {
    let dir = tmp_dir("cue");
    let path = put(&dir, "a.mp3", &mp3_with(&[cue(0, 1000, RED, "")], None));
    let e = plan_cues(&path, edits([(0, None)]), edits([(0, c(900, RED, ""))]), None).unwrap_err();
    assert_eq!(e.kind, "cueChanged");
    assert!(plan_cues(&path, edits([(0, c(5, RED, ""))]), edits([(0, None)]), None).is_err()); // the page thought the slot was empty
    plan_cues(&path, edits([(0, None)]), edits([(0, c(1000, RED, ""))]), None).unwrap();
}

#[test]
fn wav_with_an_id3_chunk() {
    let dir = tmp_dir("cue");
    let wav = write_wav(&dir.join("a.wav"), 0.2);
    add_id3_chunk(&wav, None);
    let path = wav.to_string_lossy().into_owned();
    let sound = bytes(&path)[44..1000].to_vec();
    write_cues(&path, edits([(3, c(100, 0xCCCC00, "Vox"))]), CueEdits::new(), None);
    assert_eq!(cues(&path)[&3], (100, 0xCCCC00, s("Vox")));
    assert_eq!(bytes(&path)[44..1000], sound[..]);
}

#[test]
fn m4a_both_blocks_are_edited_in_their_own_layout() {
    let dir = tmp_dir("cue");
    let v2 = freeform(b"markersv2", &serato_b64(&[M4A_V2_HEAD, &blob(&payload(&[cue(0, 0, RED, ""), cue(1, 13336, ORANGE, "")], WHITE, true), false)].concat()));
    let v1 = freeform(b"markers", &serato_b64(&[M4A_V1_HEAD, &v1_m4a(&[(0, 0, RED), (1, 13336, ORANGE)], 0x99FFFF)].concat()));
    let path = put(&dir, "a.m4a", &m4a(&[v1, v2].concat(), 3000, false));
    let size = bytes(&path).len();
    let plan = write_cues(&path, edits([(1, None), (4, c(26672, 0x00CC00, "Break"))]), CueEdits::new(), None);
    assert!(plan.pieces.is_none());
    assert_eq!(bytes(&path).len(), size);
    assert_eq!(cues(&path), want([(0, 0, RED, ""), (4, 26672, 0x00CC00, "Break")]));
    let (_, text, _, data) = m4a_tag(&path).serato_item(b"markers", mp4::V1_HEAD).unwrap().unwrap();
    assert_eq!(data, v1_m4a(&[(0, 0, RED), (4, 26672, 0x00CC00)], 0x99FFFF));
    assert!(text.ends_with(b"\n"));
    assert!(bytes(&path).ends_with(&audio()));
}

#[test]
fn m4a_without_cue_data_gets_markersv2_among_seratos_items() {
    let dir = tmp_dir("cue");
    let items = [freeform(b"autgain", b"AAAA\n"), freeform(b"overview", b"AAAA\n")].concat();
    let path = put(&dir, "a.m4a", &m4a(&items, 3000, false));
    write_cues(&path, edits([(0, c(1500, RED, ""))]), CueEdits::new(), Some(0x99FFFF));
    assert_eq!(cues(&path), want([(0, 1500, RED, "")]));
    let m = m4a_tag(&path);
    let names: Vec<Vec<u8>> = m.items.iter().filter(|it| &it[4..8] == b"----").map(|it| mp4::freeform_name(it).unwrap().1).collect();
    assert_eq!(names, [b"autgain".to_vec(), b"markersv2".to_vec(), b"overview".to_vec()]);
    assert_eq!(m.color().unwrap(), Some(0x99FFFF));
    let (_, text, _, data) = m.serato_item(b"markersv2", mp4::V2_HEAD).unwrap().unwrap();
    assert_eq!(data.len(), 470);
    assert_eq!(text, serato_b64(&[M4A_V2_HEAD, &data].concat()));
}

#[test]
fn m4a_without_room_is_written_again_and_the_chunk_offsets_follow_the_audio() {
    let dir = tmp_dir("cue");
    let path = put(&dir, "a.m4a", &m4a(b"", 16, true));
    let before = bytes(&path);
    let offsets = stco_offsets(&before);
    let chunks: Vec<Vec<u8>> = offsets.iter().map(|&o| before[o..o + 64].to_vec()).collect();
    let plan = write_cues(&path, edits([(0, c(1500, RED, ""))]), CueEdits::new(), None);
    assert!(plan.pieces.is_some());
    let after = bytes(&path);
    assert_eq!(after.len() as u64, plan.size);
    let moved = stco_offsets(&after);
    assert_eq!(moved.iter().map(|&o| after[o..o + 64].to_vec()).collect::<Vec<_>>(), chunks); // each offset still points at its audio
    assert_eq!(offsets.iter().zip(&moved).map(|(a, b)| b - a).collect::<HashSet<_>>().len(), 1);
    assert!(after.ends_with(&audio()));
    assert_eq!(cues(&path), want([(0, 1500, RED, "")]));
    // Room was left for later edits: the next one is written in place.
    assert!(write_cues(&path, edits([(1, c(3000, ORANGE, "Next"))]), CueEdits::new(), None).pieces.is_none());
}

#[test]
fn m4a_beatgrid_with_one_character_too_many() {
    let dir = tmp_dir("cue");
    let mut grid = b64(&[M4A_GRID_HEAD, &grid_data(0.5, 128.0)].concat(), false);
    grid.push(b'A');
    let path = put(&dir, "a.m4a", &m4a(&freeform(b"beatgrid", &grid), 3000, false));
    assert_eq!(read_cues(&path).unwrap()["grid"][0]["bpm"], json!(128.0));
}

#[test]
fn cue_data_cratify_cannot_read_still_gives_the_beatgrid() {
    let dir = tmp_dir("cue");
    let path = put(&dir, "a.mp3", &mp3_with(&[entry(b"CUE", b"\x00\x01")], Some(&grid_data(0.029, 126.0))));
    let got = read_cues(&path).unwrap();
    assert_eq!(got["cues"], json!([]));
    assert!(got.get("error").is_some()); // no cue editing
    assert_eq!(got["grid"][0]["bpm"], json!(126.0));
}

#[test]
fn unusable_cues_are_refused() {
    let dir = tmp_dir("cue");
    let path = put(&dir, "a.mp3", &mp3_with(&[], None));
    for e in [edits([(8, c(1, RED, ""))]), edits([(0, c(-1, RED, ""))]), edits([(0, c(1, RED, &"x".repeat(65)))])] {
        assert!(plan_cues(&path, e.clone(), CueEdits::new(), None).is_err(), "{e:?}");
    }
}

// ---------- beatgrids (test_grid.py) ----------

fn grid(v: Value) -> Vec<Marker> {
    grid_from_json(&v).unwrap()
}

fn grid_now(path: &str) -> Option<Vec<Marker>> {
    grid_from_json(&read_cues(path).unwrap()["grid"])
}

fn plan_grid(path: &str, value: Value, was: Option<Vec<Marker>>) -> Result<Plan, TagError> {
    plan_edit(path, &Edit { grid: Some(GridEdit { value: grid(value), was }), ..Edit::default() })
}

/// Moves the grid from what the file has now to `value`.
fn move_grid(path: &str, value: Value) -> Plan {
    let plan = plan_grid(path, value, grid_now(path)).unwrap();
    super::write(&plan).unwrap();
    plan
}

fn raw_grid(path: &str) -> Vec<u8> {
    geob_data(path, b"Serato BeatGrid").unwrap()
}

/// Where two files of the same length differ.
fn diff_span(a: &[u8], b: &[u8]) -> usize {
    let diff: Vec<usize> = a.iter().zip(b).enumerate().filter(|(_, (x, y))| x != y).map(|(i, _)| i).collect();
    assert!(!diff.is_empty());
    diff[diff.len() - 1] - diff[0]
}

#[test]
fn moving_a_grid_changes_only_its_position_in_place() {
    let dir = tmp_dir("grid");
    let before = mp3_with(&[cue(0, 1000, RED, "")], Some(&grid_data(0.029, 126.0)));
    let path = put(&dir, "a.mp3", &before);
    let plan = move_grid(&path, json!([{"pos": 0.041, "bpm": 126.0}]));
    assert!(plan.pieces.is_none()); // same length: patched in place
    let after = bytes(&path);
    assert_eq!(after.len(), before.len());
    assert!(after.ends_with(&audio()));
    let got = read_cues(&path).unwrap();
    assert_eq!(got["grid"], json!([{"pos": f32_of(0.041), "bpm": 126.0}]));
    assert_eq!(got["cues"], json!([{"slot": 0, "ms": 1000, "color": RED, "name": ""}])); // cues do not move with it
    assert!(diff_span(&before, &after) <= 3); // only the four bytes of the position differ
}

#[test]
fn the_bytes_after_the_markers_and_the_beats_between_them_are_kept() {
    let dir = tmp_dir("grid");
    let path = put(&dir, "a.mp3", &mp3_with(&[], Some(&two_markers(0.5, 64, 30.6, 127.5, b"9"))));
    move_grid(&path, json!([{"pos": 0.52, "beats": 64}, {"pos": 30.62, "bpm": 127.5}]));
    assert_eq!(raw_grid(&path), two_markers(0.52, 64, 30.62, 127.5, b"9"));
}

#[test]
fn moving_it_back_gives_back_the_same_bytes() {
    let dir = tmp_dir("grid");
    let before = mp3_with(&[], Some(&grid_data(0.029, 126.0)));
    let path = put(&dir, "a.mp3", &before);
    let was = read_cues(&path).unwrap()["grid"].clone();
    move_grid(&path, json!([{"pos": 1.934, "bpm": 126.0}]));
    move_grid(&path, was);
    assert_eq!(bytes(&path), before);
}

#[test]
fn a_marker_added_grows_the_grid_and_keeps_the_tail_byte() {
    let dir = tmp_dir("grid");
    let path = put(&dir, "a.mp3", &mp3_with(&[cue(0, 1000, RED, "")], Some(&grid_data(0.5, 120.0))));
    let value = json!([{"pos": 0.5, "beats": 64}, {"pos": 32.5, "bpm": 120.0}]); // a bar marker 16 bars in
    move_grid(&path, value.clone());
    assert!(bytes(&path).ends_with(&audio()));
    assert_eq!(read_cues(&path).unwrap()["grid"], value);
    let tail = grid_data(0.5, 120.0)[grid_data(0.5, 120.0).len() - 1..].to_vec();
    assert_eq!(raw_grid(&path), two_markers(0.5, 64, 32.5, 120.0, &tail));
    assert_eq!(read_cues(&path).unwrap()["cues"], json!([{"slot": 0, "ms": 1000, "color": RED, "name": ""}]));
}

#[test]
fn markers_moved_and_removed() {
    let dir = tmp_dir("grid");
    let path = put(&dir, "a.mp3", &mp3_with(&[], Some(&two_markers(0.5, 64, 30.6, 127.5, b"9"))));
    move_grid(&path, json!([{"pos": 0.5, "beats": 64}, {"pos": 30.7, "bpm": 127.5}])); // the earlier stretch gets slower
    assert_eq!(raw_grid(&path), two_markers(0.5, 64, 30.7, 127.5, b"9"));
    let bpm = f32_of(60.0 * 64.0 / (f32_of(30.7) - 0.5)); // the earlier stretch goes on to the end
    let one = json!([{"pos": 0.5, "bpm": bpm}]);
    move_grid(&path, one.clone());
    assert_eq!(read_cues(&path).unwrap()["grid"], one);
    assert_eq!(raw_grid(&path), [&b"\x01\x00"[..], &be32(1), &0.5f32.to_be_bytes(), &(bpm as f32).to_be_bytes(), b"9"].concat());
}

#[test]
fn a_typed_tempo_changes_only_the_tempo_in_place() {
    let dir = tmp_dir("grid");
    let before = mp3_with(&[], Some(&grid_data(0.046, 125.92)));
    let path = put(&dir, "a.mp3", &before);
    let plan = move_grid(&path, json!([{"pos": 0.046, "bpm": 126.0}]));
    assert!(plan.pieces.is_none());
    assert_eq!(read_cues(&path).unwrap()["grid"], json!([{"pos": f32_of(0.046), "bpm": 126.0}]));
    let after = bytes(&path);
    assert_eq!(after.len(), before.len());
    assert!(diff_span(&before, &after) <= 3); // only the four bytes of the tempo
}

#[test]
fn unusable_grids_are_refused() {
    let dir = tmp_dir("grid");
    let path = put(&dir, "a.mp3", &mp3_with(&[], Some(&two_markers(0.5, 64, 30.6, 127.5, b"7"))));
    let was = grid_now(&path);
    let mut many: Vec<Value> = (0..64).map(|i| json!({"pos": 0.5 + f64::from(i), "beats": 2})).collect(); // 65 markers
    many.push(json!({"pos": 70.0, "bpm": 120.0}));
    for value in [
        json!([]),
        json!([{"pos": 30.6, "beats": 64}, {"pos": 0.5, "bpm": 127.5}]), // not rising
        json!([{"pos": 0.5, "beats": 0}, {"pos": 30.6, "bpm": 127.5}]),  // no beats between the markers
        json!([{"pos": 0.5, "beats": 64}, {"pos": 30.6, "bpm": 500.0}]), // no such tempo
        json!([{"pos": -61.0, "bpm": 127.5}]),
        Value::Array(many),
    ] {
        assert!(plan_grid(&path, value.clone(), was.clone()).is_err(), "{value}");
    }
}

#[test]
fn a_grid_changed_in_serato_meanwhile_is_not_overwritten() {
    let dir = tmp_dir("grid");
    let path = put(&dir, "a.mp3", &mp3_with(&[], Some(&grid_data(0.029, 126.0))));
    let e = plan_grid(&path, json!([{"pos": 0.04, "bpm": 126.0}]), Some(grid(json!([{"pos": 0.5, "bpm": 126.0}])))).unwrap_err();
    assert_eq!(e.kind, "gridChanged");
}

#[test]
fn a_grid_locked_in_serato_is_not_touched() {
    let dir = tmp_dir("grid");
    let path = put(&dir, "a.mp3", &mp3(Some(&blob(&locked_payload(), false)), None, Some(&grid_data(0.029, 126.0)), 1500));
    assert_eq!(read_cues(&path).unwrap()["gridLocked"], json!(true));
    let e = plan_grid(&path, json!([{"pos": 0.04, "bpm": 126.0}]), grid_now(&path)).unwrap_err();
    assert_eq!(e.kind, "gridLocked");
    let other = put(&dir, "b.mp3", &mp3_with(&[], Some(&grid_data(0.029, 126.0))));
    assert_eq!(read_cues(&other).unwrap()["gridLocked"], json!(false));
}

#[test]
fn a_file_without_a_grid_is_refused() {
    let dir = tmp_dir("grid");
    let path = put(&dir, "a.mp3", &mp3_with(&[], None));
    let e = plan_grid(&path, json!([{"pos": 0.04, "bpm": 126.0}]), None).unwrap_err();
    assert!(["gridChanged", "noGrid"].contains(&e.kind), "{}", e.kind);
}

#[test]
fn m4a_grid_is_moved_in_seratos_layout() {
    let dir = tmp_dir("grid");
    let item = |pos: f32| {
        let g = grid_data(pos, 128.0);
        freeform(b"beatgrid", &serato_b64(&[M4A_GRID_HEAD, &g[..g.len() - 1]].concat())) // M4A grids have no tail byte
    };
    let before = m4a(&item(0.25), 3000, false);
    let path = put(&dir, "a.m4a", &before);
    let plan = move_grid(&path, json!([{"pos": 0.2635, "bpm": 128.0}]));
    assert!(plan.pieces.is_none());
    let after = bytes(&path);
    assert_eq!(after.len(), before.len());
    assert!(after.ends_with(&audio()));
    assert_eq!(read_cues(&path).unwrap()["grid"], json!([{"pos": f32_of(0.2635), "bpm": 128.0}]));
    assert!(find(&after, &item(0.2635)).is_some());
}

#[test]
fn m4a_marker_added_in_seratos_layout() {
    let dir = tmp_dir("grid");
    let g = grid_data(0.25, 128.0);
    let path = put(&dir, "a.m4a", &m4a(&freeform(b"beatgrid", &serato_b64(&[M4A_GRID_HEAD, &g[..g.len() - 1]].concat())), 3000, false));
    let value = json!([{"pos": 0.25, "beats": 32}, {"pos": 15.25, "bpm": 128.0}]);
    move_grid(&path, value.clone());
    let after = bytes(&path);
    assert!(after.ends_with(&audio()));
    assert_eq!(read_cues(&path).unwrap()["grid"], value);
    assert!(find(&after, &freeform(b"beatgrid", &serato_b64(&[M4A_GRID_HEAD, &two_markers(0.25, 32, 15.25, 128.0, b"")].concat()))).is_some());
}

#[test]
fn m4a_grid_with_one_character_too_many_is_not_touched() {
    let dir = tmp_dir("grid");
    let mut text = b64(&[M4A_GRID_HEAD, &grid_data(0.5, 128.0)].concat(), false);
    text.push(b'A');
    let path = put(&dir, "a.m4a", &m4a(&freeform(b"beatgrid", &text), 3000, false));
    let before = bytes(&path);
    let refused = match plan_grid(&path, json!([{"pos": 0.6, "bpm": 128.0}]), grid_now(&path)) {
        Err(_) => true,
        Ok(plan) => super::write(&plan).is_err(),
    };
    assert!(refused);
    assert_eq!(bytes(&path), before);
}

#[test]
fn cues_and_grid_in_one_edit() {
    let dir = tmp_dir("grid");
    let path = put(&dir, "a.mp3", &mp3_with(&[], Some(&grid_data(0.029, 126.0))));
    let e = Edit {
        cues: Some(CuesEdit { edits: edits([(1, c(2000, RED, ""))]), was: edits([(1, None)]), color: None }),
        grid: Some(GridEdit { value: grid(json!([{"pos": 0.05, "bpm": 126.0}])), was: grid_now(&path) }),
        ..Edit::default()
    };
    edit(&path, &e);
    let got = read_cues(&path).unwrap();
    assert_eq!(got["grid"][0]["pos"], json!(f32_of(0.05)));
    assert_eq!(got["cues"].as_array().unwrap().iter().map(|c| c["ms"].as_i64().unwrap()).collect::<Vec<_>>(), [2000]);
}
