//! MP4 / M4A tags: the ilst items "©gen" and "©cmt", and Serato's "com.serato.dj" freeform items
//! (markersv2, markers, beatgrid). The "free" atom after ilst absorbs a change in length, so moov
//! keeps its size and the audio does not move; without enough room the file is written again with
//! moov grown, and every track's chunk offsets (stco / co64) move with the audio.

use super::serato::{self, Cue, CueEdits, Marker};
use super::{Piece, TagError, b64, py_strip};
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};

pub(super) const V2_HEAD: &[u8] = b"application/octet-stream\x00\x00Serato Markers2\x00";
pub(super) const V1_HEAD: &[u8] = b"application/octet-stream\x00\x00Serato Markers_\x00";
pub(super) const GRID_HEAD: &[u8] = b"application/octet-stream\x00\x00Serato BeatGrid\x00";
const ROOM: usize = 4096; // free room left after ilst when a file has to be written again

/// Python's b[a:z]: clamped to the buffer, empty when a >= z.
fn sl(b: &[u8], a: usize, z: usize) -> &[u8] {
    let z = z.min(b.len());
    if a >= z { &[] } else { &b[a..z] }
}

fn be(b: &[u8]) -> u64 {
    b.iter().fold(0u64, |n, &x| (n << 8) | u64::from(x))
}

/// One atom: (type, start, size, header size).
type Atom = ([u8; 4], usize, usize, usize);

/// The atoms between start and end, checked one by one as they are read (like the Python
/// generator: a lookup that stops early never sees a broken atom further on).
struct Atoms<'a> {
    buf: &'a [u8],
    i: usize,
    end: usize,
    done: bool,
}

fn atoms(buf: &[u8], start: usize, end: usize) -> Atoms<'_> {
    Atoms { buf, i: start, end, done: false }
}

impl Iterator for Atoms<'_> {
    type Item = Result<Atom, TagError>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        if self.i + 8 > self.end {
            self.done = true;
            return (self.i != self.end).then(|| Err(TagError::new("MP4 atoms do not fill their parent")));
        }
        let b = self.buf;
        let i = self.i;
        let Some(head) = b.get(i..i + 8) else {
            self.done = true;
            return Some(Err(TagError::new("unreadable MP4 atom")));
        };
        let mut size = be(&head[..4]) as usize;
        let typ = [head[4], head[5], head[6], head[7]];
        let mut hdr = 8;
        if size == 1 {
            let Some(big) = b.get(i + 8..i + 16) else {
                self.done = true;
                return Some(Err(TagError::new("unreadable MP4 atom")));
            };
            size = be(big) as usize;
            hdr = 16;
        } else if size == 0 {
            size = self.end - i;
        }
        if size < hdr || i + size > self.end {
            self.done = true;
            return Some(Err(TagError::new("unreadable MP4 atom")));
        }
        self.i = i + size;
        Some(Ok((typ, i, size, hdr)))
    }
}

/// Every atom (the whole run checked).
fn all_atoms(buf: &[u8], start: usize, end: usize) -> Result<Vec<Atom>, TagError> {
    atoms(buf, start, end).collect()
}

fn child(buf: &[u8], start: usize, end: usize, typ: &[u8; 4]) -> Result<(usize, usize, usize), TagError> {
    for a in atoms(buf, start, end) {
        let (t, s, n, h) = a?;
        if &t == typ {
            return Ok((s, n, h));
        }
    }
    Err(TagError::new(&format!("no {} atom", typ.iter().map(|&b| char::from(b)).collect::<String>())))
}

fn atom(typ: &[u8], body: &[u8]) -> Vec<u8> {
    let mut out = ((8 + body.len()) as u32).to_be_bytes().to_vec();
    out.extend_from_slice(typ);
    out.extend_from_slice(body);
    out
}

fn text_item(typ: &[u8; 4], text: &str) -> Vec<u8> {
    let mut data = 1u32.to_be_bytes().to_vec();
    data.extend_from_slice(&0u32.to_be_bytes());
    data.extend_from_slice(text.as_bytes());
    atom(typ, &atom(b"data", &data))
}

fn item_text(item: &[u8]) -> Result<String, TagError> {
    for a in atoms(item, 8, item.len()) {
        let (t, s, n, _) = a?;
        if &t == b"data" {
            return Ok(String::from_utf8_lossy(sl(item, s + 16, s + n)).into_owned());
        }
    }
    Ok(String::new())
}

