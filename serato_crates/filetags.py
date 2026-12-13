"""Write a song's genre, comment, color, hot cues and beatgrid into its music file, where Serato DJ keeps them
too (hot cues and the beatgrid only there: see "hot cues" below).

Why: Serato reads these from the file whenever it loads a song on a deck and overwrites its library with them
(checked on a real library: a color and a comment set only in the database came back from the file). So
Apply to Serato writes them to the file as well, the way Serato's own edits do.

What is written, per format (found by reading the files of a real library):
- MP3, and WAV / AIFF (an ID3 tag in an "id3 " / "ID3 " chunk): ID3v2.3 / 2.4 frames. Genre = TCON. Comment =
  COMM frames with an empty description: Serato writes language "eng" and reads that one first, so every
  empty-description COMM gets the new text and an "eng" one is added if missing (iTunes' iTunNORM etc. and
  "ID3v1 Comment" are left alone). Color = the COLOR entry of the "Serato Markers2" GEOB (base64, lines of 72
  characters, no padding, fixed frame size) and, where present, the track color at the end of the older
  "Serato Markers_" GEOB (14 entries of 22 bytes, then the color in Serato's 7-bit "serato32" encoding).
- M4A: the ilst items "©gen" and "©cmt", and the color inside the "com.serato.dj" freeform items "markersv2"
  (base64 of a GEOB-like header + the same payload as in ID3) and "markers" (older format, color as 00 RR GG BB).

How, so nothing else in the file changes:
- A color takes as many bytes as before, so it is patched in place (the base64 around it is re-encoded in the
  same layout, and only if decoding and re-encoding the original gives back exactly the original).
- Genre and comment change the tag's length. An ID3 tag is rebuilt inside its own padding; if it no longer
  fits, the tag is rebuilt with new padding and the rest of the file copied after it unchanged. In M4A the
  "free" atom that follows ilst absorbs the difference, so moov keeps its size and the audio (mdat, and the
  chunk offsets pointing into it) does not move. Without enough room there the file is written again with moov
  grown (and room left for later edits): the audio after moov moves unchanged, and every track's chunk offsets
  (stco / co64) move with it, as Serato and other taggers do.
- A tag is only rewritten if parsing it and writing it back unchanged gives the original bytes exactly.
  Anything unexpected (unsynchronised or extended ID3 headers, unknown layouts, FLAC) raises TagError and the
  file is left as it is.
The caller backs each file up (an APFS clone) before writing and checks the result with read_tags().
"""

from __future__ import annotations

import base64
import binascii
import json
import os
import re
import shutil
import struct
import subprocess
import tempfile
from dataclasses import dataclass, field
from pathlib import Path

from .i18n import tr

KEEP = object()  # leave this field as the file has it
NO_COLOR = 0xFFFFFF  # what Serato writes into the file for "no color"


class TagError(Exception):
    """The file cannot be written safely; it is left untouched. kind: why, for the person (see reason())."""

    def __init__(self, detail: str, kind: str = "unreadable", **params):
        super().__init__(detail)
        self.kind = kind
        self.params = params


def reason(e: TagError) -> str:
    """Why a file was not written, in the interface language."""
    if e.kind == "cannotRead":
        return tr("fileTags.cannotRead", error=e.params.get("error", ""))
    if e.kind == "noTag":
        return tr("fileTags.noTag")
    if e.kind == "noRoom":
        return tr("fileTags.noRoom")
    if e.kind == "unsupported":
        return tr("fileTags.unsupported", ext=e.params.get("ext", ""))
    if e.kind == "changed":
        return tr("fileTags.changed")
    if e.kind == "cueChanged":
        return tr("fileTags.cueChanged")
    if e.kind == "gridChanged":
        return tr("fileTags.gridChanged")
    if e.kind == "gridLocked":
        return tr("fileTags.gridLocked")
    if e.kind == "noGrid":
        return tr("fileTags.noGrid")
    return tr("fileTags.unreadable", detail=str(e))


# ---------- Serato's encodings ----------
def _b64_encode_like(data: bytes, like: bytes) -> bytes:
    """`data` in base64, laid out like `like`: its newlines where it has them, '=' padding only if it has it."""
    chars = like.replace(b"\n", b"")
    enc = base64.b64encode(data)
    if not chars.endswith(b"="):
        enc = enc.rstrip(b"=")
    if len(enc) != len(chars):
        raise TagError("base64 length differs")
    out, k = bytearray(like), 0
    for i, ch in enumerate(like):
        if ch != 0x0A:
            out[i] = enc[k]
            k += 1
    return bytes(out)


def _b64_decode_exact(text: bytes) -> bytes:
    """Decode Serato's base64 and make sure re-encoding gives back exactly `text` (else it is not understood)."""
    chars = text.replace(b"\n", b"")
    try:
        data = base64.b64decode(chars + b"=" * (-len(chars) % 4), validate=True)
    except (binascii.Error, ValueError):
        raise TagError("unreadable base64") from None
    if _b64_encode_like(data, text) != text:
        raise TagError("base64 does not round-trip")
    return data


def _s32_encode(rgb: int) -> bytes:
    """Serato's "serato32": 3 bytes spread over 4 bytes of 7 bits."""
    a, b, c = rgb.to_bytes(3, "big")
    return bytes([a >> 5, ((b >> 6) | (a << 2)) & 0x7F, ((c >> 7) | (b << 1)) & 0x7F, c & 0x7F])


def _s32_decode(raw: bytes) -> int:
    w, x, y, z = raw
    return int.from_bytes(bytes([((w & 0x7F) << 5) | ((x & 0x7F) >> 2), (((x & 0x7F) << 6) | ((y & 0x7F) >> 1)) & 0xFF, (((y & 0x7F) << 7) | (z & 0x7F)) & 0xFF]), "big")


def _markers2_entries(payload: bytes) -> list[tuple[bytes, int, int]]:
    """(name, data start, data length) of each entry of a decoded Markers2 payload (b'\\x01\\x01' + entries)."""
    if payload[:2] != b"\x01\x01":
        raise TagError("unknown Serato Markers2 version")
    out, i = [], 2
    while i < len(payload):
        j = payload.find(b"\x00", i)
        if j <= i:
            break  # zero padding after the last entry
        n = int.from_bytes(payload[j + 1 : j + 5], "big")
        out.append((payload[i:j], j + 5, n))
        i = j + 5 + n
    return out


def _markers2_color(payload: bytes) -> int | None:
    for name, start, n in _markers2_entries(payload):
        if name == b"COLOR" and n == 4:
            return int.from_bytes(payload[start + 1 : start + 4], "big")
    return None


def _markers2_set_color(payload: bytes, color: int) -> bytes:
    for name, start, n in _markers2_entries(payload):
        if name == b"COLOR":
            if n != 4 or payload[start] != 0:
                raise TagError("unexpected COLOR entry")
            return payload[:start] + b"\x00" + color.to_bytes(3, "big") + payload[start + 4 :]
    raise TagError("no COLOR entry")


def _markers2_text_color(blob: bytes, color) -> tuple[bytes, int | None]:
    """blob = b'\\x01\\x01' + base64 text + NUL padding (the GEOB data / the payload inside M4A's markersv2).
    Returns (blob with the color set, or unchanged when color is KEEP; the color it had)."""
    if blob[:2] != b"\x01\x01":
        raise TagError("unknown Serato Markers2 layout")
    end = blob.find(b"\x00", 2)
    end = len(blob) if end < 0 else end
    text = blob[2:end]
    payload = _b64_decode_exact(text)
    old = _markers2_color(payload)
    if color is KEEP:
        return blob, old
    new_text = _b64_encode_like(_markers2_set_color(payload, color), text)
    return blob[:2] + new_text + blob[end:], old


# ---------- ID3v2 ----------
def _syncsafe(b: bytes) -> int:
    if any(x & 0x80 for x in b):
        raise TagError("bad syncsafe integer")
    return sum((x & 0x7F) << (7 * (3 - i)) for i, x in enumerate(b))


def _to_syncsafe(n: int) -> bytes:
    if n >= 1 << 28:
        raise TagError("tag too large")
    return bytes([(n >> 21) & 0x7F, (n >> 14) & 0x7F, (n >> 7) & 0x7F, n & 0x7F])


_ENCODINGS = {0: "latin-1", 1: "utf-16", 2: "utf-16-be", 3: "utf-8"}


