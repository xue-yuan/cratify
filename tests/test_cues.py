"""Hot cues: read from and written into music files (serato_crates/filetags.py) in the layouts found in a real
library, staged as setCue ops (apply.py), and written by Apply to Serato with a backup (server.py)."""

from __future__ import annotations

import base64
import shutil
import struct
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from serato_crates import filetags as ft
from serato_crates import server
from serato_crates.apply import ApplyError, apply_changes, serato_running
from tests.serato_fixture import make_library, write_wav
from tests.test_filetags import AUDIO, atom, frame, freeform, geob, text_item
from tests.test_apply_files import add_id3_chunk

RED, ORANGE, BLUE, PURPLE = 0xCC0000, 0xCC8800, 0x0000CC, 0x8800CC


def entry(name: bytes, data: bytes) -> bytes:
    return name + b"\x00" + len(data).to_bytes(4, "big") + data


def cue(slot: int, ms: int, color: int, name: str = "") -> bytes:
    return entry(b"CUE", b"\x00" + bytes([slot]) + ms.to_bytes(4, "big") + b"\x00" + color.to_bytes(3, "big") + b"\x00\x00" + name.encode() + b"\x00")


LOOP = entry(b"LOOP", bytes.fromhex("0000000200c8000232c8ffffffff0027aae1000000"))


def payload(*entries: bytes, color: int = 0xFFFFFF, newer: bool = True) -> bytes:
    """A Markers2 payload: COLOR, BPMLOCK, then the entries (older Serato: COLOR, entries, BPMLOCK)."""
    head = entry(b"COLOR", b"\x00" + color.to_bytes(3, "big"))
    lock = entry(b"BPMLOCK", b"\x00")
    return b"\x01\x01" + head + (lock + b"".join(entries) if newer else b"".join(entries) + lock) + b"\x00"


def blob(data: bytes, *, eq: bool = False) -> bytes:
    """GEOB data of Markers2: 01 01 + base64 in lines of 72 ('=' kept if eq), NUL-padded to 470 bytes."""
    text = base64.b64encode(data)
    if not eq:
        text = text.rstrip(b"=")
    text = b"\n".join(text[i : i + 72] for i in range(0, len(text), 72))
    return (b"\x01\x01" + text).ljust(470, b"\x00")


def s32(v: int) -> bytes:
    return ft._s32_encode(v)


def v1_id3(cues: dict[int, tuple[int, int]], color: int = 0xFFFFFF) -> bytes:
    """The older "Serato Markers_" GEOB data with these cue slots (0–4) set, as Serato writes it."""
    out = b"\x02\x05" + (14).to_bytes(4, "big")
    for slot in range(14):
        if slot in cues:
            ms, c = cues[slot]
            out += b"\x00" + s32(ms) + b"\x7f" * 5 + b"\x00" + b"\x7f" * 5 + s32(c) + b"\x01\x00"
        else:
            out += b"\x7f" * 10 + b"\x00" + b"\x7f" * 5 + bytes(4) + (b"\x00" if slot < 5 else b"\x03") + b"\x00"
    return out + s32(color) + b"\x00"


def grid_data(pos: float, bpm: float) -> bytes:
    return b"\x01\x00" + (1).to_bytes(4, "big") + struct.pack(">ff", pos, bpm) + b"\x00"


def mp3(markers2: bytes | None, *, v1: bytes | None = None, grid: bytes | None = None, padding: int = 1500) -> bytes:
    frames = frame(4, b"TIT2", b"\x03A song")
    if markers2 is not None:
        frames += frame(4, b"GEOB", geob(b"Serato Markers2", markers2))
    if v1 is not None:
        frames += frame(4, b"GEOB", geob(b"Serato Markers_", v1))
    if grid is not None:
        frames += frame(4, b"GEOB", geob(b"Serato BeatGrid", grid))
    return b"ID3\x04\x00\x00" + ft._to_syncsafe(len(frames) + padding) + frames + bytes(padding) + AUDIO


def serato_b64(data: bytes) -> bytes:
    """Serato's layout for its M4A items: base64 with '=', lines of 72, each ending in a newline."""
    text = base64.b64encode(data)
    return b"".join(text[i : i + 72] + b"\n" for i in range(0, len(text), 72))


