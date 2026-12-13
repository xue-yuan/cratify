"""Writing genre, comment and color into music files (serato_crates/filetags.py), on files built here byte by
byte in the layouts found in a real library: MP3 / WAV / AIFF with ID3 tags, and M4A."""

from __future__ import annotations

import base64
import json
import os
import shutil
import struct
import tempfile
import unittest
from pathlib import Path

from serato_crates import filetags as ft

AUDIO = bytes(range(256)) * 64  # stands in for the audio: it must come through unchanged


def markers2(color: int) -> bytes:
    """GEOB data of "Serato Markers2" as Serato writes it: 01 01 + base64 (lines of 72, no '='), NUL-padded."""
    payload = b"\x01\x01" + b"COLOR\x00" + (4).to_bytes(4, "big") + b"\x00" + color.to_bytes(3, "big")
    payload += b"BPMLOCK\x00" + (1).to_bytes(4, "big") + b"\x00"
    payload += b"CUE\x00" + (13).to_bytes(4, "big") + bytes(13)
    text = base64.b64encode(payload).rstrip(b"=")
    text = b"\n".join(text[i : i + 72] for i in range(0, len(text), 72))
    return (b"\x01\x01" + text).ljust(470, b"\x00")


def markers1(color: int) -> bytes:
    """GEOB data of the older "Serato Markers_": 02 05, 14 empty entries of 22 bytes (5 cues, then 9 loops) as
    Serato writes them, the color in serato32."""
    empty = lambda kind: b"\x7f" * 10 + b"\x00" + b"\x7f" * 5 + bytes(4) + kind + b"\x00"
    return b"\x02\x05" + (14).to_bytes(4, "big") + empty(b"\x00") * 5 + empty(b"\x03") * 9 + ft._s32_encode(color) + b"\x00"


def frame(version: int, fid: bytes, data: bytes) -> bytes:
    size = ft._to_syncsafe(len(data)) if version == 4 else len(data).to_bytes(4, "big")
    return fid + size + b"\x00\x00" + data


def geob(desc: bytes, data: bytes) -> bytes:
    return b"\x00application/octet-stream\x00\x00" + desc + b"\x00" + data


def id3(version: int = 4, padding: int = 600, *, genre="House", comments=(("XXX", "", "https://open.spotify.com/track/x"),), color=0x99FFFF, v1=True) -> bytes:
    enc = (lambda t: b"\x03" + t.encode()) if version == 4 else (lambda t: b"\x01" + t.encode("utf-16"))
    frames = frame(version, b"TIT2", enc("A song"))
    if genre is not None:
        frames += frame(version, b"TCON", enc(genre))
    for lang, desc, text in comments:
        d = desc.encode() + b"\x00" if version == 4 else desc.encode("utf-16") + b"\x00\x00"
        frames += frame(version, b"COMM", enc("")[:1] + lang.encode() + d + enc(text)[1:])
    if color is not None:
        frames += frame(version, b"GEOB", geob(b"Serato Markers2", markers2(color)))
        if v1:
            frames += frame(version, b"GEOB", geob(b"Serato Markers_", markers1(color)))
    return b"ID3" + bytes([version, 0, 0]) + ft._to_syncsafe(len(frames) + padding) + frames + bytes(padding)


def atom(typ: bytes, body: bytes) -> bytes:
    return struct.pack(">I4s", 8 + len(body), typ) + body


def text_item(typ: bytes, text: str) -> bytes:
    return atom(typ, atom(b"data", struct.pack(">II", 1, 0) + text.encode()))


def freeform(name: bytes, payload: bytes) -> bytes:
    return atom(b"----", atom(b"mean", b"\x00\x00\x00\x00com.serato.dj") + atom(b"name", b"\x00\x00\x00\x00" + name) + atom(b"data", struct.pack(">II", 1, 0) + payload))


def m4a(color: int = 0xBBFF99, free: int = 2000, genre: str = "Dance / Pop") -> bytes:
    v2 = base64.b64encode(ft._M4A_V2_HEAD + markers2(color).rstrip(b"\x00")).rstrip(b"=")
    v1 = base64.b64encode(ft._M4A_V1_HEAD + b"\x02\x05" + (14).to_bytes(4, "big") + bytes(14 * 19) + b"\x00" + color.to_bytes(3, "big")).rstrip(b"=")
    ilst = atom(b"ilst", text_item(b"\xa9nam", "A song") + text_item(b"\xa9gen", genre) + freeform(b"markers", v1) + freeform(b"markersv2", v2))
    meta = atom(b"meta", b"\x00\x00\x00\x00" + atom(b"hdlr", bytes(25)) + ilst + atom(b"free", bytes(free - 8)))
    moov = atom(b"moov", atom(b"mvhd", bytes(100)) + atom(b"udta", meta))
    return atom(b"ftyp", b"M4A \x00\x00\x00\x00") + moov + atom(b"mdat", AUDIO)