def _split_text(enc: int, raw: bytes) -> tuple[bytes, bytes]:
    """First terminated string of an ID3 frame and the rest."""
    if enc in (1, 2):
        i = 0
        while True:
            j = raw.find(b"\x00\x00", i)
            if j < 0:
                return raw, b""
            if j % 2 == 0:
                return raw[:j], raw[j + 2 :]
            i = j + 1
    j = raw.find(b"\x00")
    return (raw, b"") if j < 0 else (raw[:j], raw[j + 1 :])


def _decode(enc: int, raw: bytes) -> str:
    if enc not in _ENCODINGS:
        raise TagError("unknown text encoding")
    return raw.decode(_ENCODINGS[enc], "replace").rstrip("\x00")


@dataclass
class _Frame:
    fid: bytes
    flags: bytes
    data: bytes


@dataclass
class _Id3:
    version: int
    size: int  # of the frames + padding (without the 10-byte header)
    frames: list = field(default_factory=list)

    @classmethod
    def parse(cls, blob: bytes) -> "_Id3":
        if blob[:3] != b"ID3" or len(blob) < 10:
            raise TagError("no ID3v2 tag", "noTag")
        version, flags = blob[3], blob[5]
        if version not in (3, 4) or blob[4] != 0:
            raise TagError(f"ID3v2.{version} is not supported")
        if flags:
            raise TagError("ID3 tag uses unsynchronisation, an extended header or a footer")
        size = _syncsafe(blob[6:10])
        body = blob[10 : 10 + size]
        if len(body) != size:
            raise TagError("ID3 tag runs past the end of the file")
        tag, i = cls(version, size), 0
        while i + 10 <= size and body[i : i + 4] != b"\x00\x00\x00\x00":
            fid = body[i : i + 4]
            if not re.fullmatch(rb"[A-Z0-9]{4}", fid):
                raise TagError("unreadable ID3 frame")
            n = _syncsafe(body[i + 4 : i + 8]) if version == 4 else int.from_bytes(body[i + 4 : i + 8], "big")
            if i + 10 + n > size:
                raise TagError("ID3 frame runs past the tag")
            tag.frames.append(_Frame(fid, body[i + 8 : i + 10], body[i + 10 : i + 10 + n]))
            i += 10 + n
        if body[i:].strip(b"\x00"):
            raise TagError("data after the ID3 frames")
        if tag.serialize(size) != blob[: 10 + size]:
            raise TagError("ID3 tag does not round-trip")
        return tag

    def frames_bytes(self) -> bytes:
        out = bytearray()
        for f in self.frames:
            n = len(f.data)
            out += f.fid + (_to_syncsafe(n) if self.version == 4 else n.to_bytes(4, "big")) + f.flags + f.data
        return bytes(out)

    def serialize(self, size: int) -> bytes:
        body = self.frames_bytes()
        if len(body) > size:
            raise TagError("frames do not fit")
        return b"ID3" + bytes([self.version, 0, 0]) + _to_syncsafe(size) + body + b"\x00" * (size - len(body))

    # -- the fields Cratify edits --
    def _text_frame(self, text: str) -> bytes:
        return b"\x03" + text.encode("utf-8") if self.version == 4 else b"\x01" + text.encode("utf-16")

    def _empty_desc(self) -> bytes:
        return b"\x00" if self.version == 4 else "".encode("utf-16") + b"\x00\x00"

    def _comms(self):
        """(frame, language, description, text) of every COMM frame."""
        for f in self.frames:
            if f.fid == b"COMM" and len(f.data) >= 4:
                enc = f.data[0]
                desc, text = _split_text(enc, f.data[4:])
                yield f, f.data[1:4], _decode(enc, desc), _decode(enc, text)

    def genre(self) -> str:
        for f in self.frames:
            if f.fid == b"TCON" and f.data:
                return _decode(f.data[0], f.data[1:]).split("\x00")[0].strip()
        return ""

    def comment(self) -> str:
        """The comment Serato shows: the empty-description COMM in "eng", else the first empty-description one."""
        found = [(lang, text) for _, lang, desc, text in self._comms() if desc == ""]
        for lang, text in found:
            if lang.lower() == b"eng":
                return text
        return found[0][1] if found else ""

    def set_genre(self, text: str) -> None:
        data = self._text_frame(text)
        tcons = [f for f in self.frames if f.fid == b"TCON"]
        if tcons:
            tcons[0].data, tcons[0].flags = data, b"\x00\x00"
            self.frames = [f for f in self.frames if f.fid != b"TCON" or f is tcons[0]]
        else:
            self.frames.append(_Frame(b"TCON", b"\x00\x00", data))

    def set_comment(self, text: str) -> None:
        body = self._empty_desc() + self._text_frame(text)[1:]
        enc = b"\x03" if self.version == 4 else b"\x01"
        has_eng = False
        for f, lang, desc, _ in list(self._comms()):
            if desc == "":
                f.data, f.flags = enc + lang + body, b"\x00\x00"
                has_eng |= lang.lower() == b"eng"
        if not has_eng:
            self.frames.append(_Frame(b"COMM", b"\x00\x00", enc + b"eng" + body))

    def _geobs(self, description: bytes):
        """(frame, offset of its data) for GEOB frames with this description."""
        for f in self.frames:
            if f.fid != b"GEOB" or not f.data:
                continue
            enc = f.data[0]
            if enc != 0:
                continue  # Serato writes Latin-1 headers
            parts = f.data[1:].split(b"\x00", 3)
            if len(parts) == 4 and parts[2] == description:
                yield f, len(f.data) - len(parts[3])

    def color(self) -> int | None:
        for f, at in self._geobs(b"Serato Markers2"):
            return _markers2_text_color(f.data[at:], KEEP)[1]
        return None

    def set_color(self, color: int) -> bool:
        """Set the color in Markers2 (and the older Markers_). False if the file has no Serato data."""
        done = False
        for f, at in self._geobs(b"Serato Markers2"):
            f.data = f.data[:at] + _markers2_text_color(f.data[at:], color)[0]
            done = True
        for f, at in self._geobs(b"Serato Markers_"):
            v1 = f.data[at:]
            if v1[:2] != b"\x02\x05" or len(v1) < 6:
                continue
            off = 6 + int.from_bytes(v1[2:6], "big") * 22
            if off + 4 > len(v1) or any(x & 0x80 for x in v1[off : off + 4]):
                continue  # not the layout we know: leave the older block alone (Markers2 is what Serato 4 reads)
            f.data = f.data[: at + off] + _s32_encode(color) + f.data[at + off + 4 :]
        return done

    def cues(self) -> dict[int, dict] | None:
        """slot -> {ms, color, name}; None when the file has no Markers2 block (Serato has not written one)."""
        for f, at in self._geobs(b"Serato Markers2"):
            return _markers2_blob_cues(f.data[at:], None)[1]
        return None

    def set_cues(self, edits: dict, color: int) -> None:
        """Set these cue slots (None: remove) in Markers2, started with the song's `color` if there is none, and
        in the older Markers_ block where the file has one."""
        found = False
        for f, at in self._geobs(b"Serato Markers2"):
            f.data = f.data[:at] + _markers2_blob_cues(f.data[at:], edits)[0]
            found = True
        if not found:
            self.frames.append(_Frame(b"GEOB", b"\x00\x00", _GEOB_HEAD + b"Serato Markers2\x00" + _new_markers2(color, edits)))
        for f, at in self._geobs(b"Serato Markers_"):
            f.data = f.data[:at] + _v1_set_cues(f.data[at:], {s: c for s, c in edits.items() if s < _V1_CUES}, m4a=False)

    def beatgrid(self) -> list[dict] | None:
        for f, at in self._geobs(b"Serato BeatGrid"):
            return _parse_beatgrid(f.data[at:])
        return None

    def grid_locked(self) -> bool:
        for f, at in self._geobs(b"Serato Markers2"):
            return _markers2_bpm_locked(f.data[at:])
        return False

    def set_beatgrid(self, grid: dict) -> None:
        """Write the beatgrid (see _edit_grid_data): the frame grows or shrinks by 8 bytes a marker."""
        for f, at in self._geobs(b"Serato BeatGrid"):
            f.data = f.data[:at] + _edit_grid_data(f.data[at:], grid)
            return
        raise TagError("the file has no beatgrid", "noGrid")