/// (mean, name, data payload start, payload end) of a '----' item.
pub(super) fn freeform_name(item: &[u8]) -> Result<(Vec<u8>, Vec<u8>, usize, usize), TagError> {
    let (mut mean, mut name, mut payload) = (Vec::new(), Vec::new(), None);
    for a in atoms(item, 8, item.len()) {
        let (t, s, n, _) = a?;
        match &t {
            b"mean" => mean = sl(item, s + 12, s + n).to_vec(),
            b"name" => name = sl(item, s + 12, s + n).to_vec(),
            b"data" => payload = Some((s + 16, s + n)),
            _ => {}
        }
    }
    let (ps, pe) = payload.ok_or_else(|| TagError::new("freeform item without data"))?;
    Ok((mean, name, ps, pe))
}

fn is_freeform(item: &[u8]) -> bool {
    item.get(4..8) == Some(b"----")
}

/// (item with its Serato color set, or unchanged when color is None; the color it had).
fn item_color(item: &[u8], color: Option<u32>) -> Result<(Vec<u8>, Option<u32>), TagError> {
    let (mean, name, ps, pe) = freeform_name(item)?;
    if mean != b"com.serato.dj" || !(name == b"markersv2" || name == b"markers") {
        return Ok((item.to_vec(), None));
    }
    let outer_text = sl(item, ps, pe);
    let end = outer_text.iter().position(|&b| b == 0).unwrap_or(outer_text.len());
    let outer = b64::decode_exact(&outer_text[..end])?;
    let (new_outer, old) = if name == b"markersv2" {
        if !outer.starts_with(V2_HEAD) {
            return Err(TagError::new("unknown markersv2 layout"));
        }
        let (inner, old) = serato::text_color(&outer[V2_HEAD.len()..], color)?;
        let mut n = outer[..V2_HEAD.len()].to_vec();
        n.extend(inner);
        (n, old)
    } else {
        if !outer.starts_with(V1_HEAD) {
            return Ok((item.to_vec(), None));
        }
        let v1 = &outer[V1_HEAD.len()..];
        let off = 6 + be(v1.get(2..6.min(v1.len())).unwrap_or(&[])) as usize * 19;
        if !v1.starts_with(b"\x02\x05") || off + 4 > v1.len() || v1[off] != 0 {
            return Ok((item.to_vec(), None)); // not the layout we know: the older block is left alone
        }
        let old = be(&v1[off + 1..off + 4]) as u32;
        let Some(c) = color else { return Ok((item.to_vec(), Some(old))) };
        let at = V1_HEAD.len() + off;
        let mut n = outer[..at].to_vec();
        n.push(0);
        n.extend_from_slice(&c.to_be_bytes()[1..]);
        n.extend_from_slice(&outer[at + 4..]);
        (n, Some(old))
    };
    if color.is_none() {
        return Ok((item.to_vec(), old));
    }
    let mut out = sl(item, 0, ps).to_vec();
    out.extend(b64::encode_like(&new_outer, &outer_text[..end])?);
    out.extend_from_slice(&outer_text[end..]);
    out.extend_from_slice(sl(item, pe, item.len()));
    Ok((out, old))
}

/// A '----' item with another data payload (the atom sizes follow).
fn replace_payload(item: &[u8], payload: &[u8]) -> Result<Vec<u8>, TagError> {
    let mut body = Vec::new();
    for a in atoms(item, 8, item.len()) {
        let (t, s, n, _) = a?;
        if &t == b"data" {
            body.extend_from_slice(&((16 + payload.len()) as u32).to_be_bytes());
            body.extend_from_slice(b"data");
            body.extend_from_slice(sl(item, s + 8, s + 16));
            body.extend_from_slice(payload);
        } else {
            body.extend_from_slice(&item[s..s + n]);
        }
    }
    Ok(atom(b"----", &body))
}

/// A com.serato.dj item as Serato writes it (UTF-8 data, locale 0).
fn freeform(name: &[u8], payload: &[u8]) -> Vec<u8> {
    let mut mean = 0u32.to_be_bytes().to_vec();
    mean.extend_from_slice(b"com.serato.dj");
    let mut nm = 0u32.to_be_bytes().to_vec();
    nm.extend_from_slice(name);
    let mut data = 1u32.to_be_bytes().to_vec();
    data.extend_from_slice(&0u32.to_be_bytes());
    data.extend_from_slice(payload);
    let mut body = atom(b"mean", &mean);
    body.extend(atom(b"name", &nm));
    body.extend(atom(b"data", &data));
    atom(b"----", &body)
}