def riff(tag: bytes, big: bool = False) -> bytes:
    fmt = ">I" if big else "<I"
    chunks = (b"COMM" if big else b"fmt ") + struct.pack(fmt, 16) + bytes(16)
    chunks += (b"SSND" if big else b"data") + struct.pack(fmt, len(AUDIO)) + AUDIO
    chunks += (b"ID3 " if big else b"id3 ") + struct.pack(fmt, len(tag)) + tag + (b"\x00" if len(tag) & 1 else b"")
    return (b"FORM" if big else b"RIFF") + struct.pack(fmt, 4 + len(chunks)) + (b"AIFF" if big else b"WAVE") + chunks


class FileTags(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.dir, True)

    def file(self, name: str, data: bytes) -> str:
        path = self.dir / name
        path.write_bytes(data)
        return str(path)

    def edit(self, path: str, **kw) -> ft.Plan:
        plan = ft.plan_edit(path, **kw)
        ft.write(plan)
        return plan

    def test_serato32_round_trips(self):
        for c in (0xFF99FF, 0x99FFFF, 0xBBBBBB, 0xFFFFFF, 0x000000, 0x123456):
            self.assertEqual(ft._s32_decode(ft._s32_encode(c)), c)

    def test_mp3_tags_are_written_in_place_and_the_audio_is_untouched(self):
        for version in (3, 4):
            with self.subTest(version=version):
                tag = id3(version)
                path = self.file(f"v{version}.mp3", tag + AUDIO)
                self.assertEqual(ft.read_tags(path), {"genre": "House", "comment": "https://open.spotify.com/track/x", "color": 0x99FFFF})
                plan = self.edit(path, genre="Tech House", comment="開場用", color=0xFF9999)
                self.assertIsNone(plan.pieces)
                data = Path(path).read_bytes()
                self.assertEqual(len(data), len(tag) + len(AUDIO))
                self.assertEqual(data[len(tag) :], AUDIO)
                self.assertEqual(ft.read_tags(path), {"genre": "Tech House", "comment": "開場用", "color": 0xFF9999})
                # the older Serato block got the same color
                t = ft._Id3.parse(data[: len(tag)])
                (f, at), = list(t._geobs(b"Serato Markers_"))
                self.assertEqual(ft._s32_decode(f.data[at + 6 + 14 * 22 : at + 10 + 14 * 22]), 0xFF9999)

    def test_every_empty_description_comment_is_set_and_eng_is_added(self):
        path = self.file("c.mp3", id3(comments=(("XXX", "", "spotify"), ("eng", "iTunNORM", " 0000"), ("eng", "ID3v1 Comment", "spotify"))) + AUDIO)
        self.edit(path, comment="")
        tag = ft._Id3.parse(Path(path).read_bytes())
        comms = {(lang, desc): text for _, lang, desc, text in tag._comms()}
        self.assertEqual(comms[(b"XXX", "")], "")
        self.assertEqual(comms[(b"eng", "")], "")
        self.assertEqual(comms[(b"eng", "iTunNORM")], " 0000")  # other comments are left alone
        self.assertEqual(comms[(b"eng", "ID3v1 Comment")], "spotify")
        self.assertEqual(ft.read_tags(path)["comment"], "")

    def test_a_tag_without_room_is_rebuilt_and_the_audio_copied_after_it(self):
        tag = id3(padding=0)
        path = self.file("full.mp3", tag + AUDIO)
        plan = self.edit(path, comment="a much longer comment than the room the tag has left " * 3)
        self.assertIsNotNone(plan.pieces)
        data = Path(path).read_bytes()
        self.assertTrue(data.endswith(AUDIO))
        self.assertEqual(len(data), plan.size)
        self.assertTrue(ft.read_tags(path)["comment"].startswith("a much longer"))

    def test_unusual_tags_are_refused_and_left_alone(self):
        unsync = bytearray(id3())
        unsync[5] = 0x80
        short = bytearray(id3(padding=0))
        short[6:10] = ft._to_syncsafe(ft._syncsafe(bytes(short[6:10])) - 3)  # the last frame runs past the tag
        cases = {"unsync.mp3": bytes(unsync) + AUDIO, "none.mp3": AUDIO, "x.flac": b"fLaC" + AUDIO, "short.mp3": bytes(short) + AUDIO}
        for name, data in cases.items():
            with self.subTest(name), self.assertRaises(ft.TagError):
                ft.plan_edit(self.file(name, data), genre="x")
            self.assertEqual(Path(self.dir / name).read_bytes(), data)

    def test_a_file_changed_after_planning_is_not_written(self):
        path = self.file("late.mp3", id3() + AUDIO)
        plan = ft.plan_edit(path, genre="Techno")
        Path(path).write_bytes(id3(genre="Trance") + AUDIO)
        with self.assertRaises(ft.TagError):
            ft.write(plan)
        self.assertEqual(ft.read_tags(path)["genre"], "Trance")

    def test_no_serato_data_means_the_color_cannot_go_into_the_file(self):
        path = self.file("plain.mp3", id3(color=None) + AUDIO)
        plan = self.edit(path, genre="House", color=0xFF9999)
        self.assertIn("noSeratoData", plan.warnings)
        self.assertEqual(ft.read_tags(path), {"genre": "House", "comment": "https://open.spotify.com/track/x", "color": None})

    def test_wav_and_aiff(self):
        for name, big in (("a.wav", False), ("a.aif", True)):
            with self.subTest(name):
                path = self.file(name, riff(id3(), big))
                size = os.path.getsize(path)
                self.edit(path, genre="Bass House", comment="", color=0x9999FF)
                self.assertEqual(os.path.getsize(path), size)
                self.assertIn(AUDIO, Path(path).read_bytes())
                self.assertEqual(ft.read_tags(path), {"genre": "Bass House", "comment": "", "color": 0x9999FF})

    def test_wav_whose_id3_chunk_must_grow_at_the_end(self):
        path = self.file("grow.wav", riff(id3(padding=0)))
        plan = self.edit(path, comment="x" * 300)
        data = Path(path).read_bytes()
        self.assertEqual(struct.unpack("<I", data[4:8])[0], len(data) - 8)  # the RIFF size follows
        self.assertIn(AUDIO, data)
        self.assertEqual(ft.read_tags(path)["comment"], "x" * 300)
        self.assertEqual(len(data), plan.size)

    def test_m4a_uses_the_free_atom_and_the_audio_does_not_move(self):
        data = m4a()
        path = self.file("a.m4a", data)
        self.assertEqual(ft.read_tags(path), {"genre": "Dance / Pop", "comment": "", "color": 0xBBFF99})
        self.edit(path, genre="Afro House", comment="opener", color=0xFF99DD)
        new = Path(path).read_bytes()
        self.assertEqual(len(new), len(data))
        self.assertEqual(new.index(b"mdat"), data.index(b"mdat"))
        self.assertTrue(new.endswith(AUDIO))
        self.assertEqual(ft.read_tags(path), {"genre": "Afro House", "comment": "opener", "color": 0xFF99DD})
        self.edit(path, genre="", comment="")
        self.assertEqual(ft.read_tags(path), {"genre": "", "comment": "", "color": 0xFF99DD})

    def test_undoing_an_m4a_edit_gives_back_the_original_file(self):
        data = bytearray(m4a())
        k = data.index(b"free", data.index(b"ilst"))
        size = struct.unpack(">I", data[k - 4 : k])[0]
        data[k + 4 : k - 4 + size] = b"\x01" * (size - 8)  # padding filled with 0x01, as some taggers write it
        path = self.file("undo.m4a", bytes(data))
        self.edit(path, genre="Hip-Hop/Rap", comment="test", color=0x9999FF)
        self.edit(path, genre="Dance / Pop", comment="", color=0xBBFF99)
        self.assertEqual(Path(path).read_bytes(), bytes(data))

    def test_m4a_without_room_is_written_again_with_room(self):
        # (tests/test_cues.py checks that the chunk offsets of the audio move with it)
        path = self.file("tight.m4a", m4a(free=8))
        plan = self.edit(path, comment="a comment that does not fit in eight bytes")
        self.assertIsNotNone(plan.pieces)
        self.assertEqual(ft.read_tags(path)["comment"], "a comment that does not fit in eight bytes")
        self.assertTrue(Path(path).read_bytes().endswith(AUDIO))

    def test_batch_backs_up_writes_and_restores(self):
        a = self.file("a.mp3", id3() + AUDIO)
        b = self.file("b.m4a", m4a())
        c = self.file("c.flac", b"fLaC" + AUDIO)
        originals = {p: Path(p).read_bytes() for p in (a, b, c)}
        items = [{"asset": 1, "path": a, "song": "A", "genre": "Techno", "color": None}, {"asset": 2, "path": b, "song": "B", "comments": "x"}, {"asset": 3, "path": c, "song": "C", "genre": "x"}]
        plans, skipped = ft.plan_files(items)
        self.assertEqual([s["song"] for s in skipped], ["C"])
        backup = self.dir / "backup" / "files"
        ft.backup_files([p.path for _, p in plans], backup)
        written, failed = ft.write_files(plans, backup)
        self.assertEqual((len(written), failed), (2, []))
        self.assertEqual(ft.read_tags(a)["color"], ft.NO_COLOR)  # "no color" is white in the file, as Serato writes it
        self.assertEqual(ft.read_tags(b)["comment"], "x")
        self.assertEqual(len(json.loads((backup / ft.MANIFEST).read_text())), 2)
        restored, failed = ft.restore_files(backup)
        self.assertEqual((sorted(restored), failed), (sorted([a, b]), []))
        for p, data in originals.items():
            self.assertEqual(Path(p).read_bytes(), data)


if __name__ == "__main__":
    unittest.main()