# ---------- MP4 ----------
def _atoms(buf: bytes, start: int, end: int):
    """(type, start, size, header size) of each atom between start and end."""
    i = start
    while i + 8 <= end:
        size, typ = struct.unpack(">I4s", buf[i : i + 8])
        hdr = 8
        if size == 1:
            size, hdr = struct.unpack(">Q", buf[i + 8 : i + 16])[0], 16
        elif size == 0:
            size = end - i
        if size < hdr or i + size > end:
            raise TagError("unreadable MP4 atom")
        yield typ, i, size, hdr
        i += size
    if i != end:
        raise TagError("MP4 atoms do not fill their parent")


def _child(buf: bytes, start: int, end: int, typ: bytes):
    for t, s, n, h in _atoms(buf, start, end):
        if t == typ:
            return s, n, h
    raise TagError(f"no {typ.decode('latin-1')} atom")


def _mp4_text_item(typ: bytes, text: str) -> bytes:
    value = text.encode("utf-8")
    data = struct.pack(">I4sII", 16 + len(value), b"data", 1, 0) + value
    return struct.pack(">I4s", 8 + len(data), typ) + data


def _mp4_item_text(item: bytes) -> str:
    for t, s, n, h in _atoms(item, 8, len(item)):
        if t == b"data":
            return item[s + 16 : s + n].decode("utf-8", "replace")
    return ""


def _mp4_freeform_name(item: bytes) -> tuple[bytes, bytes, int, int]:
    """(mean, name, data payload start, payload end) of a '----' item."""
    mean = name = b""
    payload = None
    for t, s, n, h in _atoms(item, 8, len(item)):
        if t == b"mean":
            mean = item[s + 12 : s + n]
        elif t == b"name":
            name = item[s + 12 : s + n]
        elif t == b"data":
            payload = (s + 16, s + n)
    if payload is None:
        raise TagError("freeform item without data")
    return mean, name, *payload


_M4A_V2_HEAD = b"application/octet-stream\x00\x00Serato Markers2\x00"
_M4A_V1_HEAD = b"application/octet-stream\x00\x00Serato Markers_\x00"


def _m4a_item_color(item: bytes, color) -> tuple[bytes, int | None]:
    """(item with its Serato color set, or unchanged with KEEP; the color it had) for a com.serato.dj item."""
    mean, name, ps, pe = _mp4_freeform_name(item)
    if mean != b"com.serato.dj" or name not in (b"markersv2", b"markers"):
        return item, None
    outer_text = item[ps:pe]
    end = outer_text.find(b"\x00")
    end = len(outer_text) if end < 0 else end
    outer = _b64_decode_exact(outer_text[:end])
    if name == b"markersv2":
        if not outer.startswith(_M4A_V2_HEAD):
            raise TagError("unknown markersv2 layout")
        inner, old = _markers2_text_color(outer[len(_M4A_V2_HEAD) :], color)
        new_outer = outer[: len(_M4A_V2_HEAD)] + inner
    else:
        if not outer.startswith(_M4A_V1_HEAD):
            return item, None
        v1 = outer[len(_M4A_V1_HEAD) :]
        off = 6 + int.from_bytes(v1[2:6], "big") * 19
        if v1[:2] != b"\x02\x05" or off + 4 > len(v1) or v1[off] != 0:
            return item, None  # not the layout we know: leave the older block alone
        old = int.from_bytes(v1[off + 1 : off + 4], "big")
        if color is KEEP:
            return item, old
        new_outer = outer[: len(_M4A_V1_HEAD) + off] + b"\x00" + color.to_bytes(3, "big") + outer[len(_M4A_V1_HEAD) + off + 4 :]
    if color is KEEP:
        return item, old
    return item[:ps] + _b64_encode_like(new_outer, outer_text[:end]) + outer_text[end:] + item[pe:], old


# ---------- hot cues ----------
# Serato keeps a song's hot cues only in the file (Serato 4's databases have no table for them) and reads them
# whenever it loads the song. Each is a CUE entry of the Markers2 payload: 00, slot, position in ms (4 bytes),
# 00, color RRGGBB, 00 00, name (UTF-8) + NUL. Where a file also has the older "Serato Markers_" block, Serato
# keeps its first five cue slots in step (checked on a real library: every one matched), so we do too.
# The beatgrid is also only in the file ("Serato BeatGrid": 01 00, the number of markers, then each marker's
# position in s as a 32-bit float followed by the beats to the next marker, or for the last one the tempo as a
# float; ID3 files mostly have one more byte after that). The databases only keep the BPM and the lock flag.
# Each marker is a bar start ("bar marker" in Serato's beatgrid editor): a grid with tempo changes is a few of
# them. Cratify moves markers, adds and removes them; Serato's own grids with tempo changes do not change the
# database's BPM either (a real one: BPM 128.07, segments of 36.1 and 127.78 BPM), so only the file is written.
CUE_SLOTS = 8  # Serato DJ Pro's hot cues 1–8 are slots 0–7
CUE_NAME_MAX = 64  # characters (the page refuses longer names too)
CUE_MS_MAX = (1 << 24) - 1  # the older block stores positions in 24 bits (4 h 39 min)
_V1_CUES = 5  # cue slots in the older block (the 9 entries after them are loops)
_MARKERS2_MIN = 470  # Serato pads a Markers2 block to at least this many bytes
_M4A_ROOM = 4096  # free room left after ilst when an M4A file has to be written again to fit its tags
_GEOB_HEAD = b"\x00application/octet-stream\x00\x00"  # Latin-1, the MIME type, no file name (then the description)
_M4A_GRID_HEAD = b"application/octet-stream\x00\x00Serato BeatGrid\x00"
# The older block's cue entries: ID3 (22 bytes, positions and colors in serato32) and M4A (19 bytes).
_V1_ID3_UNSET = b"\x7f" * 10 + b"\x00" + b"\x7f" * 5 + bytes(6)
_V1_M4A_UNSET = b"\xff" * 8 + b"\x00" + b"\xff" * 4 + b"\x00" + bytes(5)


def _same_cue(a: dict | None, b: dict | None) -> bool:
    if a is None or b is None:
        return a is None and b is None
    return int(a["ms"]) == int(b["ms"]) and int(a["color"]) == int(b["color"]) and (a.get("name") or "") == (b.get("name") or "")


def _b64_lines(data: bytes, *, width: int = 72, eq: bool = False, end_nl: bool = False) -> bytes:
    """`data` in base64, in lines of `width` characters, with or without '=' padding and a final newline.
    The defaults are Serato's Markers2 text; its M4A items use '=' and end every line with a newline."""
    enc = base64.b64encode(data)
    if not eq:
        enc = enc.rstrip(b"=")
    out = b"\n".join(enc[i : i + width] for i in range(0, len(enc), width))
    return out + b"\n" if end_nl else out


def _b64_layout(data: bytes, like: bytes | None) -> bytes:
    """`data` in base64 laid out like `like` (its line width, '=' padding and final newline), else as Markers2."""
    if like is None:
        return _b64_lines(data)
    lines = like.rstrip(b"\n").split(b"\n")
    return _b64_lines(data, width=len(lines[0]) if len(lines) > 1 else 72, eq=like.rstrip(b"\n").endswith(b"="), end_nl=like.endswith(b"\n"))


def _decode_laid_out(text: bytes) -> bytes:
    """Decode base64 whose layout _b64_layout reproduces exactly (else it is not understood and not rewritten)."""
    chars = text.replace(b"\n", b"")
    try:
        data = base64.b64decode(chars + b"=" * (-len(chars) % 4), validate=True)
    except (binascii.Error, ValueError):
        raise TagError("unreadable base64") from None
    if _b64_layout(data, text) != text:
        raise TagError("unknown base64 layout")
    return data


def _entry(name: bytes, data: bytes) -> bytes:
    return name + b"\x00" + len(data).to_bytes(4, "big") + data


def _cue_from(d: bytes) -> tuple[int, dict]:
    if len(d) < 13 or d[0] != 0 or d[6] != 0 or d[10:12] != b"\x00\x00" or d[-1] != 0:
        raise TagError("unexpected CUE entry")
    try:
        name = d[12:-1].decode("utf-8")
    except UnicodeDecodeError:
        raise TagError("unreadable cue name") from None
    return d[1], {"ms": int.from_bytes(d[2:6], "big"), "color": int.from_bytes(d[7:10], "big"), "name": name}


