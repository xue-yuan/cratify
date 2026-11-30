"""Write a song's genre, comment and color into its music file, where Serato DJ keeps them too.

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
  chunk offsets pointing into it) does not move; without enough room there the file is not written.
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
            if n == 1:
                n = struct.unpack(">Q", head[8:16])[0]
            elif n == 0:
                n = size - offset
            if n < 8:
                raise TagError("unreadable MP4 file")
            if typ == b"moov":
                moov = (offset, n)
                break
            offset += n
        if moov is None:
            raise TagError("no moov atom")
        self.moov_at, moov_size = moov
        f.seek(self.moov_at)
        self.moov = f.read(moov_size)
        udta_s, udta_n, udta_h = _child(self.moov, 8, len(self.moov), b"udta")
        meta_s, meta_n, meta_h = _child(self.moov, udta_s + udta_h, udta_s + udta_n, b"meta")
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


def _edit_id3(tag_blob: bytes, genre, comment, color, plan: Plan) -> tuple[bytes, int]:
    """New bytes for an ID3 tag (same length if it fits its padding) and the old tag's total length."""
    tag = _Id3.parse(tag_blob)
    old_len = 10 + tag.size
    if genre is not KEEP:
        tag.set_genre(genre)
    if comment is not KEEP:
        tag.set_comment(comment)
    if color is not KEEP and not tag.set_color(color):
        plan.warnings.append("noSeratoData")
    body = len(tag.frames_bytes())
    size = tag.size if body <= tag.size else body + 2048  # rebuilt with room for later edits
    return tag.serialize(size), old_len


def plan_edit(path: str, *, genre=KEEP, comment=KEEP, color=KEEP) -> Plan:
    """Work out how to write these fields into the file, without writing anything. color: 0xRRGGBB, or
    NO_COLOR. Raises TagError when the file cannot be written safely."""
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
            new, old_len = _edit_id3(blob, genre, comment, color, plan)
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
            new, old_len = _edit_id3(data, genre, comment, color, plan)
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
            if genre is not KEEP:
                m4a.set_genre(genre)
            if comment is not KEEP:
                m4a.set_comment(comment)
            if color is not KEEP and not m4a.set_color(color):
                plan.warnings.append("noSeratoData")
            plan.patches.append(m4a.region())
        else:
            raise TagError(f"{ext or 'this'} files are not supported", "unsupported", ext=ext or "?")
    return plan


def read_tags(path: str) -> dict:
    """{'genre', 'comment', 'color'} as Serato reads them from the file (color None: no Serato data)."""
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
        return {"genre": tag.genre(), "comment": tag.comment(), "color": tag.color()}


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
    return kw


def plan_files(items: list[dict]) -> tuple[list[tuple[dict, Plan]], list[dict]]:
    """Plan writing each song's fields into its file. items: {asset, path, song, genre?, comments?, color?}.
    Returns the plans and the songs whose file cannot be written ({asset, path, song, reason})."""
    plans, skipped = [], []
    for item in items:
        try:
            plans.append((item, plan_edit(item["path"], **_expected(item))))
        except TagError as e:
            skipped.append({**_who(item), "reason": reason(e)})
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
            wrong = (
                os.path.getsize(plan.path) != plan.size
                or ("genre" in want and got["genre"] != want["genre"].strip())
                or ("comment" in want and got["comment"] != want["comment"])
                or ("color" in want and "noSeratoData" not in plan.warnings and got["color"] != want["color"])
            )
            if wrong:
                raise TagError("the file does not read back as written")
            written.append((item, plan))
        except (TagError, OSError) as e:
            restore_files(dest, [entries[plan.path]])
            failed.append({**_who(item), "reason": reason(e) if isinstance(e, TagError) else tr("fileTags.cannotRead", error=str(e))})
    return written, failed
