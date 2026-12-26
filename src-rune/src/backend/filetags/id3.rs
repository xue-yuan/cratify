//! ID3v2.3 / 2.4 tags (MP3, and the ID3 chunk of WAV / AIFF): genre (TCON), comment (COMM with an
//! empty description; Serato writes and reads "eng" first), and Serato's GEOB frames. A tag is only
//! rewritten when parsing it and writing it back unchanged gives the original bytes exactly.

use super::serato::{self, Cue, CueEdits, Marker};
use super::{TagError, py_strip};
use std::collections::BTreeMap;

const GEOB_HEAD: &[u8] = b"\x00application/octet-stream\x00\x00"; // Latin-1, the MIME type, no file name

pub fn syncsafe(b: &[u8]) -> Result<usize, TagError> {
    if b.iter().any(|x| x & 0x80 != 0) {
        return Err(TagError::new("bad syncsafe integer"));
    }
    Ok(b.iter().enumerate().fold(0usize, |n, (i, &x)| n | (usize::from(x & 0x7f) << (7 * (3 - i)))))
}

pub(super) fn to_syncsafe(n: usize) -> Result<[u8; 4], TagError> {
    if n >= 1 << 28 {
        return Err(TagError::new("tag too large"));
    }
    Ok([((n >> 21) & 0x7f) as u8, ((n >> 14) & 0x7f) as u8, ((n >> 7) & 0x7f) as u8, (n & 0x7f) as u8])
}

/// First terminated string of an ID3 frame and the rest.
fn split_text(enc: u8, raw: &[u8]) -> (&[u8], &[u8]) {
    if enc == 1 || enc == 2 {
        let mut i = 0;
        loop {
            let Some(j) = raw.get(i..).and_then(|r| r.windows(2).position(|w| w == [0, 0])).map(|p| p + i) else { return (raw, &[]) };
            if j % 2 == 0 {
                return (&raw[..j], &raw[j + 2..]);
            }
            i = j + 1;
        }
    }
    match raw.iter().position(|&b| b == 0) {
        None => (raw, &[]),
        Some(j) => (&raw[..j], &raw[j + 1..]),
    }
}

/// UTF-16 code units to text, each unpaired surrogate (and an odd last byte) as U+FFFD.
fn utf16(units: &[u8], big_endian: bool) -> String {
    let words = units.chunks_exact(2).map(|c| if big_endian { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) });
    let mut s: String = char::decode_utf16(words).map(|r| r.unwrap_or('\u{FFFD}')).collect();
    if units.len() % 2 == 1 {
        s.push('\u{FFFD}');
    }
    s
}

/// Python's bytes.decode(encoding, "replace") for ID3's text encodings, without trailing NULs.
fn decode(enc: u8, raw: &[u8]) -> Result<String, TagError> {
    let s = match enc {
        0 => raw.iter().map(|&b| char::from(b)).collect(),
        1 => match raw {
            [0xff, 0xfe, rest @ ..] => utf16(rest, false),
            [0xfe, 0xff, rest @ ..] => utf16(rest, true),
            _ => utf16(raw, false), // no BOM: the native (little-endian) order, as Python decodes it
        },
        2 => utf16(raw, true),
        3 => String::from_utf8_lossy(raw).into_owned(),
        _ => return Err(TagError::new("unknown text encoding")),
    };
    Ok(s.trim_end_matches('\0').to_string())
}