def _cue_entry(slot: int, cue: dict) -> bytes:
    name = (cue.get("name") or "").encode("utf-8")
    return _entry(b"CUE", b"\x00" + bytes([slot]) + int(cue["ms"]).to_bytes(4, "big") + b"\x00" + int(cue["color"]).to_bytes(3, "big") + b"\x00\x00" + name + b"\x00")


def _markers2_cues(payload: bytes) -> dict[int, dict]:
    out = {}
    for name, start, n in _markers2_entries(payload):
        if name == b"CUE":
            slot, cue = _cue_from(payload[start : start + n])
            out[slot] = cue
    return out


def _markers2_set_cues(payload: bytes, edits: dict[int, dict | None]) -> bytes:
    """The payload with these cue slots set (None: removed). The cues stay where Serato put them, by slot;
    every other entry and the bytes after the last one are kept as they are."""
    entries = _markers2_entries(payload)
    cues = _markers2_cues(payload)
    for slot, cue in edits.items():
        if cue is None:
            cues.pop(slot, None)
        else:
            cues[slot] = cue
    block = b"".join(_cue_entry(s, cues[s]) for s in sorted(cues))
    raw = [(name, payload[start - 5 - len(name) : start + n]) for name, start, n in entries]
    names = [name for name, _ in raw]
    if b"CUE" in names:
        at = names.index(b"CUE")
    elif b"LOOP" in names:
        at = names.index(b"LOOP")
    else:  # after BPMLOCK, else after COLOR (Serato: COLOR, BPMLOCK, CUE…, LOOP…)
        at = next((names.index(n) + 1 for n in (b"BPMLOCK", b"COLOR") if n in names), 0)
    kept = [r for name, r in raw if name != b"CUE"]
    at -= sum(1 for name in names[:at] if name == b"CUE")
    end = entries[-1][1] + entries[-1][2] if entries else 2
    return b"\x01\x01" + b"".join(kept[:at]) + block + b"".join(kept[at:]) + payload[end:]


def _markers2_blob_cues(blob: bytes, edits: dict | None) -> tuple[bytes, dict[int, dict]]:
    """blob = b'\\x01\\x01' + base64 text + NUL padding (the GEOB data / the payload inside M4A's markersv2).
    Returns (blob with these cue edits, or unchanged when edits is None; the cues it had)."""
    if blob[:2] != b"\x01\x01":
        raise TagError("unknown Serato Markers2 layout")
    end = blob.find(b"\x00", 2)
    end = len(blob) if end < 0 else end
    if blob[end:].strip(b"\x00"):
        raise TagError("unknown Serato Markers2 layout")
    text = blob[2:end]
    payload = _decode_laid_out(text)
    old = _markers2_cues(payload)
    if edits is None:
        return blob, old
    content = b"\x01\x01" + _b64_layout(_markers2_set_cues(payload, edits), text)
    return content.ljust(max(len(blob), len(content) + 1), b"\x00"), old


def _new_markers2(color: int, edits: dict) -> bytes:
    """A Markers2 block as Serato starts one: the song's color, BPM lock off, then the cues."""
    payload = b"\x01\x01" + _entry(b"COLOR", b"\x00" + color.to_bytes(3, "big")) + _entry(b"BPMLOCK", b"\x00") + b"\x00"
    content = b"\x01\x01" + _b64_layout(_markers2_set_cues(payload, edits), None)
    return content.ljust(max(_MARKERS2_MIN, len(content) + 1), b"\x00")


def _v1_cue_entry(cue: dict | None, m4a: bool) -> bytes:
    if m4a:
        if cue is None:
            return _V1_M4A_UNSET
        return int(cue["ms"]).to_bytes(4, "big") + b"\xff" * 4 + b"\x00" + b"\xff" * 4 + b"\x00" + int(cue["color"]).to_bytes(3, "big") + b"\x01\x00"
    if cue is None:
        return _V1_ID3_UNSET
    return b"\x00" + _s32_encode(int(cue["ms"])) + b"\x7f" * 5 + b"\x00" + b"\x7f" * 5 + _s32_encode(int(cue["color"])) + b"\x01\x00"


def _v1_known_cue(e: bytes, m4a: bool) -> bool:
    """Whether a cue entry of the older block is laid out as Serato writes it (set or empty)."""
    if m4a:
        return e == _V1_M4A_UNSET or (e[4:14] == b"\xff" * 4 + b"\x00" + b"\xff" * 4 + b"\x00" and e[17:19] == b"\x01\x00")
    return e == _V1_ID3_UNSET or (e[0] == 0 and e[5:10] == b"\x7f" * 5 and e[10] == 0 and e[11:16] == b"\x7f" * 5 and e[20:22] == b"\x01\x00" and not any(x & 0x80 for x in e[1:5] + e[16:20]))


def _v1_set_cues(v1: bytes, edits: dict, m4a: bool) -> bytes:
    """The older block (02 05, 14 entries, the track color) with the edited cue slots 0–4 rewritten."""
    size = 19 if m4a else 22
    if v1[:2] != b"\x02\x05" or int.from_bytes(v1[2:6], "big") != 14 or len(v1) < 6 + 14 * size:
        raise TagError("unknown Serato Markers_ layout")
    out = bytearray(v1)
    for slot in range(_V1_CUES):
        at = 6 + slot * size
        if not _v1_known_cue(v1[at : at + size], m4a):
            raise TagError("unknown Serato Markers_ layout")
        if slot in edits:
            out[at : at + size] = _v1_cue_entry(edits[slot], m4a)
    return bytes(out)


def _parse_beatgrid(g: bytes) -> list[dict] | None:
    """Serato's beatgrid: markers {pos (s), beats (to the next marker)} and a last one {pos, bpm}."""
    if len(g) < 6 or g[:2] != b"\x01\x00":
        return None
    n = int.from_bytes(g[2:6], "big")
    if n < 1 or len(g) < 6 + 8 * n:
        return None
    out = []
    for i in range(n):
        pos = struct.unpack(">f", g[6 + 8 * i : 10 + 8 * i])[0]
        if i < n - 1:
            out.append({"pos": pos, "beats": int.from_bytes(g[10 + 8 * i : 14 + 8 * i], "big")})
        else:
            out.append({"pos": pos, "bpm": struct.unpack(">f", g[10 + 8 * i : 14 + 8 * i])[0]})
    return out if _usable_grid(out) else None


GRID_MARKERS_MAX = 64  # markers in a beatgrid (Serato's own grids have a few at most)


def _usable_grid(grid) -> bool:
    """Whether a beatgrid is one Serato can use: 1–64 markers, positions rising (from -60 s: Serato writes a few
    below 0), whole beats between markers and a last tempo of 20–400 BPM."""
    if not isinstance(grid, list) or not 1 <= len(grid) <= GRID_MARKERS_MAX:
        return False
    prev = None
    for i, m in enumerate(grid):
        pos = m.get("pos") if isinstance(m, dict) else None
        if not isinstance(pos, (int, float)) or not -60 <= pos <= CUE_MS_MAX / 1000 or (prev is not None and pos <= prev):
            return False
        prev = pos
        if i < len(grid) - 1:
            if not isinstance(m.get("beats"), int) or m["beats"] < 1:
                return False
        elif not isinstance(m.get("bpm"), (int, float)) or not 20 <= m["bpm"] <= 400:
            return False
    return True


def _f32(v: float) -> bytes:
    return struct.pack(">f", float(v))


def _same_grid(a: list[dict] | None, b: list[dict] | None) -> bool:
    """Whether two beatgrids are the same as the file stores them (positions and tempo as 32-bit floats)."""
    if a is None or b is None:
        return a is None and b is None
    if len(a) != len(b):
        return False
    for i, (x, y) in enumerate(zip(a, b)):
        if _f32(x["pos"]) != _f32(y["pos"]):
            return False
        if i < len(a) - 1:
            if int(x.get("beats", -1)) != int(y.get("beats", -2)):
                return False
        elif "bpm" not in x or "bpm" not in y or _f32(x["bpm"]) != _f32(y["bpm"]):
            return False
    return True