/// The ilst of an MP4 file and the free atom after it (moov/udta/meta/ilst + free).
pub struct M4a {
    moov_at: usize,
    size: usize,
    moov: Vec<u8>,
    /// (start, header size) of moov, udta and meta: the atoms around ilst.
    chain: Vec<(usize, usize)>,
    ilst_s: usize,
    ilst_n: usize,
    free_n: usize,
    pub items: Vec<Vec<u8>>,
}

impl M4a {
    pub fn read(f: &mut std::fs::File) -> Result<M4a, TagError> {
        let size = f.metadata().map_err(TagError::io)?.len() as usize;
        let mut offset = 0usize;
        let mut moov = None;
        while offset + 8 <= size {
            f.seek(SeekFrom::Start(offset as u64)).map_err(TagError::io)?;
            let mut head = Vec::with_capacity(16);
            f.by_ref().take(16).read_to_end(&mut head).map_err(TagError::io)?;
            let mut n = be(&head[..4]) as usize;
            let typ = &head[4..8];
            let mut hdr = 8;
            if n == 1 {
                n = be(head.get(8..16).ok_or_else(|| TagError::new("unreadable MP4 file"))?) as usize;
                hdr = 16;
            } else if n == 0 {
                n = size - offset;
            }
            if n < 8 {
                return Err(TagError::new("unreadable MP4 file"));
            }
            if typ == b"moov" {
                moov = Some((offset, n, hdr));
                break;
            }
            offset += n;
        }
        let (moov_at, moov_size, moov_h) = moov.ok_or_else(|| TagError::new("no moov atom"))?;
        f.seek(SeekFrom::Start(moov_at as u64)).map_err(TagError::io)?;
        let mut buf = Vec::with_capacity(moov_size);
        f.by_ref().take(moov_size as u64).read_to_end(&mut buf).map_err(TagError::io)?;
        let (udta_s, udta_n, udta_h) = child(&buf, moov_h, buf.len(), b"udta")?;
        let (meta_s, meta_n, meta_h) = child(&buf, udta_s + udta_h, udta_s + udta_n, b"meta")?;
        let children = all_atoms(&buf, meta_s + meta_h + 4, meta_s + meta_n)?;
        let k = children.iter().position(|c| &c.0 == b"ilst").ok_or_else(|| TagError::new("no ilst atom"))?;
        let (_, ilst_s, ilst_n, ilst_h) = children[k];
        if ilst_h != 8 {
            return Err(TagError::new("unexpected ilst header"));
        }
        let free_n = match children.get(k + 1) {
            Some((t, _, n, 8)) if t == b"free" => *n,
            _ => 0,
        };
        let items = all_atoms(&buf, ilst_s + 8, ilst_s + ilst_n)?.into_iter().map(|(_, s, n, _)| buf[s..s + n].to_vec()).collect();
        Ok(M4a { moov_at, size, chain: vec![(0, moov_h), (udta_s, udta_h), (meta_s, meta_h)], moov: buf, ilst_s, ilst_n, free_n, items })
    }

    fn find(&self, typ: &[u8; 4]) -> Vec<usize> {
        self.items.iter().enumerate().filter(|(_, it)| it.get(4..8) == Some(typ)).map(|(i, _)| i).collect()
    }

    pub fn genre(&self) -> Result<String, TagError> {
        match self.find(b"\xa9gen").first() {
            Some(&i) => Ok(py_strip(&item_text(&self.items[i])?).to_string()),
            None => Ok(String::new()),
        }
    }

    pub fn comment(&self) -> Result<String, TagError> {
        match self.find(b"\xa9cmt").first() {
            Some(&i) => item_text(&self.items[i]),
            None => Ok(String::new()),
        }
    }