/// text.encode("utf-16"): a little-endian BOM and little-endian units.
fn utf16_bom(text: &str) -> Vec<u8> {
    let mut out = vec![0xff, 0xfe];
    for u in text.encode_utf16() {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out
}

#[derive(Clone)]
pub struct Frame {
    pub fid: [u8; 4],
    pub flags: [u8; 2],
    pub data: Vec<u8>,
}

pub struct Id3 {
    pub version: u8,
    /// Of the frames + padding (without the 10-byte header).
    pub size: usize,
    pub frames: Vec<Frame>,
}

impl Id3 {
    pub fn parse(blob: &[u8]) -> Result<Id3, TagError> {
        if !blob.starts_with(b"ID3") || blob.len() < 10 {
            return Err(TagError::kind("no ID3v2 tag", "noTag"));
        }
        let (version, flags) = (blob[3], blob[5]);
        if !(version == 3 || version == 4) || blob[4] != 0 {
            return Err(TagError::new(&format!("ID3v2.{version} is not supported")));
        }
        if flags != 0 {
            return Err(TagError::new("ID3 tag uses unsynchronisation, an extended header or a footer"));
        }
        let size = syncsafe(&blob[6..10])?;
        let body = blob.get(10..10 + size).ok_or_else(|| TagError::new("ID3 tag runs past the end of the file"))?;
        let mut tag = Id3 { version, size, frames: Vec::new() };
        let mut i = 0;
        while i + 10 <= size && body[i..i + 4] != [0, 0, 0, 0] {
            let fid = &body[i..i + 4];
            if !fid.iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()) {
                return Err(TagError::new("unreadable ID3 frame"));
            }
            let n = if version == 4 { syncsafe(&body[i + 4..i + 8])? } else { u32::from_be_bytes([body[i + 4], body[i + 5], body[i + 6], body[i + 7]]) as usize };
            if i + 10 + n > size {
                return Err(TagError::new("ID3 frame runs past the tag"));
            }
            tag.frames.push(Frame { fid: [fid[0], fid[1], fid[2], fid[3]], flags: [body[i + 8], body[i + 9]], data: body[i + 10..i + 10 + n].to_vec() });
            i += 10 + n;
        }
        if body[i.min(size)..].iter().any(|&b| b != 0) {
            return Err(TagError::new("data after the ID3 frames"));
        }
        if tag.serialize(size)? != blob[..10 + size] {
            return Err(TagError::new("ID3 tag does not round-trip"));
        }
        Ok(tag)
    }

    pub fn frames_bytes(&self) -> Result<Vec<u8>, TagError> {
        let mut out = Vec::new();
        for f in &self.frames {
            let n = f.data.len();
            out.extend_from_slice(&f.fid);
            if self.version == 4 {
                out.extend_from_slice(&to_syncsafe(n)?);
            } else {
                out.extend_from_slice(&(n as u32).to_be_bytes());
            }
            out.extend_from_slice(&f.flags);
            out.extend_from_slice(&f.data);
        }
        Ok(out)
    }

    pub fn serialize(&self, size: usize) -> Result<Vec<u8>, TagError> {
        let body = self.frames_bytes()?;
        if body.len() > size {
            return Err(TagError::new("frames do not fit"));
        }
        let mut out = b"ID3".to_vec();
        out.extend_from_slice(&[self.version, 0, 0]);
        out.extend_from_slice(&to_syncsafe(size)?);
        out.extend_from_slice(&body);
        out.resize(10 + size, 0);
        Ok(out)
    }

    // -- the fields Cratify edits --

    fn text_frame(&self, text: &str) -> Vec<u8> {
        if self.version == 4 {
            let mut d = vec![3];
            d.extend_from_slice(text.as_bytes());
            d
        } else {
            let mut d = vec![1];
            d.extend(utf16_bom(text));
            d
        }
    }

    fn empty_desc(&self) -> Vec<u8> {
        if self.version == 4 { vec![0] } else { vec![0xff, 0xfe, 0, 0] }
    }

    /// (frame index, language, description, text) of every COMM frame.
    pub(super) fn comms(&self) -> Result<Vec<(usize, [u8; 3], String, String)>, TagError> {
        let mut out = Vec::new();
        for (k, f) in self.frames.iter().enumerate() {
            if &f.fid == b"COMM" && f.data.len() >= 4 {
                let enc = f.data[0];
                let (desc, text) = split_text(enc, &f.data[4..]);
                out.push((k, [f.data[1], f.data[2], f.data[3]], decode(enc, desc)?, decode(enc, text)?));
            }
        }
        Ok(out)
    }

    pub fn genre(&self) -> Result<String, TagError> {
        for f in &self.frames {
            if &f.fid == b"TCON" && !f.data.is_empty() {
                let text = decode(f.data[0], &f.data[1..])?;
                return Ok(py_strip(text.split('\0').next().unwrap_or("")).to_string());
            }
        }
        Ok(String::new())
    }

    /// The comment Serato shows: the empty-description COMM in "eng", else the first empty-description one.
    pub fn comment(&self) -> Result<String, TagError> {
        let found: Vec<([u8; 3], String)> = self.comms()?.into_iter().filter(|c| c.2.is_empty()).map(|c| (c.1, c.3)).collect();
        if let Some((_, text)) = found.iter().find(|(lang, _)| lang.eq_ignore_ascii_case(b"eng")) {
            return Ok(text.clone());
        }
        Ok(found.into_iter().next().map(|(_, t)| t).unwrap_or_default())
    }

    pub fn set_genre(&mut self, text: &str) {
        let data = self.text_frame(text);
        match self.frames.iter().position(|f| &f.fid == b"TCON") {
            Some(first) => {
                self.frames[first].data = data;
                self.frames[first].flags = [0, 0];
                let mut k = 0;
                self.frames.retain(|f| {
                    let keep = &f.fid != b"TCON" || k == first;
                    k += 1;
                    keep
                });
            }
            None => self.frames.push(Frame { fid: *b"TCON", flags: [0, 0], data }),
        }
    }

    pub fn set_comment(&mut self, text: &str) -> Result<(), TagError> {
        let mut body = self.empty_desc();
        body.extend_from_slice(&self.text_frame(text)[1..]);
        let enc: u8 = if self.version == 4 { 3 } else { 1 };
        let mut has_eng = false;
        for (k, lang, desc, _) in self.comms()? {
            if desc.is_empty() {
                let mut data = vec![enc];
                data.extend_from_slice(&lang);
                data.extend_from_slice(&body);
                self.frames[k].data = data;
                self.frames[k].flags = [0, 0];
                has_eng |= lang.eq_ignore_ascii_case(b"eng");
            }
        }
        if !has_eng {
            let mut data = vec![enc];
            data.extend_from_slice(b"eng");
            data.extend_from_slice(&body);
            self.frames.push(Frame { fid: *b"COMM", flags: [0, 0], data });
        }
        Ok(())
    }

    /// (frame index, offset of its data) for GEOB frames with this description.
    pub(super) fn geobs(&self, description: &[u8]) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        for (k, f) in self.frames.iter().enumerate() {
            if &f.fid != b"GEOB" || f.data.is_empty() || f.data[0] != 0 {
                continue; // Serato writes Latin-1 headers
            }
            let parts: Vec<&[u8]> = f.data[1..].splitn(4, |&b| b == 0).collect();
            if parts.len() == 4 && parts[2] == description {
                out.push((k, f.data.len() - parts[3].len()));
            }
        }
        out
    }

    pub fn color(&self) -> Result<Option<u32>, TagError> {
        match self.geobs(b"Serato Markers2").first() {
            Some(&(k, at)) => Ok(serato::text_color(&self.frames[k].data[at..], None)?.1),
            None => Ok(None),
        }
    }

    /// Sets the color in Markers2 (and the older Markers_). False if the file has no Serato data.
    pub fn set_color(&mut self, color: u32) -> Result<bool, TagError> {
        let mut done = false;
        for (k, at) in self.geobs(b"Serato Markers2") {
            let new = serato::text_color(&self.frames[k].data[at..], Some(color))?.0;
            self.frames[k].data.truncate(at);
            self.frames[k].data.extend(new);
            done = true;
        }
        for (k, at) in self.geobs(b"Serato Markers_") {
            let v1 = &self.frames[k].data[at..];
            if !v1.starts_with(b"\x02\x05") || v1.len() < 6 {
                continue;
            }
            let off = 6 + u32::from_be_bytes([v1[2], v1[3], v1[4], v1[5]]) as usize * 22;
            if off + 4 > v1.len() || v1[off..off + 4].iter().any(|x| x & 0x80 != 0) {
                continue; // not the layout we know: the older block is left alone
            }
            self.frames[k].data[at + off..at + off + 4].copy_from_slice(&serato::s32_encode(color));
        }
        Ok(done)
    }

    /// slot -> cue; None when the file has no Markers2 block (Serato has not written one).
    pub fn cues(&self) -> Result<Option<BTreeMap<i64, Cue>>, TagError> {
        match self.geobs(b"Serato Markers2").first() {
            Some(&(k, at)) => Ok(Some(serato::blob_cues(&self.frames[k].data[at..], None)?.1)),
            None => Ok(None),
        }
    }

    /// Sets these cue slots in Markers2 (started with the song's `color` if there is none), and in the
    /// older Markers_ block where the file has one.
    pub fn set_cues(&mut self, edits: &CueEdits, color: u32) -> Result<(), TagError> {
        let found = self.geobs(b"Serato Markers2");
        for &(k, at) in &found {
            let new = serato::blob_cues(&self.frames[k].data[at..], Some(edits))?.0;
            self.frames[k].data.truncate(at);
            self.frames[k].data.extend(new);
        }
        if found.is_empty() {
            let mut data = GEOB_HEAD.to_vec();
            data.extend_from_slice(b"Serato Markers2\x00");
            data.extend(serato::new_markers2(color, edits)?);
            self.frames.push(Frame { fid: *b"GEOB", flags: [0, 0], data });
        }
        let v1_edits: CueEdits = edits.iter().filter(|(s, _)| **s < i64::from(serato::V1_CUES)).map(|(s, c)| (*s, c.clone())).collect();
        for (k, at) in self.geobs(b"Serato Markers_") {
            let new = serato::v1_set_cues(&self.frames[k].data[at..], &v1_edits, false)?;
            self.frames[k].data.truncate(at);
            self.frames[k].data.extend(new);
        }
        Ok(())
    }

    pub fn beatgrid(&self) -> Option<Vec<Marker>> {
        let &(k, at) = self.geobs(b"Serato BeatGrid").first()?;
        serato::parse_beatgrid(&self.frames[k].data[at..])
    }

    pub fn grid_locked(&self) -> Result<bool, TagError> {
        match self.geobs(b"Serato Markers2").first() {
            Some(&(k, at)) => serato::bpm_locked(&self.frames[k].data[at..]),
            None => Ok(false),
        }
    }

    /// Writes the beatgrid: the frame grows or shrinks by 8 bytes a marker.
    pub fn set_beatgrid(&mut self, value: &[Marker], was: Option<&[Marker]>) -> Result<(), TagError> {
        let Some(&(k, at)) = self.geobs(b"Serato BeatGrid").first() else {
            return Err(TagError::kind("the file has no beatgrid", "noGrid"));
        };
        let new = serato::edit_grid_data(&self.frames[k].data[at..], value, was)?;
        self.frames[k].data.truncate(at);
        self.frames[k].data.extend(new);
        Ok(())
    }
}