def _edit_grid_data(raw: bytes, grid: dict) -> bytes:
    """The "Serato BeatGrid" data with grid["value"]'s markers (positions, the beats between markers and the last
    tempo; markers may have been added or removed). The bytes Serato writes after the markers stay as they are.
    grid["was"] is the grid the page read: if the file now has another one (Serato analysed or edited it
    meanwhile), nothing is written."""
    old = _parse_beatgrid(raw)
    if old is None:
        raise TagError("unreadable beatgrid")
    if not _same_grid(old, grid.get("was")):
        raise TagError("the beatgrid was changed in Serato", "gridChanged")
    new = grid["value"]
    if not _usable_grid(new):
        raise TagError("unusable beatgrid")
    last = len(new) - 1
    body = b"".join(_f32(m["pos"]) + (int(m["beats"]).to_bytes(4, "big") if i < last else _f32(m["bpm"])) for i, m in enumerate(new))
    return raw[:2] + len(new).to_bytes(4, "big") + body + raw[6 + 8 * len(old) :]


def _markers2_bpm_locked(blob: bytes) -> bool:
    """Whether a Markers2 block (01 01 + base64) has Serato's BPM lock on (its beatgrid cannot be edited there)."""
    end = blob.find(b"\x00", 2)
    payload = _decode_laid_out(blob[2 : len(blob) if end < 0 else end])
    return any(name == b"BPMLOCK" and n >= 1 and payload[start] != 0 for name, start, n in _markers2_entries(payload))


def _check_cues(edits: dict) -> None:
    for slot, cue in edits.items():
        if not isinstance(slot, int) or not 0 <= slot < CUE_SLOTS:
            raise TagError(f"no hot cue slot {slot}")
        if cue is not None and not (0 <= int(cue["ms"]) <= CUE_MS_MAX and 0 <= int(cue["color"]) <= 0xFFFFFF and len(cue.get("name") or "") <= CUE_NAME_MAX):
            raise TagError("unusable hot cue")


def _m4a_replace_payload(item: bytes, payload: bytes) -> bytes:
    """A '----' item with another data payload (the atom sizes follow)."""
    parts = []
    for t, s, n, h in _atoms(item, 8, len(item)):
        if t == b"data":
            parts.append(struct.pack(">I4s", 8 + 8 + len(payload), b"data") + item[s + 8 : s + 16] + payload)
        else:
            parts.append(item[s : s + n])
    body = b"".join(parts)
    return struct.pack(">I4s", 8 + len(body), b"----") + body


def _m4a_freeform(name: bytes, payload: bytes) -> bytes:
    """A com.serato.dj item as Serato writes it (UTF-8 data, locale 0)."""
    mean = struct.pack(">I4sI", 12 + 13, b"mean", 0) + b"com.serato.dj"
    nm = struct.pack(">I4sI", 12 + len(name), b"name", 0) + name
    data = struct.pack(">I4sII", 16 + len(payload), b"data", 1, 0) + payload
    return struct.pack(">I4s", 8 + len(mean) + len(nm) + len(data), b"----") + mean + nm + data


class _M4a:
    """The ilst of an MP4 file and the free atom after it (moov/udta/meta/ilst + free)."""

    def __init__(self, f):
        size = os.fstat(f.fileno()).st_size
        offset = 0
        moov = None
        while offset + 8 <= size:
            f.seek(offset)
            head = f.read(16)
            n, typ = struct.unpack(">I4s", head[:8])
            hdr = 8
            if n == 1:
                n, hdr = struct.unpack(">Q", head[8:16])[0], 16
            elif n == 0:
                n = size - offset
            if n < 8:
                raise TagError("unreadable MP4 file")
            if typ == b"moov":
                moov = (offset, n, hdr)
                break
            offset += n
        if moov is None:
            raise TagError("no moov atom")
        self.moov_at, moov_size, moov_h = moov
        self.size = size
        f.seek(self.moov_at)
        self.moov = f.read(moov_size)
        udta_s, udta_n, udta_h = _child(self.moov, moov_h, len(self.moov), b"udta")
        meta_s, meta_n, meta_h = _child(self.moov, udta_s + udta_h, udta_s + udta_n, b"meta")
        self.chain = [(0, moov_h), (udta_s, udta_h), (meta_s, meta_h)]  # the atoms around ilst
        children = list(_atoms(self.moov, meta_s + meta_h + 4, meta_s + meta_n))
        k = next((i for i, c in enumerate(children) if c[0] == b"ilst"), None)
        if k is None:
            raise TagError("no ilst atom")
        _, self.ilst_s, self.ilst_n, ilst_h = children[k]
        if ilst_h != 8:
            raise TagError("unexpected ilst header")
        nxt = children[k + 1] if k + 1 < len(children) else None
        self.free_n = nxt[2] if nxt and nxt[0] == b"free" and nxt[3] == 8 else 0
        self.items = [self.moov[s : s + n] for _, s, n, _ in _atoms(self.moov, self.ilst_s + 8, self.ilst_s + self.ilst_n)]

    def _find(self, typ: bytes) -> list[int]:
        return [i for i, it in enumerate(self.items) if it[4:8] == typ]

    def genre(self) -> str:
        i = self._find(b"\xa9gen")
        return _mp4_item_text(self.items[i[0]]).strip() if i else ""

    def comment(self) -> str:
        i = self._find(b"\xa9cmt")
        return _mp4_item_text(self.items[i[0]]) if i else ""

    def _set_text(self, typ: bytes, text: str) -> None:
        at = self._find(typ)
        keep = [it for k, it in enumerate(self.items) if k not in at[1:]]
        if typ == b"\xa9gen":
            keep = [it for it in keep if it[4:8] != b"gnre"]  # the numeric genre would compete with ours
        self.items = keep
        at = self._find(typ)
        if not text:
            self.items = [it for it in self.items if it[4:8] != typ]
        elif at:
            self.items[at[0]] = _mp4_text_item(typ, text)
        else:
            self.items.append(_mp4_text_item(typ, text))

    def set_genre(self, text: str) -> None:
        self._set_text(b"\xa9gen", text)

    def set_comment(self, text: str) -> None:
        self._set_text(b"\xa9cmt", text)

    def color(self) -> int | None:
        for it in self.items:
            if it[4:8] == b"----":
                item, old = _m4a_item_color(it, KEEP)
                if old is not None and _mp4_freeform_name(it)[1] == b"markersv2":
                    return old
        return None

    def set_color(self, color: int) -> bool:
        done = False
        for k, it in enumerate(self.items):
            if it[4:8] == b"----":
                new, old = _m4a_item_color(it, color)
                if old is not None and _mp4_freeform_name(it)[1] == b"markersv2":
                    done = True
                self.items[k] = new
        return done

    def _serato(self, name: bytes, head: bytes) -> tuple[int, bytes, bytes, bytes] | None:
        """(item index, its base64 text, NULs after it, the decoded data after `head`) of a com.serato.dj item."""
        for k, it in enumerate(self.items):
            if it[4:8] != b"----":
                continue
            mean, nm, ps, pe = _mp4_freeform_name(it)
            if mean != b"com.serato.dj" or nm != name:
                continue
            text = it[ps:pe]
            cut = text.find(b"\x00")
            text, tail = (text, b"") if cut < 0 else (text[:cut], text[cut:])
            if tail.strip(b"\x00"):
                raise TagError(f"unknown {name.decode()} layout")
            data = _decode_laid_out(text)
            if not data.startswith(head):
                raise TagError(f"unknown {name.decode()} layout")
            return k, text, tail, data[len(head) :]
        return None

    def cues(self) -> dict[int, dict] | None:
        got = self._serato(b"markersv2", _M4A_V2_HEAD)
        return None if got is None else _markers2_blob_cues(got[3], None)[1]

    def set_cues(self, edits: dict, color: int) -> None:
        """As _Id3.set_cues: the cues in "markersv2" (started if missing) and the older "markers" if present."""
        v2, v1 = self._serato(b"markersv2", _M4A_V2_HEAD), self._serato(b"markers", _M4A_V1_HEAD)
        if v2 is None:
            if v1 is not None:
                raise TagError("unknown Serato markers layout")
            # Only the current block, as Serato 4 starts one in MP3s (the older one would not fit into the spare
            # room of many files). Serato's own layout for these items: base64 with '=', lines of 72, each
            # ending in a newline; placed among the other com.serato.dj items by name, as Serato orders them.
            item = _m4a_freeform(b"markersv2", _b64_lines(_M4A_V2_HEAD + _new_markers2(color, edits), eq=True, end_nl=True))
            names = [_mp4_freeform_name(it)[:2] if it[4:8] == b"----" else None for it in self.items]
            serato = [k for k, n in enumerate(names) if n and n[0] == b"com.serato.dj"]
            at = next((k for k in serato if names[k][1] > b"markersv2"), serato[-1] + 1 if serato else len(self.items))
            self.items.insert(at, item)
            return
        k, text, tail, inner = v2
        self.items[k] = _m4a_replace_payload(self.items[k], _b64_layout(_M4A_V2_HEAD + _markers2_blob_cues(inner, edits)[0], text) + tail)
        if v1 is not None:
            k, text, tail, data = v1
            data = _v1_set_cues(data, {s: c for s, c in edits.items() if s < _V1_CUES}, m4a=True)
            self.items[k] = _m4a_replace_payload(self.items[k], _b64_layout(_M4A_V1_HEAD + data, text) + tail)

    def beatgrid(self) -> list[dict] | None:
        for it in self.items:
            if it[4:8] != b"----":
                continue
            mean, nm, ps, pe = _mp4_freeform_name(it)
            if mean == b"com.serato.dj" and nm == b"beatgrid":
                chars = it[ps:pe].split(b"\x00")[0].replace(b"\n", b"")
                chars = chars[: len(chars) - (len(chars) % 4 == 1)]  # Serato sometimes writes one character too many
                try:
                    data = base64.b64decode(chars + b"=" * (-len(chars) % 4))
                except (binascii.Error, ValueError):
                    return None
                return _parse_beatgrid(data[len(_M4A_GRID_HEAD) :]) if data.startswith(_M4A_GRID_HEAD) else None
        return None

    def grid_locked(self) -> bool:
        got = self._serato(b"markersv2", _M4A_V2_HEAD)
        return got is not None and _markers2_bpm_locked(got[3])

    def set_beatgrid(self, grid: dict) -> None:
        """Write the beatgrid in the "beatgrid" item, re-encoded in its own layout (longer or shorter when markers
        are added or removed). A layout Serato's reader forgives but that does not encode back (a character too
        many) is not touched."""
        got = self._serato(b"beatgrid", _M4A_GRID_HEAD)
        if got is None:
            raise TagError("the file has no beatgrid", "noGrid")
        k, text, tail, raw = got
        self.items[k] = _m4a_replace_payload(self.items[k], _b64_layout(_M4A_GRID_HEAD + _edit_grid_data(raw, grid), text) + tail)

    def region(self) -> tuple[int, bytes, bytes]:
        """(file offset, old bytes, new bytes) of ilst + the free atom after it, the same length."""
        old = self.moov[self.ilst_s : self.ilst_s + self.ilst_n + self.free_n]
        body = b"".join(self.items)
        ilst = struct.pack(">I4s", 8 + len(body), b"ilst") + body
        room = len(old) - len(ilst)
        # Fill the padding as the file had it (some writers use 0x01), so undoing an edit restores the file exactly.
        padding = self.moov[self.ilst_s + self.ilst_n + 8 : self.ilst_s + self.ilst_n + self.free_n]
        fill = max(set(padding), key=padding.count) if padding else 0
        if room == 0:
            new = ilst
        elif room >= 8:
            new = ilst + struct.pack(">I4s", room, b"free") + bytes([fill]) * (room - 8)
        else:
            raise TagError("not enough room in the file's tag area", "noRoom")
        return self.moov_at + self.ilst_s, old, new

    def grown(self) -> tuple[list, int]:
        """When ilst no longer fits its free atom: pieces for writing the file again with moov grown to hold it
        and _M4A_ROOM bytes of free room for later edits, and the file's new size. What follows moov (the audio)
        moves, so every chunk offset pointing past moov (stco / co64 of each track) moves with it. Anything
        unexpected (64-bit atom headers, fragmented files, offsets into moov) leaves the file alone."""
        no_room = TagError("not enough room in the file's tag area", "noRoom")
        if any(h != 8 for _, h in self.chain):
            raise no_room
        body = b"".join(self.items)
        region = struct.pack(">I4s", 8 + len(body), b"ilst") + body + struct.pack(">I4s", _M4A_ROOM, b"free") + bytes(_M4A_ROOM - 8)
        old_len = self.ilst_n + self.free_n
        delta = len(region) - old_len
        moov = bytearray(self.moov[: self.ilst_s] + region + self.moov[self.ilst_s + old_len :])
        for at, _ in self.chain:  # all before ilst, so where they were
            size = int.from_bytes(moov[at : at + 4], "big") + delta
            if size >= 1 << 32:
                raise no_room
            moov[at : at + 4] = size.to_bytes(4, "big")
        old_end = self.moov_at + len(self.moov)
        for typ, start, n in _chunk_offset_tables(moov):
            width = 4 if typ == b"stco" else 8
            count = int.from_bytes(moov[start + 12 : start + 16], "big")
            if 16 + count * width > n:
                raise TagError("unreadable chunk offset table")
            for i in range(count):
                at = start + 16 + i * width
                offset = int.from_bytes(moov[at : at + width], "big")
                if self.moov_at <= offset < old_end:
                    raise TagError("a chunk offset points into moov")
                if offset >= old_end:
                    offset += delta
                    if offset >= 1 << (8 * width):
                        raise no_room
                    moov[at : at + width] = offset.to_bytes(width, "big")
        return [(0, self.moov_at), bytes(moov), (old_end, self.size - old_end)], self.size + delta