    fn set_text(&mut self, typ: &[u8; 4], text: &str) {
        let at = self.find(typ);
        let mut keep: Vec<Vec<u8>> = self.items.iter().enumerate().filter(|(k, _)| !at[1.min(at.len())..].contains(k)).map(|(_, it)| it.clone()).collect();
        if typ == b"\xa9gen" {
            keep.retain(|it| it.get(4..8) != Some(b"gnre")); // the numeric genre would compete with ours
        }
        self.items = keep;
        let at = self.find(typ);
        if text.is_empty() {
            self.items.retain(|it| it.get(4..8) != Some(typ));
        } else if let Some(&i) = at.first() {
            self.items[i] = text_item(typ, text);
        } else {
            self.items.push(text_item(typ, text));
        }
    }

    pub fn set_genre(&mut self, text: &str) {
        self.set_text(b"\xa9gen", text);
    }

    pub fn set_comment(&mut self, text: &str) {
        self.set_text(b"\xa9cmt", text);
    }

    pub fn color(&self) -> Result<Option<u32>, TagError> {
        for it in &self.items {
            if is_freeform(it) {
                let (_, old) = item_color(it, None)?;
                if old.is_some() && freeform_name(it)?.1 == b"markersv2" {
                    return Ok(old);
                }
            }
        }
        Ok(None)
    }

    pub fn set_color(&mut self, color: u32) -> Result<bool, TagError> {
        let mut done = false;
        for k in 0..self.items.len() {
            if is_freeform(&self.items[k]) {
                let (new, old) = item_color(&self.items[k], Some(color))?;
                if old.is_some() && freeform_name(&self.items[k])?.1 == b"markersv2" {
                    done = true;
                }
                self.items[k] = new;
            }
        }
        Ok(done)
    }

    /// (item index, its base64 text, NULs after it, the decoded data after `head`) of a com.serato.dj item.
    pub(super) fn serato_item(&self, name: &[u8], head: &[u8]) -> Result<Option<(usize, Vec<u8>, Vec<u8>, Vec<u8>)>, TagError> {
        for (k, it) in self.items.iter().enumerate() {
            if !is_freeform(it) {
                continue;
            }
            let (mean, nm, ps, pe) = freeform_name(it)?;
            if mean != b"com.serato.dj" || nm != name {
                continue;
            }
            let text = sl(it, ps, pe);
            let cut = text.iter().position(|&b| b == 0).unwrap_or(text.len());
            let (text, tail) = text.split_at(cut);
            let label = String::from_utf8_lossy(name);
            if tail.iter().any(|&b| b != 0) {
                return Err(TagError::new(&format!("unknown {label} layout")));
            }
            let data = b64::decode_laid_out(text)?;
            if !data.starts_with(head) {
                return Err(TagError::new(&format!("unknown {label} layout")));
            }
            return Ok(Some((k, text.to_vec(), tail.to_vec(), data[head.len()..].to_vec())));
        }
        Ok(None)
    }

    pub fn cues(&self) -> Result<Option<BTreeMap<i64, Cue>>, TagError> {
        match self.serato_item(b"markersv2", V2_HEAD)? {
            None => Ok(None),
            Some((_, _, _, inner)) => Ok(Some(serato::blob_cues(&inner, None)?.1)),
        }
    }

    /// The cues in "markersv2" (started if missing) and the older "markers" if present.
    pub fn set_cues(&mut self, edits: &CueEdits, color: u32) -> Result<(), TagError> {
        let v2 = self.serato_item(b"markersv2", V2_HEAD)?;
        let v1 = self.serato_item(b"markers", V1_HEAD)?;
        let Some((k, text, tail, inner)) = v2 else {
            if v1.is_some() {
                return Err(TagError::new("unknown Serato markers layout"));
            }
            // Only the current block, as Serato 4 starts one in MP3s; base64 with '=', lines of 72,
            // each ending in a newline; placed among the other com.serato.dj items by name.
            let mut data = V2_HEAD.to_vec();
            data.extend(serato::new_markers2(color, edits)?);
            let item = freeform(b"markersv2", &b64::lines(&data, 72, true, true));
            let mut names: Vec<Option<(Vec<u8>, Vec<u8>)>> = Vec::new();
            for it in &self.items {
                names.push(if is_freeform(it) { freeform_name(it).map(|(m, n, _, _)| Some((m, n)))? } else { None });
            }
            let serato_at: Vec<usize> = names.iter().enumerate().filter(|(_, n)| n.as_ref().is_some_and(|(m, _)| m == b"com.serato.dj")).map(|(k, _)| k).collect();
            let at = serato_at
                .iter()
                .copied()
                .find(|&k| names[k].as_ref().is_some_and(|(_, n)| n.as_slice() > b"markersv2".as_slice()))
                .unwrap_or_else(|| serato_at.last().map_or(self.items.len(), |k| k + 1));
            self.items.insert(at, item);
            return Ok(());
        };
        let mut payload = V2_HEAD.to_vec();
        payload.extend(serato::blob_cues(&inner, Some(edits))?.0);
        let mut new = b64::layout(&payload, Some(&text));
        new.extend(tail);
        self.items[k] = replace_payload(&self.items[k], &new)?;
        if let Some((k, text, tail, data)) = v1 {
            let v1_edits: CueEdits = edits.iter().filter(|(s, _)| **s < i64::from(serato::V1_CUES)).map(|(s, c)| (*s, c.clone())).collect();
            let mut payload = V1_HEAD.to_vec();
            payload.extend(serato::v1_set_cues(&data, &v1_edits, true)?);
            let mut new = b64::layout(&payload, Some(&text));
            new.extend(tail);
            self.items[k] = replace_payload(&self.items[k], &new)?;
        }
        Ok(())
    }