def v1_m4a(cues: dict[int, tuple[int, int]], color: int = 0xFFFFFF) -> bytes:
    out = b"\x02\x05" + (14).to_bytes(4, "big")
    for slot in range(14):
        if slot in cues:
            ms, c = cues[slot]
            out += ms.to_bytes(4, "big") + b"\xff" * 4 + b"\x00" + b"\xff" * 4 + b"\x00" + c.to_bytes(3, "big") + b"\x01\x00"
        else:
            out += b"\xff" * 8 + b"\x00" + b"\xff" * 4 + b"\x00" + bytes(3) + (b"\x00" if slot < 5 else b"\x03") + b"\x00"
    return out + b"\x00" + color.to_bytes(3, "big")


def m4a(items: bytes, free: int = 3000, *, track: bool = False) -> bytes:
    """An M4A file: moov (with one track whose chunk offsets point into mdat, if track) before mdat."""
    ilst = atom(b"ilst", text_item(b"\xa9nam", "A song") + items)
    meta = atom(b"meta", b"\x00\x00\x00\x00" + atom(b"hdlr", bytes(25)) + ilst + atom(b"free", bytes(free - 8)))
    ftyp = atom(b"ftyp", b"M4A \x00\x00\x00\x00")

    def build(offsets):
        trak = b""
        if track:
            stco = atom(b"stco", b"\x00\x00\x00\x00" + len(offsets).to_bytes(4, "big") + b"".join(o.to_bytes(4, "big") for o in offsets))
            trak = atom(b"trak", atom(b"mdia", atom(b"minf", atom(b"stbl", stco))))
        return atom(b"moov", atom(b"mvhd", bytes(100)) + trak + atom(b"udta", meta))

    moov = build([0, 0, 0])
    audio_at = len(ftyp) + len(moov) + 8  # where the audio starts inside mdat
    moov = build([audio_at, audio_at + 4096, audio_at + 8192])
    return ftyp + moov + atom(b"mdat", AUDIO)


def stco_offsets(data: bytes) -> list[int]:
    i = data.index(b"stco")
    n = int.from_bytes(data[i + 8 : i + 12], "big")
    return [int.from_bytes(data[i + 12 + 4 * k : i + 16 + 4 * k], "big") for k in range(n)]