def _chunk_offset_tables(moov: bytes) -> list[tuple[bytes, int, int]]:
    """(type, start, size) of each track's chunk offset table (moov/trak/mdia/minf/stbl/stco or co64)."""
    out = []
    for t, s, n, h in _atoms(moov, 8, len(moov)):
        if t in (b"mvex", b"moof"):
            raise TagError("fragmented MP4 files are not supported", "noRoom")
        if t != b"trak":
            continue
        ms, mn, mh = _child(moov, s + h, s + n, b"mdia")
        fs, fn, fh = _child(moov, ms + mh, ms + mn, b"minf")
        bs, bn, bh = _child(moov, fs + fh, fs + fn, b"stbl")
        out += [(t2, s2, n2) for t2, s2, n2, _ in _atoms(moov, bs + bh, bs + bn) if t2 in (b"stco", b"co64")]
    return out


# ---------- files ----------
@dataclass
class Plan:
    """How to change a file: same-length patches (offset, old bytes, new bytes), or a rewrite from pieces
    (bytes, or (offset, length) ranges of the original file)."""

    path: str
    patches: list = field(default_factory=list)
    pieces: list | None = None
    size: int = 0  # the file's size afterwards
    warnings: list = field(default_factory=list)  # e.g. "no Serato data for the color"


def _riff_chunks(f, size: int, big_endian: bool):
    """(id, header offset, data size) of each top-level chunk of a RIFF (WAV) or FORM (AIFF) file."""
    fmt = ">I" if big_endian else "<I"
    offset = 12
    while offset + 8 <= size:
        f.seek(offset)
        cid, n = f.read(4), struct.unpack(fmt, f.read(4))[0]
        yield cid, offset, n
        offset += 8 + n + (n & 1)


def _edit_cues(tag, cues: dict, color) -> None:
    """Apply cues = {edits: {slot: cue | None}, was: {slot: cue | None}, color} to a parsed tag. `was` is what
    the page saw in the file: if the file now has something else in such a slot (set in Serato meanwhile),
    nothing is written. A new Markers2 block starts with the song's color (the one being written, if any)."""
    edits, was = cues["edits"], cues.get("was") or {}
    _check_cues(edits)
    now = tag.cues() or {}
    for slot, before in was.items():
        if not _same_cue(now.get(slot), before):
            raise TagError("a hot cue was changed in Serato", "cueChanged")
    start = color if color is not KEEP else cues.get("color")
    tag.set_cues(edits, NO_COLOR if start is None else start)


def _edit_grid(tag, grid: dict) -> None:
    """Apply grid = {value, was} (see _edit_grid_data) to a parsed tag, unless Serato has the BPM locked."""
    if tag.grid_locked():
        raise TagError("the beatgrid is locked in Serato", "gridLocked")
    tag.set_beatgrid(grid)


def _edit_id3(tag_blob: bytes, genre, comment, color, plan: Plan, cues: dict | None = None, grid: dict | None = None) -> tuple[bytes, int]:
    """New bytes for an ID3 tag (same length if it fits its padding) and the old tag's total length."""
    tag = _Id3.parse(tag_blob)
    old_len = 10 + tag.size
    if grid is not None:
        _edit_grid(tag, grid)
    if cues is not None:
        _edit_cues(tag, cues, color)
    if genre is not KEEP:
        tag.set_genre(genre)
    if comment is not KEEP:
        tag.set_comment(comment)
    if color is not KEEP and not tag.set_color(color):
        plan.warnings.append("noSeratoData")
    body = len(tag.frames_bytes())
    size = tag.size if body <= tag.size else body + 2048  # rebuilt with room for later edits
    return tag.serialize(size), old_len