    pub fn beatgrid(&self) -> Result<Option<Vec<Marker>>, TagError> {
        for it in &self.items {
            if !is_freeform(it) {
                continue;
            }
            let (mean, nm, ps, pe) = freeform_name(it)?;
            if mean == b"com.serato.dj" && nm == b"beatgrid" {
                let raw = sl(it, ps, pe);
                let first = raw.split(|&b| b == 0).next().unwrap_or(&[]);
                let mut chars: Vec<u8> = first.iter().copied().filter(|&b| b != b'\n').collect();
                if chars.len() % 4 == 1 {
                    chars.pop(); // Serato sometimes writes one character too many
                }
                chars.extend(std::iter::repeat_n(b'=', (4 - chars.len() % 4) % 4));
                let Some(data) = b64::decode_lenient(&chars) else { return Ok(None) };
                return Ok(if data.starts_with(GRID_HEAD) { serato::parse_beatgrid(&data[GRID_HEAD.len()..]) } else { None });
            }
        }
        Ok(None)
    }

    pub fn grid_locked(&self) -> Result<bool, TagError> {
        match self.serato_item(b"markersv2", V2_HEAD)? {
            Some((_, _, _, inner)) => serato::bpm_locked(&inner),
            None => Ok(false),
        }
    }

    /// The beatgrid in the "beatgrid" item, re-encoded in its own layout.
    pub fn set_beatgrid(&mut self, value: &[Marker], was: Option<&[Marker]>) -> Result<(), TagError> {
        let Some((k, text, tail, raw)) = self.serato_item(b"beatgrid", GRID_HEAD)? else {
            return Err(TagError::kind("the file has no beatgrid", "noGrid"));
        };
        let mut payload = GRID_HEAD.to_vec();
        payload.extend(serato::edit_grid_data(&raw, value, was)?);
        let mut new = b64::layout(&payload, Some(&text));
        new.extend(tail);
        self.items[k] = replace_payload(&self.items[k], &new)?;
        Ok(())
    }

    /// (file offset, old bytes, new bytes) of ilst + the free atom after it, the same length.
    pub fn region(&self) -> Result<(u64, Vec<u8>, Vec<u8>), TagError> {
        let old = self.moov[self.ilst_s..self.ilst_s + self.ilst_n + self.free_n].to_vec();
        let ilst = atom(b"ilst", &self.items.concat());
        if ilst.len() > old.len() || (old.len() - ilst.len() > 0 && old.len() - ilst.len() < 8) {
            return Err(TagError::kind("not enough room in the file's tag area", "noRoom"));
        }
        let room = old.len() - ilst.len();
        // Fill the padding as the file had it (some writers use 0x01), so undoing an edit restores the file exactly.
        let padding = &self.moov[(self.ilst_s + self.ilst_n + 8).min(self.ilst_s + self.ilst_n + self.free_n)..self.ilst_s + self.ilst_n + self.free_n];
        let fill = most_common(padding);
        let mut new = ilst;
        if room >= 8 {
            new.extend_from_slice(&(room as u32).to_be_bytes());
            new.extend_from_slice(b"free");
            new.extend(std::iter::repeat_n(fill, room - 8));
        }
        Ok(((self.moov_at + self.ilst_s) as u64, old, new))
    }