class Cues(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.dir, True)

    def file(self, name: str, data: bytes) -> str:
        path = self.dir / name
        path.write_bytes(data)
        return str(path)

    def write(self, path: str, edits: dict, was: dict | None = None, color: int | None = None) -> ft.Plan:
        plan = ft.plan_edit(path, cues={"edits": edits, "was": was or {}, "color": color})
        ft.write(plan)
        return plan

    def cues(self, path: str) -> dict:
        return {c["slot"]: (c["ms"], c["color"], c["name"]) for c in ft.read_cues(path)["cues"]}

    def test_cues_are_read_with_the_beatgrid(self):
        path = self.file("a.mp3", mp3(blob(payload(cue(0, 1133, RED), cue(2, 52823, BLUE, "Drop"))), grid=grid_data(0.029, 126.0)))
        got = ft.read_cues(path)
        self.assertEqual(self.cues(path), {0: (1133, RED, ""), 2: (52823, BLUE, "Drop")})
        self.assertTrue(got["block"])
        self.assertAlmostEqual(got["grid"][0]["pos"], 0.029, places=5)
        self.assertEqual(got["grid"][0]["bpm"], 126.0)

    def test_serato_runs_behind_the_player_on_mp3s_with_a_gapless_info_frame(self):
        tag = mp3(None)[: -len(AUDIO)]

        def shift(first_frame: bytes, name="s.mp3", gap=b"") -> float:
            return ft.read_cues(self.file(name, tag + gap + first_frame + AUDIO))["shiftMs"]

        stereo_44k = b"\xff\xfb\x90\x00" + bytes(32)  # MPEG-1 layer III, 128 kb/s, 44.1 kHz, side info of 32 bytes
        self.assertAlmostEqual(shift(stereo_44k + b"Info"), 1681 / 44.1, places=2)  # 38.1 ms
        self.assertAlmostEqual(shift(stereo_44k + b"Xing", gap=bytes(7)), 1681 / 44.1, places=2)  # zeros before the frame
        self.assertAlmostEqual(shift(b"\xff\xfb\x94\xc0" + bytes(17) + b"Info"), 1681 / 48, places=2)  # mono, 48 kHz
        self.assertAlmostEqual(shift(b"\xff\xfa\x90\x00" + bytes(2 + 32) + b"Info"), 1681 / 44.1, places=2)  # with a CRC after the header
        self.assertEqual(shift(stereo_44k + b"\x00\x00\x00\x00"), 0)  # a plain audio frame first
        self.assertEqual(shift(b""), 0)  # no frame found
        m4a_path = self.file("s.m4a", m4a(b""))
        self.assertEqual(ft.read_cues(m4a_path)["shiftMs"], 0)

    def test_set_change_and_remove_in_place_keeping_everything_else(self):
        for newer in (True, False):
            with self.subTest(newer=newer):
                data = payload(cue(0, 1000, RED), cue(3, 9000, 0xCCCC00, "Out"), LOOP, color=0x99FFFF, newer=newer)
                path = self.file("a.mp3", mp3(blob(data)))
                before = Path(path).read_bytes()
                plan = self.write(path, {1: {"ms": 5000, "color": ORANGE, "name": "Build"}, 3: None, 0: {"ms": 1200, "color": RED, "name": ""}})
                self.assertIsNone(plan.pieces)  # fits: patched in place
                after = Path(path).read_bytes()
                self.assertEqual(len(after), len(before))
                self.assertTrue(after.endswith(AUDIO))
                self.assertEqual(self.cues(path), {0: (1200, RED, ""), 1: (5000, ORANGE, "Build")})
                tag = ft._read_tag(path)
                new = ft._decode_laid_out(next(f.data[at:] for f, at in tag._geobs(b"Serato Markers2"))[2:].split(b"\x00")[0])
                names = [n for n, _, _ in ft._markers2_entries(new)]
                # The cues stay where they were among the other entries; LOOP, COLOR and BPMLOCK are untouched.
                expected = [b"COLOR", b"BPMLOCK", b"CUE", b"CUE", b"LOOP"] if newer else [b"COLOR", b"CUE", b"CUE", b"LOOP", b"BPMLOCK"]
                self.assertEqual(names, expected)
                self.assertIn(LOOP, new)
                self.assertEqual(ft.read_tags(path)["color"], 0x99FFFF)
                self.assertTrue(new.endswith(b"\x00"))  # the byte after the last entry is kept

    def test_undoing_an_edit_gives_back_the_same_bytes(self):
        for eq in (False, True):
            with self.subTest(eq=eq):
                path = self.file("a.mp3", mp3(blob(payload(cue(0, 1000, RED, "Intro")), eq=eq)))
                original = Path(path).read_bytes()
                self.write(path, {5: {"ms": 3000, "color": 0xCC00CC, "name": ""}})
                self.assertNotEqual(Path(path).read_bytes(), original)
                self.write(path, {5: None})
                self.assertEqual(Path(path).read_bytes(), original)  # layout ('=' or not, lines of 72) as Serato's

    def test_a_block_that_outgrows_its_padding_grows(self):
        path = self.file("a.mp3", mp3(blob(payload())))
        edits = {s: {"ms": 1000 * s, "color": RED, "name": "x" * ft.CUE_NAME_MAX} for s in range(ft.CUE_SLOTS)}
        self.write(path, edits)
        self.assertEqual(self.cues(path), {s: (1000 * s, RED, "x" * ft.CUE_NAME_MAX) for s in range(ft.CUE_SLOTS)})
        self.assertTrue(Path(path).read_bytes().endswith(AUDIO))

    def test_the_older_block_keeps_the_first_five_slots_in_step(self):
        path = self.file("a.mp3", mp3(blob(payload(cue(0, 1133, RED), cue(1, 8515, ORANGE))), v1=v1_id3({0: (1133, RED), 1: (8515, ORANGE)})))
        self.write(path, {0: None, 2: {"ms": 52823, "color": BLUE, "name": "n"}, 6: {"ms": 99000, "color": PURPLE, "name": ""}})
        tag = ft._read_tag(path)
        v1 = next(f.data[at:] for f, at in tag._geobs(b"Serato Markers_"))
        self.assertEqual(v1, v1_id3({1: (8515, ORANGE), 2: (52823, BLUE)}))  # slot 6 is not in the older block
        self.assertEqual(self.cues(path), {1: (8515, ORANGE, ""), 2: (52823, BLUE, "n"), 6: (99000, PURPLE, "")})

    def test_an_older_block_in_an_unknown_layout_is_not_touched(self):
        odd = bytearray(v1_id3({}))
        odd[6:28] = b"\x01" * 22
        path = self.file("a.mp3", mp3(blob(payload()), v1=bytes(odd)))
        with self.assertRaises(ft.TagError):
            ft.plan_edit(path, cues={"edits": {0: {"ms": 1, "color": RED, "name": ""}}, "was": {}})

    def test_a_file_without_cue_data_gets_a_block_like_serato_starts_one(self):
        path = self.file("a.mp3", mp3(None))
        self.write(path, {0: {"ms": 2500, "color": RED, "name": ""}}, color=0xFF99FF)
        self.assertEqual(self.cues(path), {0: (2500, RED, "")})
        self.assertEqual(ft.read_tags(path)["color"], 0xFF99FF)  # the song's color starts the block
        tag = ft._read_tag(path)
        self.assertEqual(len(next(f.data[at:] for f, at in tag._geobs(b"Serato Markers2"))), 470)
        self.assertEqual(list(tag._geobs(b"Serato Markers_")), [])  # Serato 4 only starts the newer one
        path = self.file("b.mp3", mp3(None))
        self.write(path, {0: {"ms": 2500, "color": RED, "name": ""}})
        self.assertEqual(ft.read_tags(path)["color"], ft.NO_COLOR)

    def test_a_cue_changed_in_serato_meanwhile_is_not_overwritten(self):
        path = self.file("a.mp3", mp3(blob(payload(cue(0, 1000, RED)))))
        with self.assertRaises(ft.TagError) as ctx:
            ft.plan_edit(path, cues={"edits": {0: None}, "was": {0: {"ms": 900, "color": RED, "name": ""}}})
        self.assertEqual(ctx.exception.kind, "cueChanged")
        with self.assertRaises(ft.TagError):  # the page thought the slot was empty
            ft.plan_edit(path, cues={"edits": {0: {"ms": 5, "color": RED, "name": ""}}, "was": {0: None}})
        ft.plan_edit(path, cues={"edits": {0: None}, "was": {0: {"ms": 1000, "color": RED, "name": ""}}})

    def test_wav_with_an_id3_chunk(self):
        wav = write_wav(self.dir / "a.wav", seconds=0.2)
        add_id3_chunk(wav)
        audio = wav.read_bytes()[44:1000]
        self.write(str(wav), {3: {"ms": 100, "color": 0xCCCC00, "name": "Vox"}})
        self.assertEqual(self.cues(str(wav))[3], (100, 0xCCCC00, "Vox"))
        self.assertEqual(wav.read_bytes()[44:1000], audio)

    def test_m4a_both_blocks_are_edited_in_their_own_layout(self):
        v2 = freeform(b"markersv2", serato_b64(ft._M4A_V2_HEAD + blob(payload(cue(0, 0, RED), cue(1, 13336, ORANGE)))))
        v1 = freeform(b"markers", serato_b64(ft._M4A_V1_HEAD + v1_m4a({0: (0, RED), 1: (13336, ORANGE)}, 0x99FFFF)))
        path = self.file("a.m4a", m4a(v1 + v2))
        size = Path(path).stat().st_size
        plan = self.write(path, {1: None, 4: {"ms": 26672, "color": 0x00CC00, "name": "Break"}})
        self.assertIsNone(plan.pieces)
        self.assertEqual(Path(path).stat().st_size, size)
        self.assertEqual(self.cues(path), {0: (0, RED, ""), 4: (26672, 0x00CC00, "Break")})
        m = ft._read_tag(path)
        k, text, _, data = m._serato(b"markers", ft._M4A_V1_HEAD)
        self.assertEqual(data, v1_m4a({0: (0, RED), 4: (26672, 0x00CC00)}, 0x99FFFF))
        self.assertTrue(text.endswith(b"\n"))
        self.assertTrue(Path(path).read_bytes().endswith(AUDIO))

    def test_m4a_without_cue_data_gets_markersv2_among_seratos_items(self):
        items = freeform(b"autgain", b"AAAA\n") + freeform(b"overview", b"AAAA\n")
        path = self.file("a.m4a", m4a(items))
        self.write(path, {0: {"ms": 1500, "color": RED, "name": ""}}, color=0x99FFFF)
        self.assertEqual(self.cues(path), {0: (1500, RED, "")})
        m = ft._read_tag(path)
        names = [ft._mp4_freeform_name(it)[1] for it in m.items if it[4:8] == b"----"]
        self.assertEqual(names, [b"autgain", b"markersv2", b"overview"])
        self.assertEqual(m.color(), 0x99FFFF)
        k, text, _, data = m._serato(b"markersv2", ft._M4A_V2_HEAD)
        self.assertEqual(len(data), 470)
        self.assertEqual(text, serato_b64(ft._M4A_V2_HEAD + data))

    def test_m4a_without_room_is_written_again_and_the_chunk_offsets_follow_the_audio(self):
        path = self.file("a.m4a", m4a(b"", free=16, track=True))
        before = Path(path).read_bytes()
        offsets = stco_offsets(before)
        chunks = [before[o : o + 64] for o in offsets]
        plan = self.write(path, {0: {"ms": 1500, "color": RED, "name": ""}})
        self.assertIsNotNone(plan.pieces)
        after = Path(path).read_bytes()
        self.assertEqual(len(after), plan.size)
        moved = stco_offsets(after)
        self.assertEqual([after[o : o + 64] for o in moved], chunks)  # each offset still points at its audio
        self.assertEqual(len({b - a for a, b in zip(offsets, moved)}), 1)
        self.assertTrue(after.endswith(AUDIO))
        self.assertEqual(self.cues(path), {0: (1500, RED, "")})
        # Room was left for later edits: the next one is written in place.
        self.assertIsNone(self.write(path, {1: {"ms": 3000, "color": ORANGE, "name": "Next"}}).pieces)

    def test_m4a_beatgrid_with_one_character_too_many(self):
        grid = base64.b64encode(ft._M4A_GRID_HEAD + grid_data(0.5, 128.0)).rstrip(b"=") + b"A"
        path = self.file("a.m4a", m4a(freeform(b"beatgrid", grid)))
        self.assertEqual(ft.read_cues(path)["grid"][0]["bpm"], 128.0)

    def test_cue_data_cratify_cannot_read_still_gives_the_beatgrid(self):
        path = self.file("a.mp3", mp3(blob(payload(entry(b"CUE", b"\x00\x01"))), grid=grid_data(0.029, 126.0)))
        got = ft.read_cues(path)
        self.assertEqual(got["cues"], [])
        self.assertIn("error", got)  # no cue editing
        self.assertEqual(got["grid"][0]["bpm"], 126.0)

    def test_unusable_cues_are_refused(self):
        path = self.file("a.mp3", mp3(blob(payload())))
        for edits in ({8: {"ms": 1, "color": RED, "name": ""}}, {0: {"ms": -1, "color": RED, "name": ""}}, {0: {"ms": 1, "color": RED, "name": "x" * 65}}):
            with self.subTest(edits=edits), self.assertRaises(ft.TagError):
                ft.plan_edit(path, cues={"edits": edits, "was": {}})


