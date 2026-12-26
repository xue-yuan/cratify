//! Test helpers (from the Python tests): music files built byte by byte in the layouts found in a
//! real library, and an empty Serato DJ 4 library made with the schema of the Serato DJ on this Mac
//! (read from byte copies; the live files are never opened). Tests that need it pass without
//! checking anything on a Mac without Serato DJ 4.

use super::filetags::serato::s32_encode;
use rusqlite::Connection;
use std::path::{Path, PathBuf};

/// Stands in for the audio: it must come through unchanged.
pub fn audio() -> Vec<u8> {
    (0..=255u8).cycle().take(256 * 64).collect()
}

/// A fresh temporary folder, removed when dropped.
pub struct Tmp(pub PathBuf);

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl std::ops::Deref for Tmp {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

pub fn tmp_dir(label: &str) -> Tmp {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("cratify-test-{}-{label}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Tmp(d)
}

/// Writes a file into dir; its path.
pub fn put(dir: &Path, name: &str, data: &[u8]) -> String {
    let p = dir.join(name);
    std::fs::write(&p, data).unwrap();
    p.to_string_lossy().into_owned()
}

/// Standard base64 (with '=', or without it unless eq).
pub fn b64(data: &[u8], eq: bool) -> Vec<u8> {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut t = Vec::new();
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for k in 0..4 {
            t.push(if k <= c.len() { A[(n >> (18 - 6 * k)) as usize & 63] } else { b'=' });
        }
    }
    if !eq {
        while t.last() == Some(&b'=') {
            t.pop();
        }
    }
    t
}

fn lines72(text: &[u8], end_nl: bool) -> Vec<u8> {
    let mut out = Vec::new();
    for (i, c) in text.chunks(72).enumerate() {
        if i > 0 && !end_nl {
            out.push(b'\n');
        }
        out.extend_from_slice(c);
        if end_nl {
            out.push(b'\n');
        }
    }
    out
}

fn ljust(mut v: Vec<u8>, n: usize) -> Vec<u8> {
    if v.len() < n {
        v.resize(n, 0);
    }
    v
}

pub fn be32(n: usize) -> [u8; 4] {
    (n as u32).to_be_bytes()
}

/// A Markers2/ID3 entry: name, NUL, length, data.
pub fn entry(name: &[u8], data: &[u8]) -> Vec<u8> {
    [name, b"\x00", &be32(data.len()), data].concat()
}

/// GEOB data of "Serato Markers2" as Serato writes it (with an empty cue in slot 0).
pub fn markers2(color: u32) -> Vec<u8> {
    let payload = [&b"\x01\x01"[..], &entry(b"COLOR", &[&[0u8][..], &color.to_be_bytes()[1..]].concat()), &entry(b"BPMLOCK", &[0]), &entry(b"CUE", &[0u8; 13])].concat();
    ljust([&b"\x01\x01"[..], &lines72(&b64(&payload, false), false)].concat(), 470)
}

/// GEOB data of the older "Serato Markers_": 14 empty entries, the color in serato32.
pub fn markers1(color: u32) -> Vec<u8> {
    let empty = |kind: u8| [&[0x7fu8; 10][..], &[0], &[0x7f; 5], &[0; 4], &[kind], &[0]].concat();
    let mut out = [&b"\x02\x05"[..], &be32(14)].concat();
    for _ in 0..5 {
        out.extend(empty(0));
    }
    for _ in 0..9 {
        out.extend(empty(3));
    }
    out.extend(s32_encode(color));
    out.push(0);
    out
}

fn syncsafe(n: usize) -> [u8; 4] {
    [((n >> 21) & 0x7f) as u8, ((n >> 14) & 0x7f) as u8, ((n >> 7) & 0x7f) as u8, (n & 0x7f) as u8]
}

pub fn frame(version: u8, fid: &[u8], data: &[u8]) -> Vec<u8> {
    let size = if version == 4 { syncsafe(data.len()) } else { be32(data.len()) };
    [fid, &size, b"\x00\x00", data].concat()
}

pub fn geob(desc: &[u8], data: &[u8]) -> Vec<u8> {
    [&b"\x00application/octet-stream\x00\x00"[..], desc, b"\x00", data].concat()
}

fn utf16(text: &str) -> Vec<u8> {
    let mut out = vec![0xff, 0xfe];
    for u in text.encode_utf16() {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out
}

pub struct Id3Opts {
    pub version: u8,
    pub padding: usize,
    pub genre: Option<&'static str>,
    pub comments: Vec<(&'static str, &'static str, &'static str)>,
    pub color: Option<u32>,
    pub v1: bool,
}

impl Default for Id3Opts {
    fn default() -> Id3Opts {
        Id3Opts { version: 4, padding: 600, genre: Some("House"), comments: vec![("XXX", "", "https://open.spotify.com/track/x")], color: Some(0x99FFFF), v1: true }
    }
}

/// An ID3v2 tag: a title, the genre, the comments and Serato's blocks.
pub fn id3(o: &Id3Opts) -> Vec<u8> {
    let enc = |t: &str| -> Vec<u8> { if o.version == 4 { [&[3u8][..], t.as_bytes()].concat() } else { [&[1u8][..], &utf16(t)].concat() } };
    let mut frames = frame(o.version, b"TIT2", &enc("A song"));
    if let Some(g) = o.genre {
        frames.extend(frame(o.version, b"TCON", &enc(g)));
    }
    for (lang, desc, text) in &o.comments {
        let d = if o.version == 4 { [desc.as_bytes(), b"\x00"].concat() } else { [&utf16(desc)[..], b"\x00\x00"].concat() };
        frames.extend(frame(o.version, b"COMM", &[&enc("")[..1], lang.as_bytes(), &d, &enc(text)[1..]].concat()));
    }
    if let Some(c) = o.color {
        frames.extend(frame(o.version, b"GEOB", &geob(b"Serato Markers2", &markers2(c))));
        if o.v1 {
            frames.extend(frame(o.version, b"GEOB", &geob(b"Serato Markers_", &markers1(c))));
        }
    }
    [&b"ID3"[..], &[o.version, 0, 0], &syncsafe(frames.len() + o.padding), &frames, &vec![0u8; o.padding]].concat()
}

pub fn atom(typ: &[u8], body: &[u8]) -> Vec<u8> {
    [&be32(8 + body.len())[..], typ, body].concat()
}

pub fn text_item(typ: &[u8], text: &str) -> Vec<u8> {
    atom(typ, &atom(b"data", &[&1u32.to_be_bytes()[..], &0u32.to_be_bytes(), text.as_bytes()].concat()))
}

pub fn freeform(name: &[u8], payload: &[u8]) -> Vec<u8> {
    atom(b"----", &[atom(b"mean", b"\x00\x00\x00\x00com.serato.dj"), atom(b"name", &[&b"\x00\x00\x00\x00"[..], name].concat()), atom(b"data", &[&1u32.to_be_bytes()[..], &0u32.to_be_bytes(), payload].concat())].concat())
}

pub const M4A_V2_HEAD: &[u8] = b"application/octet-stream\x00\x00Serato Markers2\x00";
pub const M4A_V1_HEAD: &[u8] = b"application/octet-stream\x00\x00Serato Markers_\x00";
pub const M4A_GRID_HEAD: &[u8] = b"application/octet-stream\x00\x00Serato BeatGrid\x00";

/// An M4A file (test_filetags.m4a): a title, the genre, both Serato blocks, free room, the audio.
pub fn m4a_tags(color: u32, free: usize, genre: &str) -> Vec<u8> {
    let trimmed: Vec<u8> = {
        let m = markers2(color);
        let end = m.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
        m[..end].to_vec()
    };
    let v2 = b64(&[M4A_V2_HEAD, &trimmed].concat(), false);
    let v1 = b64(&[M4A_V1_HEAD, b"\x02\x05", &be32(14), &vec![0u8; 14 * 19], &[0], &color.to_be_bytes()[1..]].concat(), false);
    let ilst = atom(b"ilst", &[text_item(b"\xa9nam", "A song"), text_item(b"\xa9gen", genre), freeform(b"markers", &v1), freeform(b"markersv2", &v2)].concat());
    let meta = atom(b"meta", &[&b"\x00\x00\x00\x00"[..], &atom(b"hdlr", &[0; 25]), &ilst, &atom(b"free", &vec![0u8; free - 8])].concat());
    let moov = atom(b"moov", &[atom(b"mvhd", &[0; 100]), atom(b"udta", &meta)].concat());
    [atom(b"ftyp", b"M4A \x00\x00\x00\x00"), moov, atom(b"mdat", &audio())].concat()
}

/// A WAV (or AIFF, big) file with this ID3 chunk last.
pub fn riff(tag: &[u8], big: bool) -> Vec<u8> {
    let n = |v: usize| if big { (v as u32).to_be_bytes() } else { (v as u32).to_le_bytes() };
    let a = audio();
    let mut chunks = [&(if big { b"COMM" } else { b"fmt " })[..], &n(16), &[0; 16]].concat();
    chunks.extend([&(if big { b"SSND" } else { b"data" })[..], &n(a.len()), &a].concat());
    chunks.extend([&(if big { b"ID3 " } else { b"id3 " })[..], &n(tag.len()), tag].concat());
    if tag.len() & 1 == 1 {
        chunks.push(0);
    }
    [&(if big { b"FORM" } else { b"RIFF" })[..], &n(4 + chunks.len()), if big { b"AIFF" } else { b"WAVE" }, &chunks].concat()
}

// ---- hot cues (test_cues.py) ----

pub const RED: u32 = 0xCC0000;
pub const ORANGE: u32 = 0xCC8800;
pub const BLUE: u32 = 0x0000CC;
pub const PURPLE: u32 = 0x8800CC;

pub fn cue(slot: u8, ms: u32, color: u32, name: &str) -> Vec<u8> {
    entry(b"CUE", &[&[0u8, slot][..], &ms.to_be_bytes(), &[0], &color.to_be_bytes()[1..], &[0, 0], name.as_bytes(), &[0]].concat())
}

pub fn loop_entry() -> Vec<u8> {
    let data: Vec<u8> = (0..21).map(|i| u8::from_str_radix(&"0000000200c8000232c8ffffffff0027aae1000000"[2 * i..2 * i + 2], 16).unwrap()).collect();
    entry(b"LOOP", &data)
}

/// A Markers2 payload: COLOR, BPMLOCK, then the entries (older Serato: COLOR, entries, BPMLOCK).
pub fn payload(entries: &[Vec<u8>], color: u32, newer: bool) -> Vec<u8> {
    let head = entry(b"COLOR", &[&[0u8][..], &color.to_be_bytes()[1..]].concat());
    let lock = entry(b"BPMLOCK", &[0]);
    let body = entries.concat();
    let mid = if newer { [lock, body].concat() } else { [body, lock].concat() };
    [&b"\x01\x01"[..], &head, &mid, &[0]].concat()
}

/// GEOB data of Markers2: 01 01 + base64 in lines of 72 ('=' kept if eq), NUL-padded to 470 bytes.
pub fn blob(data: &[u8], eq: bool) -> Vec<u8> {
    ljust([&b"\x01\x01"[..], &lines72(&b64(data, eq), false)].concat(), 470)
}

/// The older "Serato Markers_" GEOB data with these cue slots (0–4) set, as Serato writes it.
pub fn v1_id3(cues: &[(u8, u32, u32)], color: u32) -> Vec<u8> {
    let mut out = [&b"\x02\x05"[..], &be32(14)].concat();
    for slot in 0..14u8 {
        match cues.iter().find(|c| c.0 == slot) {
            Some(&(_, ms, c)) => out.extend([&[0u8][..], &s32_encode(ms), &[0x7f; 5], &[0], &[0x7f; 5], &s32_encode(c), &[1, 0]].concat()),
            None => out.extend([&[0x7fu8; 10][..], &[0], &[0x7f; 5], &[0; 4], &[if slot < 5 { 0 } else { 3 }], &[0]].concat()),
        }
    }
    out.extend(s32_encode(color));
    out.push(0);
    out
}

pub fn grid_data(pos: f32, bpm: f32) -> Vec<u8> {
    [&b"\x01\x00"[..], &be32(1), &pos.to_be_bytes(), &bpm.to_be_bytes(), &[0]].concat()
}

/// An MP3 (test_cues.mp3): an ID3v2.4 tag with these Serato blocks, then the audio.
pub fn mp3(markers2: Option<&[u8]>, v1: Option<&[u8]>, grid: Option<&[u8]>, padding: usize) -> Vec<u8> {
    let mut frames = frame(4, b"TIT2", b"\x03A song");
    if let Some(m) = markers2 {
        frames.extend(frame(4, b"GEOB", &geob(b"Serato Markers2", m)));
    }
    if let Some(v) = v1 {
        frames.extend(frame(4, b"GEOB", &geob(b"Serato Markers_", v)));
    }
    if let Some(g) = grid {
        frames.extend(frame(4, b"GEOB", &geob(b"Serato BeatGrid", g)));
    }
    [&b"ID3\x04\x00\x00"[..], &syncsafe(frames.len() + padding), &frames, &vec![0u8; padding], &audio()].concat()
}

/// Serato's layout for its M4A items: base64 with '=', lines of 72, each ending in a newline.
pub fn serato_b64(data: &[u8]) -> Vec<u8> {
    lines72(&b64(data, true), true)
}

pub fn v1_m4a(cues: &[(u8, u32, u32)], color: u32) -> Vec<u8> {
    let mut out = [&b"\x02\x05"[..], &be32(14)].concat();
    for slot in 0..14u8 {
        match cues.iter().find(|c| c.0 == slot) {
            Some(&(_, ms, c)) => out.extend([&ms.to_be_bytes()[..], &[0xff; 4], &[0], &[0xff; 4], &[0], &c.to_be_bytes()[1..], &[1, 0]].concat()),
            None => out.extend([&[0xffu8; 8][..], &[0], &[0xff; 4], &[0], &[0; 3], &[if slot < 5 { 0 } else { 3 }], &[0]].concat()),
        }
    }
    out.push(0);
    out.extend_from_slice(&color.to_be_bytes()[1..]);
    out
}

/// An M4A file (test_cues.m4a): moov (with one track whose chunk offsets point into mdat, if
/// `track`) before mdat.
pub fn m4a(items: &[u8], free: usize, track: bool) -> Vec<u8> {
    let ilst = atom(b"ilst", &[&text_item(b"\xa9nam", "A song")[..], items].concat());
    let meta = atom(b"meta", &[&b"\x00\x00\x00\x00"[..], &atom(b"hdlr", &[0; 25]), &ilst, &atom(b"free", &vec![0u8; free - 8])].concat());
    let ftyp = atom(b"ftyp", b"M4A \x00\x00\x00\x00");
    let build = |offsets: &[usize]| {
        let trak = if track {
            let body: Vec<u8> = [&b"\x00\x00\x00\x00"[..], &be32(offsets.len())].concat().into_iter().chain(offsets.iter().flat_map(|o| be32(*o))).collect();
            atom(b"trak", &atom(b"mdia", &atom(b"minf", &atom(b"stbl", &atom(b"stco", &body)))))
        } else {
            Vec::new()
        };
        atom(b"moov", &[atom(b"mvhd", &[0; 100]), trak, atom(b"udta", &meta)].concat())
    };
    let moov = build(&[0, 0, 0]);
    let at = ftyp.len() + moov.len() + 8; // where the audio starts inside mdat
    let moov = build(&[at, at + 4096, at + 8192]);
    [ftyp, moov, atom(b"mdat", &audio())].concat()
}

pub fn stco_offsets(data: &[u8]) -> Vec<usize> {
    let i = data.windows(4).position(|w| w == b"stco").unwrap();
    let n = u32::from_be_bytes(data[i + 8..i + 12].try_into().unwrap()) as usize;
    (0..n).map(|k| u32::from_be_bytes(data[i + 12 + 4 * k..i + 16 + 4 * k].try_into().unwrap()) as usize).collect()
}

/// A grid with a tempo change: marker 1 with the beats to marker 2, marker 2 with the tempo (and a tail).
pub fn two_markers(pos1: f32, beats: u32, pos2: f32, bpm: f32, tail: &[u8]) -> Vec<u8> {
    [&b"\x01\x00"[..], &be32(2), &pos1.to_be_bytes(), &beats.to_be_bytes(), &pos2.to_be_bytes(), &bpm.to_be_bytes(), tail].concat()
}

pub fn locked_payload() -> Vec<u8> {
    [&b"\x01\x01"[..], &entry(b"COLOR", b"\x00\xff\xff\xff"), &entry(b"BPMLOCK", b"\x01"), &[0]].concat()
}

/// struct.unpack(">f", struct.pack(">f", v))[0]
pub fn f32_of(v: f64) -> f64 {
    f64::from(v as f32)
}

// ---- WAV files and the Serato fixture (serato_fixture.py, test_apply_files.py) ----

/// A short silent 16-bit stereo WAV file (macOS afinfo reads it like any song), dated 2023-11-14.
pub fn write_wav(path: &Path, seconds: f64) -> PathBuf {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let frames = (44_100.0 * seconds) as usize;
    let data_len = frames * 4;
    let mut w = Vec::with_capacity(44 + data_len);
    w.extend(b"RIFF");
    w.extend(((36 + data_len) as u32).to_le_bytes());
    w.extend(b"WAVEfmt ");
    w.extend(16u32.to_le_bytes());
    w.extend(1u16.to_le_bytes());
    w.extend(2u16.to_le_bytes());
    w.extend(44_100u32.to_le_bytes());
    w.extend((44_100u32 * 4).to_le_bytes());
    w.extend(4u16.to_le_bytes());
    w.extend(16u16.to_le_bytes());
    w.extend(b"data");
    w.extend((data_len as u32).to_le_bytes());
    w.resize(44 + data_len, 0);
    std::fs::write(path, &w).unwrap();
    let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    std::fs::File::options().write(true).open(path).unwrap().set_modified(t).unwrap();
    path.to_path_buf()
}

/// Appends an ID3 chunk (genre House, a Spotify comment, Serato's cyan) to a WAV file, as Serato does.
pub fn add_id3_chunk(path: &Path, tag: Option<Vec<u8>>) {
    let mut data = std::fs::read(path).unwrap();
    let tag = tag.unwrap_or_else(|| id3(&Id3Opts::default()));
    data.extend(b"id3 ");
    data.extend((tag.len() as u32).to_le_bytes());
    data.extend(&tag);
    if tag.len() & 1 == 1 {
        data.push(0);
    }
    let n = (data.len() - 8) as u32;
    data[4..8].copy_from_slice(&n.to_le_bytes());
    let t = std::fs::metadata(path).unwrap().modified().unwrap();
    std::fs::write(path, &data).unwrap();
    std::fs::File::options().write(true).open(path).unwrap().set_modified(t).unwrap();
}

/// (user_version, [(type, name, tbl_name, sql)] in creation order) of master and root, read from
/// byte copies of the local Serato library; None without Serato DJ 4.
fn schema() -> Option<[(i64, Vec<(String, String, String, String)>); 2]> {
    let lib = crate::server::home().join("Library/Application Support/Serato/Library");
    if !lib.join("master.sqlite").exists() || !lib.join("root.sqlite").exists() {
        return None;
    }
    let tmp = tmp_dir("schema");
    let order = |t: &str| ["table", "index", "view", "trigger"].iter().position(|x| *x == t).unwrap_or(9);
    let mut out = Vec::new();
    for name in ["master", "root"] {
        for suffix in ["", "-wal"] {
            let src = lib.join(format!("{name}.sqlite{suffix}"));
            if src.exists() {
                std::fs::copy(&src, tmp.join(format!("{name}.sqlite{suffix}"))).unwrap();
            }
        }
        let con = Connection::open(tmp.join(format!("{name}.sqlite"))).unwrap();
        let version: i64 = con.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        let mut st = con.prepare("SELECT type, name, tbl_name, sql FROM sqlite_master WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%'").unwrap();
        let mut rows: Vec<(String, String, String, String)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap().map(Result::unwrap).collect();
        rows.sort_by(|a, b| (order(&a.0), &a.1).cmp(&(order(&b.0), &b.1)));
        out.push((version, rows));
    }
    drop(tmp);
    let root = out.pop().unwrap();
    let master = out.pop().unwrap();
    Some([master, root])
}

/// Writes an empty master.sqlite and root.sqlite into lib_dir (Serato Library space, local drive, no
/// crates). False on a Mac without Serato DJ 4 (the caller skips its test).
pub fn make_library(lib_dir: &Path) -> bool {
    let Some([master, root]) = schema() else {
        eprintln!("skipped: Serato DJ 4 is not installed on this Mac");
        return false;
    };
    std::fs::create_dir_all(lib_dir).unwrap();
    for (name, (version, statements)) in [("root", &root), ("master", &master)] {
        // master's triggers need root.sqlite attached as db1
        let con = Connection::open(lib_dir.join(format!("{name}.sqlite"))).unwrap();
        for (kind, _, _, sql) in statements.iter() {
            if kind == "table" || kind == "index" {
                con.execute_batch(sql).unwrap();
            }
        }
        // Master's views and triggers refer to root.sqlite (attached as db1), which CREATE refuses;
        // they are written into the schema table directly, as they are stored in Serato's own files.
        con.execute_batch("PRAGMA writable_schema = ON").unwrap();
        for (kind, obj, table, sql) in statements.iter() {
            if kind == "view" || kind == "trigger" {
                con.execute("INSERT INTO sqlite_master (type, name, tbl_name, rootpage, sql) VALUES (?, ?, ?, 0, ?)", [kind, obj, table, sql]).unwrap();
            }
        }
        con.execute_batch("PRAGMA writable_schema = OFF").unwrap();
        con.execute_batch(&format!("PRAGMA user_version = {version}")).unwrap();
        drop(con);
        // Reopened so the views and triggers are loaded, then the rows every library starts with.
        let con = Connection::open(lib_dir.join(format!("{name}.sqlite"))).unwrap();
        if name == "master" {
            con.execute("ATTACH DATABASE ? AS db1", [lib_dir.join("root.sqlite").to_string_lossy().into_owned()]).unwrap();
            con.execute_batch(
                "INSERT INTO serato (time_created) VALUES (1);
                 INSERT INTO space (id, name) VALUES (5, 'Serato Library');
                 INSERT INTO location (id, path, uuid) VALUES (1, '', randomblob(16));
                 INSERT INTO container (id, parent_id, name, type, list_order, space_id) VALUES (0, NULL, 'root', 0, 0, NULL);
                 INSERT INTO container (id, parent_id, name, type, list_order, space_id) VALUES (5, 0, 'Serato Library root', 0, 1, 5);
                 INSERT INTO location_container (container_id, location_id, external_container_id) VALUES (5, 1, 3);",
            )
            .unwrap();
        } else {
            con.execute_batch(
                "INSERT INTO serato (time_created, revision) VALUES (1, 1);
                 INSERT INTO space (id, name, revision) VALUES (2, 'Serato Library', 1);
                 INSERT INTO container (id, revision, parent_id, name, type, list_order, space_id) VALUES (0, 1, NULL, 'root', 0, 0, NULL);
                 INSERT INTO container (id, revision, parent_id, name, type, list_order, space_id) VALUES (3, 1, 0, 'Serato Library root', 0, 1, 2);",
            )
            .unwrap();
        }
    }
    true
}

/// Python's apply_changes(lib, changes, None): no expected crate contents, afinfo for imports.
pub fn apply_to(lib: &Path, changes: &serde_json::Value) -> Result<serde_json::Value, super::apply::AErr> {
    apply_with(lib, changes, false)
}

/// apply_to, or a rehearsal (dry_run: checked, then rolled back).
pub fn apply_with(lib: &Path, changes: &serde_json::Value, dry_run: bool) -> Result<serde_json::Value, super::apply::AErr> {
    let ff = super::ffmpeg::Ffmpeg::load(lib); // no settings there: the ffmpeg found on this Mac, if any
    let details = |p: &str| super::afinfo::file_details(p, &ff);
    let opts = super::apply::Options { expected: None, expected_order: None, dry_run, file_sizes: &[], now: super::clock::now_secs(), details: &details };
    super::apply::apply_changes(lib, changes.as_array().unwrap(), &opts)
}

/// Copies a folder's files (one level, as a library folder is).
pub fn copy_dir(from: &Path, to: &Path) {
    let _ = std::fs::remove_dir_all(to);
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
    }
}