    /// When ilst no longer fits its free atom: pieces for writing the file again with moov grown (and
    /// ROOM bytes of free room), and the file's new size. Every chunk offset pointing past moov moves
    /// with the audio. Anything unexpected leaves the file alone.
    pub fn grown(&self) -> Result<(Vec<Piece>, u64), TagError> {
        let no_room = || TagError::kind("not enough room in the file's tag area", "noRoom");
        if self.chain.iter().any(|(_, h)| *h != 8) {
            return Err(no_room());
        }
        let mut region = atom(b"ilst", &self.items.concat());
        region.extend_from_slice(&(ROOM as u32).to_be_bytes());
        region.extend_from_slice(b"free");
        region.extend(std::iter::repeat_n(0u8, ROOM - 8));
        let old_len = self.ilst_n + self.free_n;
        let delta = region.len() as i64 - old_len as i64;
        let mut moov = self.moov[..self.ilst_s].to_vec();
        moov.extend(&region);
        moov.extend_from_slice(&self.moov[self.ilst_s + old_len..]);
        for &(at, _) in &self.chain {
            // all before ilst, so where they were
            let size = be(&moov[at..at + 4]) as i64 + delta;
            if !(0..1i64 << 32).contains(&size) {
                return Err(no_room());
            }
            moov[at..at + 4].copy_from_slice(&(size as u32).to_be_bytes());
        }
        let old_end = (self.moov_at + self.moov.len()) as u64;
        for (typ, start, n) in chunk_offset_tables(&moov)? {
            let width = if &typ == b"stco" { 4 } else { 8 };
            let count = be(moov.get(start + 12..start + 16).ok_or_else(|| TagError::new("unreadable chunk offset table"))?) as usize;
            if 16 + count * width > n {
                return Err(TagError::new("unreadable chunk offset table"));
            }
            for i in 0..count {
                let at = start + 16 + i * width;
                let mut offset = be(&moov[at..at + width]);
                if (self.moov_at as u64) <= offset && offset < old_end {
                    return Err(TagError::new("a chunk offset points into moov"));
                }
                if offset >= old_end {
                    let moved = offset as i64 + delta;
                    if width == 4 && moved >= 1i64 << 32 || moved < 0 {
                        return Err(no_room());
                    }
                    offset = moved as u64;
                    let bytes = offset.to_be_bytes();
                    moov[at..at + width].copy_from_slice(&bytes[8 - width..]);
                }
            }
        }
        let pieces = vec![Piece::Range(0, self.moov_at as u64), Piece::Bytes(moov), Piece::Range(old_end, self.size as u64 - old_end)];
        Ok((pieces, (self.size as i64 + delta) as u64))
    }
}

/// The byte value that occurs most often (the smallest among ties; 0 for no bytes).
fn most_common(bytes: &[u8]) -> u8 {
    let mut counts = [0usize; 256];
    for &b in bytes {
        counts[b as usize] += 1;
    }
    if bytes.is_empty() {
        return 0;
    }
    let max = *counts.iter().max().unwrap_or(&0);
    counts.iter().position(|&c| c == max).unwrap_or(0) as u8
}

/// (type, start, size) of each track's chunk offset table (moov/trak/mdia/minf/stbl/stco or co64).
fn chunk_offset_tables(moov: &[u8]) -> Result<Vec<([u8; 4], usize, usize)>, TagError> {
    let mut out = Vec::new();
    for a in atoms(moov, 8, moov.len()) {
        let (t, s, n, h) = a?;
        if &t == b"mvex" || &t == b"moof" {
            return Err(TagError::kind("fragmented MP4 files are not supported", "noRoom"));
        }
        if &t != b"trak" {
            continue;
        }
        let (ms, mn, mh) = child(moov, s + h, s + n, b"mdia")?;
        let (fs, fnn, fh) = child(moov, ms + mh, ms + mn, b"minf")?;
        let (bs, bn, bh) = child(moov, fs + fh, fs + fnn, b"stbl")?;
        for (t2, s2, n2, _) in all_atoms(moov, bs + bh, bs + bn)? {
            if &t2 == b"stco" || &t2 == b"co64" {
                out.push((t2, s2, n2));
            }
        }
    }
    Ok(out)
}