def plan_edit(path: str, *, genre=KEEP, comment=KEEP, color=KEEP, cues: dict | None = None, grid: dict | None = None) -> Plan:
    """Work out how to write these fields into the file, without writing anything. color: 0xRRGGBB, or
    NO_COLOR. cues: hot cues to set (see _edit_cues). grid: the beatgrid moved (see _edit_grid_data).
    Raises TagError when the file cannot be written safely."""
    ext = os.path.splitext(path)[1].lower()
    plan = Plan(path)
    try:
        f = open(path, "rb")
    except OSError as e:
        raise TagError(f"cannot read the file: {e.strerror}", "cannotRead", error=e.strerror) from None
    with f:
        size = os.fstat(f.fileno()).st_size
        plan.size = size
        if ext == ".mp3":
            head = f.read(10)
            if head[:3] != b"ID3":
                raise TagError("the file has no ID3v2 tag", "noTag")
            f.seek(0)
            blob = f.read(10 + _syncsafe(head[6:10]))
            new, old_len = _edit_id3(blob, genre, comment, color, plan, cues, grid)
            if len(new) == old_len:
                plan.patches.append((0, blob, new))
            else:
                plan.pieces = [new, (old_len, size - old_len)]
                plan.size = size - old_len + len(new)
        elif ext in (".wav", ".aif", ".aiff"):
            f.seek(0)
            head = f.read(12)
            big = head[:4] == b"FORM"
            if not ((head[:4] == b"RIFF" and head[8:12] == b"WAVE") or (big and head[8:12] in (b"AIFF", b"AIFC"))):
                raise TagError("unknown WAV / AIFF layout")
            chunks = list(_riff_chunks(f, size, big))
            id3 = [c for c in chunks if c[0] in (b"id3 ", b"ID3 ")]
            if not id3:
                raise TagError("the file has no ID3 chunk", "noTag")
            cid, at, n = id3[0]
            f.seek(at + 8)
            data = f.read(n)
            new, old_len = _edit_id3(data, genre, comment, color, plan, cues, grid)
            if len(new) == old_len:
                plan.patches.append((at + 8, data[:old_len], new))
            elif (cid, at, n) == chunks[-1] and at + 8 + n + (n & 1) == size:
                # The last chunk: write it again, longer, and update the chunk and file sizes.
                fmt = ">I" if big else "<I"
                chunk = new + data[old_len:]
                body = cid + struct.pack(fmt, len(chunk)) + chunk + (b"\x00" if len(chunk) & 1 else b"")
                total = at + len(body)
                plan.pieces = [head[:4] + struct.pack(fmt, total - 8) + head[8:12], (12, at - 12), body]
                plan.size = total
            else:
                raise TagError("not enough room in the file's ID3 chunk", "noRoom")
        elif ext in (".m4a", ".mp4", ".aac", ".alac"):
            m4a = _M4a(f)
            if grid is not None:
                _edit_grid(m4a, grid)
            if cues is not None:
                _edit_cues(m4a, cues, color)
            if genre is not KEEP:
                m4a.set_genre(genre)
            if comment is not KEEP:
                m4a.set_comment(comment)
            if color is not KEEP and not m4a.set_color(color):
                plan.warnings.append("noSeratoData")
            try:
                plan.patches.append(m4a.region())
            except TagError as e:
                if e.kind != "noRoom":
                    raise
                plan.pieces, plan.size = m4a.grown()  # write the file again with more room, as Serato does
        else:
            raise TagError(f"{ext or 'this'} files are not supported", "unsupported", ext=ext or "?")
    return plan


def _read_tag(path: str):
    """The file's parsed tag (_Id3 or _M4a), for reading."""
    ext = os.path.splitext(path)[1].lower()
    with open(path, "rb") as f:
        if ext == ".mp3":
            head = f.read(10)
            f.seek(0)
            tag = _Id3.parse(f.read(10 + _syncsafe(head[6:10])))
        elif ext in (".wav", ".aif", ".aiff"):
            head = f.read(12)
            size = os.fstat(f.fileno()).st_size
            id3 = [c for c in _riff_chunks(f, size, head[:4] == b"FORM") if c[0] in (b"id3 ", b"ID3 ")]
            if not id3:
                raise TagError("the file has no ID3 chunk", "noTag")
            f.seek(id3[0][1] + 8)
            tag = _Id3.parse(f.read(id3[0][2]))
        elif ext in (".m4a", ".mp4", ".aac", ".alac"):
            tag = _M4a(f)
        else:
            raise TagError(f"{ext or 'this'} files are not supported", "unsupported", ext=ext or "?")
        return tag


def read_tags(path: str) -> dict:
    """{'genre', 'comment', 'color'} as Serato reads them from the file (color None: no Serato data)."""
    tag = _read_tag(path)
    return {"genre": tag.genre(), "comment": tag.comment(), "color": tag.color()}


def read_cues(path: str) -> dict:
    """A song's hot cues and beatgrid as Serato keeps them in the file: {cues: [{slot, ms, color, name}],
    grid: [{pos, beats} …, {pos, bpm}] or None, block: whether Serato has written cue data into the file,
    gridLocked: whether Serato has the BPM (and so the beatgrid) locked, gridEditable: whether Apply can move the
    grid, shiftMs: how much later Serato's timeline runs than the player's (see serato_shift_ms)}.
    error: why the cues cannot be edited, when the file's cue data cannot be read (the grid is still given).
    Raises TagError when the file cannot be read (or is a kind Cratify cannot write cues into)."""
    try:
        tag = _read_tag(path)
    except OSError as e:
        raise TagError(f"cannot read the file: {e.strerror}", "cannotRead", error=e.strerror) from None
    try:
        cues, cues_error = tag.cues(), None
    except TagError as e:  # cue data in a layout Cratify cannot read: no cue editing, the beatgrid still shows
        cues, cues_error = None, e
    try:
        grid = tag.beatgrid()
    except TagError:
        grid = None
    out = {
        "cues": [{"slot": s, **c} for s, c in sorted((cues or {}).items())],
        "grid": grid,
        "block": cues is not None,
        "gridLocked": _locked(tag),
        "gridEditable": grid is not None and _grid_editable(tag, grid),
        "shiftMs": serato_shift_ms(path),
    }
    if cues_error is not None:
        out["error"] = reason(cues_error)
    return out


def _locked(tag) -> bool:
    try:
        return tag.grid_locked()
    except TagError:
        return True  # a Markers2 block Cratify cannot read: treat its beatgrid as not editable


def _grid_editable(tag, grid: list[dict]) -> bool:
    """Whether Apply could move this file's beatgrid: tried on the parsed tag (thrown away afterwards)."""
    try:
        _edit_grid(tag, {"value": grid, "was": grid})
        return True
    except TagError:
        return False


# Serato plays an MP3 that starts with a Xing / Info frame (the gapless header LAME and ffmpeg write) later than
# Apple's decoder, which the app's player and waveform use: its beatgrid sits 41–47 ms after a song's first sound
# on Apple's timeline, against 3–8 ms for MP3s without the frame (48 songs of a real library, 2026-12-12); DJs
# moving cues out of Serato report the same. Counted as an MPEG frame plus the decoder's 529-sample delay
# (1681 samples, 38.1 ms at 44.1 kHz). M4A files measured within ±10 ms of Apple's timeline: no shift.
_MP3_DECODER_DELAY = 529
_MP3_RATES = {3: (44100, 48000, 32000), 2: (22050, 24000, 16000), 0: (11025, 12000, 8000)}  # by MPEG version bits