class ApplyWritesCues(unittest.TestCase):
    """setCue through Apply to Serato: checked by apply.py, written into the file by the server with a backup."""

    def setUp(self):
        if serato_running():
            self.skipTest("Serato DJ is running")
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.lib = self.tmp / "lib"
        make_library(self.lib)
        self.song = write_wav(self.tmp / "music" / "song.wav", seconds=0.5)
        add_id3_chunk(self.song)
        result = apply_changes(self.lib, [{"id": "setup", "ops": [{"type": "importTrack", "id": "a", "path": str(self.song)}]}], None)
        self.a = result["imported"]["a"]
        self.original = self.song.read_bytes()
        for name, value in (("SERATO_LIBRARY", self.lib), ("SERATO_BACKUPS", self.tmp / "backups")):
            patcher = mock.patch.object(server, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)
        real = server.take_snapshot
        patcher = mock.patch.object(server, "take_snapshot", lambda data_dir, **kw: real(data_dir, source=self.lib / "master.sqlite"))
        patcher.start()
        self.addCleanup(patcher.stop)
        (self.tmp / "data").mkdir()
        self.state = server.AppState(self.tmp / "data")
        self.state.ensure_library()

    def op(self, slot, value, was=None, **kw):
        return {"type": "setCue", "asset": self.a, "slot": slot, "value": value, "was": was, **kw}

    def test_the_server_reads_a_songs_cues(self):
        got = self.state.cues(self.a)
        self.assertEqual(got["cues"], [{"slot": 0, "ms": 0, "color": 0, "name": ""}])  # the fixture's empty cue
        self.assertIn("error", self.state.cues(999999))

    def test_cues_go_into_the_file_and_the_backup_restores_it(self):
        fixture_cue = {"ms": 0, "color": 0, "name": ""}
        ops = [self.op(1, {"ms": 1234, "color": ORANGE, "name": "Drop"}), self.op(1, {"ms": 2345, "color": ORANGE, "name": "Drop"}), self.op(0, None, fixture_cue)]
        result = self.state.apply([{"id": "c", "ops": ops}], None)
        self.assertEqual(result["files"]["written"], 1)
        self.assertEqual(self.state.cues(self.a)["cues"], [{"slot": 1, "ms": 2345, "color": ORANGE, "name": "Drop"}])
        self.state.restore_serato(result["backup"])
        self.assertEqual(self.song.read_bytes(), self.original)

    def test_a_cue_serato_changed_meanwhile_leaves_the_file_alone(self):
        ops = [self.op(0, {"ms": 5000, "color": RED, "name": ""}, {"ms": 7, "color": RED, "name": ""})]
        result = self.state.apply([{"id": "c", "ops": ops}], None)
        self.assertEqual(result["files"]["written"], 0)
        self.assertEqual(len(result["files"]["notWritten"]), 1)
        self.assertEqual(self.song.read_bytes(), self.original)

    def test_a_cue_keeps_a_color_from_outside_serato_s_picker(self):
        fixture_cue = {"ms": 0, "color": 0, "name": ""}  # black, which Serato's picker does not have
        result = self.state.apply([{"id": "c", "ops": [self.op(0, {**fixture_cue, "ms": 500}, fixture_cue)]}], None)
        self.assertEqual(result["files"]["written"], 1)
        self.assertEqual(self.state.cues(self.a)["cues"], [{"slot": 0, "ms": 500, "color": 0, "name": ""}])

    def test_a_cue_named_with_spaces_around_it_can_be_edited(self):
        # "was" is compared with the file as it is, not trimmed like a new name
        ft.write(ft.plan_edit(str(self.song), cues={"edits": {0: {"ms": 0, "color": RED, "name": " Drop "}}, "was": {}}))
        was = {"ms": 0, "color": RED, "name": " Drop "}
        result = self.state.apply([{"id": "c", "ops": [self.op(0, {"ms": 900, "color": RED, "name": "Drop"}, was)]}], None)
        self.assertEqual(result["files"]["written"], 1)
        self.assertEqual(self.state.cues(self.a)["cues"], [{"slot": 0, "ms": 900, "color": RED, "name": "Drop"}])

    def test_a_cue_conflict_still_writes_the_files_genre(self):
        ops = [
            {"type": "setTag", "asset": self.a, "field": "genre", "value": "Tech House", "was": ""},
            self.op(0, {"ms": 5000, "color": RED, "name": ""}, {"ms": 7, "color": RED, "name": ""}),  # Serato changed it
        ]
        result = self.state.apply([{"id": "c", "ops": ops}], None)
        self.assertEqual(result["files"]["written"], 1)
        [skipped] = result["files"]["notWritten"]
        self.assertEqual(skipped["asset"], self.a)
        self.assertEqual(ft.read_tags(str(self.song))["genre"], "Tech House")
        self.assertEqual(self.state.cues(self.a)["cues"], [{"slot": 0, "ms": 0, "color": 0, "name": ""}])  # left alone

    def test_back_to_what_the_file_has_writes_nothing(self):
        result = apply_changes(self.lib, [{"id": "c", "ops": [self.op(2, {"ms": 1, "color": RED, "name": ""}), self.op(2, None)]}], None)
        self.assertEqual(result["fileTags"], [])

    def test_unusable_ops_are_refused(self):
        for op in (self.op(8, None), self.op(0, {"ms": 1, "color": 0x1000000, "name": ""}), self.op(0, {"ms": 1.5, "color": RED, "name": ""}), {**self.op(0, None), "asset": 999999}):
            with self.subTest(op=op), self.assertRaises(ApplyError):
                apply_changes(self.lib, [{"id": "c", "ops": [op]}], None)


if __name__ == "__main__":
    unittest.main()