def serato_shift_ms(path: str) -> float:
    """How many ms later a position in Serato (a cue, the beatgrid) is heard in Serato than the same number is in
    the app's player: Serato's time = player's time + this. 0 except for MP3s that start with a Xing / Info frame."""
    if os.path.splitext(path)[1].lower() != ".mp3":
        return 0.0
    try:
        with open(path, "rb") as f:
            head = f.read(10)
            start = 0
            if head[:3] == b"ID3" and len(head) == 10:
                start = 10 + _syncsafe(head[6:10]) + (10 if head[5] & 0x10 else 0)
            f.seek(start)
            data = f.read(4096)
    except (OSError, TagError):
        return 0.0
    i = 0
    while i + 4 <= len(data) and not (data[i] == 0xFF and data[i + 1] & 0xE0 == 0xE0):
        i += 1  # padding before the first frame
    if i + 4 > len(data):
        return 0.0
    version = (data[i + 1] >> 3) & 3
    rate_index = (data[i + 2] >> 2) & 3
    if version not in _MP3_RATES or rate_index == 3 or (data[i + 1] >> 1) & 3 != 1:  # layer III only
        return 0.0
    mono = (data[i + 3] >> 6) & 3 == 3
    side = (17 if mono else 32) if version == 3 else (9 if mono else 17)
    side += 0 if data[i + 1] & 1 else 2  # protection bit 0: a 16-bit CRC follows the header
    if data[i + 4 + side : i + 8 + side] not in (b"Xing", b"Info"):
        return 0.0
    frame = 1152 if version == 3 else 576
    return round((frame + _MP3_DECODER_DELAY) / _MP3_RATES[version][rate_index] * 1000, 3)


def write(plan: Plan) -> None:
    """Carry out a plan. Patches are checked against the file first (it must not have changed since the plan
    was made); a rewrite goes to a temporary file next to it, which then replaces it."""
    if plan.pieces is None:
        with open(plan.path, "r+b") as f:
            if os.fstat(f.fileno()).st_size != plan.size:
                raise TagError("the file changed", "changed")
            for offset, old, _ in plan.patches:
                f.seek(offset)
                if f.read(len(old)) != old:
                    raise TagError("the file changed", "changed")
            for offset, old, new in plan.patches:
                if len(new) != len(old):
                    raise TagError("a patch changes the length")
                f.seek(offset)
                f.write(new)
            f.flush()
            os.fsync(f.fileno())
        return
    target = Path(plan.path)
    fd, tmp = tempfile.mkstemp(dir=target.parent, prefix=".cratify-", suffix=target.suffix)
    try:
        with open(plan.path, "rb") as src, os.fdopen(fd, "wb") as out:
            for piece in plan.pieces:
                if isinstance(piece, bytes):
                    out.write(piece)
                    continue
                offset, length = piece
                src.seek(offset)
                left = length
                while left:
                    chunk = src.read(min(left, 1 << 20))
                    if not chunk:
                        raise TagError("the file changed", "changed")
                    out.write(chunk)
                    left -= len(chunk)
            out.flush()
            os.fsync(out.fileno())
        if os.path.getsize(tmp) != plan.size:
            raise TagError("the rewritten file has an unexpected size")
        shutil.copymode(plan.path, tmp)
        os.replace(tmp, plan.path)
    except BaseException:
        Path(tmp).unlink(missing_ok=True)
        raise


# ---------- many files at once (Apply to Serato) ----------
MANIFEST = "manifest.json"  # in a backup's files/ folder: [{path, backup, size}]


def _who(item: dict) -> dict:
    return {"asset": item.get("asset"), "path": item["path"], "song": item.get("song") or os.path.basename(item["path"])}


def _expected(item: dict) -> dict:
    """The keyword arguments of plan_edit for an item {path, genre?, comments?, color?} (color None: none)."""
    kw = {}
    if "genre" in item:
        kw["genre"] = item["genre"]
    if "comments" in item:
        kw["comment"] = item["comments"]
    if "color" in item:
        kw["color"] = NO_COLOR if item["color"] is None else item["color"]
    if "cues" in item:
        kw["cues"] = {
            "edits": {int(c["slot"]): c["cue"] for c in item["cues"]},
            "was": {int(c["slot"]): c["cue"] for c in item.get("cuesWas", [])},
            "color": item.get("trackColor"),
        }
    if "grid" in item:
        kw["grid"] = {"value": item["grid"], "was": item.get("gridWas")}
    return kw


_CUE_FIELDS = ("cues", "cuesWas", "trackColor", "grid", "gridWas")


def plan_files(items: list[dict]) -> tuple[list[tuple[dict, Plan]], list[dict]]:
    """Plan writing each song's fields into its file. items: {asset, path, song, genre?, comments?, color?,
    cues?, grid?…} (see file_tags in apply.py). Returns the plans and the songs whose file cannot be written as
    planned ({asset, path, song, reason}). When only the hot cues or the beatgrid cannot be written (changed in
    Serato meanwhile, say), the genre, comment and color still are, since the database gets them too: such a song
    is planned without its cue and grid edits and also listed."""
    plans, skipped = [], []
    for item in items:
        try:
            plans.append((item, plan_edit(item["path"], **_expected(item))))
            continue
        except TagError as e:
            error = e
        rest = {k: v for k, v in item.items() if k not in _CUE_FIELDS}
        if len(rest) < len(item) and any(k in rest for k in ("genre", "comments", "color")):
            try:
                plans.append((rest, plan_edit(rest["path"], **_expected(rest))))
                skipped.append({**_who(item), "reason": tr("fileTags.othersWritten", reason=reason(error))})
                continue
            except TagError:
                pass
        skipped.append({**_who(item), "reason": reason(error)})
    return plans, skipped


def _clone(src, dst) -> None:
    """Copy a file as an APFS clone (instant, no extra space); a plain copy on other file systems."""
    r = subprocess.run(["/bin/cp", "-c", "-p", str(src), str(dst)], capture_output=True)
    if r.returncode != 0:
        shutil.copy2(src, dst)
    if os.path.getsize(dst) != os.path.getsize(src):
        raise OSError(f"copy of {src} is incomplete")


def backup_files(paths: list[str], dest: Path) -> list[dict]:
    """Clone these files into dest (a backup's files/ folder) and list them in its manifest."""
    dest.mkdir(parents=True, exist_ok=True)
    entries = []
    for n, path in enumerate(paths, 1):
        name = f"{n:05d}{Path(path).suffix.lower()}"
        _clone(path, dest / name)
        entries.append({"path": path, "backup": name, "size": os.path.getsize(dest / name)})
    (dest / MANIFEST).write_text(json.dumps(entries, ensure_ascii=False, indent=1), encoding="utf-8")
    return entries


def restore_files(dest: Path, entries: list[dict] | None = None) -> tuple[list[str], list[dict]]:
    """Put files back from their clones in dest: every file of its manifest, or these entries.
    Returns (restored paths, [{path, error}])."""
    if entries is None:
        manifest = dest / MANIFEST
        if not manifest.exists():
            return [], []
        entries = json.loads(manifest.read_text(encoding="utf-8"))
    restored, failed = [], []
    for e in entries:
        target = Path(e["path"])
        tmp = target.with_name(f".cratify-restore-{target.name}")
        try:
            _clone(dest / e["backup"], tmp)
            os.replace(tmp, target)
            restored.append(e["path"])
        except OSError as err:
            tmp.unlink(missing_ok=True)
            failed.append({"path": e["path"], "error": str(err)})
    return restored, failed


def write_files(plans: list[tuple[dict, Plan]], dest: Path) -> tuple[list[tuple[dict, Plan]], list[dict]]:
    """Write each planned file (already cloned into dest by backup_files) and read it back. A file that fails
    is put back from its clone. Returns (written, failed: {asset, path, song, reason})."""
    entries = {e["path"]: e for e in json.loads((dest / MANIFEST).read_text(encoding="utf-8"))}
    written, failed = [], []
    for item, plan in plans:
        try:
            write(plan)
            got = read_tags(plan.path)
            want = _expected(item)
            if "cues" in want or "grid" in want:
                tag = _read_tag(plan.path)
                got["cues"] = tag.cues() or {}
                got["grid"] = tag.beatgrid()
            wrong = (
                os.path.getsize(plan.path) != plan.size
                or ("genre" in want and got["genre"] != want["genre"].strip())
                or ("comment" in want and got["comment"] != want["comment"])
                or ("color" in want and "noSeratoData" not in plan.warnings and got["color"] != want["color"])
                or ("cues" in want and any(not _same_cue(got["cues"].get(s), c) for s, c in want["cues"]["edits"].items()))
                or ("grid" in want and not _same_grid(got["grid"], want["grid"]["value"]))
            )
            if wrong:
                raise TagError("the file does not read back as written")
            written.append((item, plan))
        except (TagError, OSError) as e:
            restore_files(dest, [entries[plan.path]])
            failed.append({**_who(item), "reason": reason(e) if isinstance(e, TagError) else tr("fileTags.cannotRead", error=str(e))})
    return written, failed
