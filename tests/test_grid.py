"""Beatgrids: moved, or with bar markers added, moved and removed, in music files (serato_crates/filetags.py),
staged as setGrid ops (apply.py), and written by Apply to Serato with a backup (server.py)."""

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
from tests.test_cues import RED, blob, cue, entry, grid_data, m4a, mp3, payload, serato_b64
from tests.test_filetags import AUDIO, freeform


def two_markers(pos1: float, beats: int, pos2: float, bpm: float, tail: bytes = b"7") -> bytes:
    """A grid with a tempo change: marker 1 with the beats to marker 2, marker 2 with the tempo (and a tail byte)."""
    return b"\x01\x00" + (2).to_bytes(4, "big") + struct.pack(">fI", pos1, beats) + struct.pack(">ff", pos2, bpm) + tail


def locked_payload() -> bytes:
    return b"\x01\x01" + entry(b"COLOR", b"\x00\xff\xff\xff") + entry(b"BPMLOCK", b"\x01") + b"\x00"


def f32(v: float) -> float:
    return struct.unpack(">f", struct.pack(">f", v))[0]


class Grid(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.dir, True)

    def file(self, name: str, data: bytes) -> str:
        path = self.dir / name
        path.write_bytes(data)
        return str(path)

    def move(self, path: str, value: list[dict], was: list[dict] | None = None) -> ft.Plan:
        plan = ft.plan_edit(path, grid={"value": value, "was": was if was is not None else ft.read_cues(path)["grid"]})
        ft.write(plan)
        return plan

    def test_moving_a_grid_changes_only_its_position_in_place(self):
        before = mp3(blob(payload(cue(0, 1000, RED))), grid=grid_data(0.029, 126.0))
        path = self.file("a.mp3", before)
        plan = self.move(path, [{"pos": 0.041, "bpm": 126.0}])
        self.assertIsNone(plan.pieces)  # same length: patched in place
        after = Path(path).read_bytes()
        self.assertEqual(len(after), len(before))
        self.assertTrue(after.endswith(AUDIO))
        got = ft.read_cues(path)
        self.assertEqual(got["grid"], [{"pos": f32(0.041), "bpm": 126.0}])
        self.assertEqual(got["cues"], [{"slot": 0, "ms": 1000, "color": RED, "name": ""}])  # cues do not move with it
        # Only the four bytes of the position differ.
        diff = [i for i, (x, y) in enumerate(zip(before, after)) if x != y]
        self.assertTrue(diff)
        self.assertLessEqual(max(diff) - min(diff), 3)

    def test_the_bytes_after_the_markers_and_the_beats_between_them_are_kept(self):
        path = self.file("a.mp3", mp3(blob(payload()), grid=two_markers(0.5, 64, 30.6, 127.5, tail=b"9")))
        self.move(path, [{"pos": 0.52, "beats": 64}, {"pos": 30.62, "bpm": 127.5}])
        tag = ft._read_tag(path)
        raw = next(f.data[at:] for f, at in tag._geobs(b"Serato BeatGrid"))
        self.assertEqual(raw, two_markers(0.52, 64, 30.62, 127.5, tail=b"9"))

    def test_moving_it_back_gives_back_the_same_bytes(self):
        before = mp3(blob(payload()), grid=grid_data(0.029, 126.0))
        path = self.file("a.mp3", before)
        was = ft.read_cues(path)["grid"]
        self.move(path, [{"pos": 1.934, "bpm": 126.0}])
        self.move(path, was)
        self.assertEqual(Path(path).read_bytes(), before)

    def raw_grid(self, path: str) -> bytes:
        tag = ft._read_tag(path)
        return next(f.data[at:] for f, at in tag._geobs(b"Serato BeatGrid"))

    def test_a_marker_added_grows_the_grid_and_keeps_the_tail_byte(self):
        before = mp3(blob(payload(cue(0, 1000, RED))), grid=grid_data(0.5, 120.0))
        path = self.file("a.mp3", before)
        value = [{"pos": 0.5, "beats": 64}, {"pos": 32.5, "bpm": 120.0}]  # a bar marker 16 bars in
        self.move(path, value)
        after = Path(path).read_bytes()
        self.assertTrue(after.endswith(AUDIO))
        self.assertEqual(ft.read_cues(path)["grid"], value)
        self.assertEqual(self.raw_grid(path), two_markers(0.5, 64, 32.5, 120.0, tail=grid_data(0.5, 120.0)[-1:]))
        self.assertEqual(ft.read_cues(path)["cues"], [{"slot": 0, "ms": 1000, "color": RED, "name": ""}])

    def test_markers_moved_and_removed(self):
        path = self.file("a.mp3", mp3(blob(payload()), grid=two_markers(0.5, 64, 30.6, 127.5, tail=b"9")))
        moved = [{"pos": 0.5, "beats": 64}, {"pos": 30.7, "bpm": 127.5}]  # the earlier stretch gets slower
        self.move(path, moved)
        self.assertEqual(self.raw_grid(path), two_markers(0.5, 64, 30.7, 127.5, tail=b"9"))
        one = [{"pos": 0.5, "bpm": f32(60 * 64 / (f32(30.7) - 0.5))}]  # the earlier stretch goes on to the end
        self.move(path, one)
        self.assertEqual(ft.read_cues(path)["grid"], one)
        self.assertEqual(self.raw_grid(path), b"\x01\x00" + (1).to_bytes(4, "big") + struct.pack(">ff", 0.5, one[0]["bpm"]) + b"9")

    def test_a_typed_tempo_changes_only_the_tempo_in_place(self):
        before = mp3(blob(payload()), grid=grid_data(0.046, 125.92))
        path = self.file("a.mp3", before)
        plan = self.move(path, [{"pos": 0.046, "bpm": 126.0}])
        self.assertIsNone(plan.pieces)
        self.assertEqual(ft.read_cues(path)["grid"], [{"pos": f32(0.046), "bpm": 126.0}])
        after = Path(path).read_bytes()
        diff = [i for i, (x, y) in enumerate(zip(before, after)) if x != y]
        self.assertEqual(len(after), len(before))
        self.assertLessEqual(max(diff) - min(diff), 3)  # only the four bytes of the tempo

    def test_unusable_grids_are_refused(self):
        path = self.file("a.mp3", mp3(blob(payload()), grid=two_markers(0.5, 64, 30.6, 127.5)))
        was = ft.read_cues(path)["grid"]
        for value in (
            [],
            [{"pos": 30.6, "beats": 64}, {"pos": 0.5, "bpm": 127.5}],  # not rising
            [{"pos": 0.5, "beats": 0}, {"pos": 30.6, "bpm": 127.5}],  # no beats between the markers
            [{"pos": 0.5, "beats": 64}, {"pos": 30.6, "bpm": 500.0}],  # no such tempo
            [{"pos": -61.0, "bpm": 127.5}],
            [{"pos": 0.5 + i, "beats": 2} for i in range(64)] + [{"pos": 70.0, "bpm": 120.0}],  # 65 markers
        ):
            with self.subTest(value=value), self.assertRaises(ft.TagError):
                ft.plan_edit(path, grid={"value": value, "was": was})

    def test_a_grid_changed_in_serato_meanwhile_is_not_overwritten(self):
        path = self.file("a.mp3", mp3(blob(payload()), grid=grid_data(0.029, 126.0)))
        with self.assertRaises(ft.TagError) as e:
            ft.plan_edit(path, grid={"value": [{"pos": 0.04, "bpm": 126.0}], "was": [{"pos": 0.5, "bpm": 126.0}]})
        self.assertEqual(e.exception.kind, "gridChanged")

    def test_a_grid_locked_in_serato_is_not_touched(self):
        path = self.file("a.mp3", mp3(blob(locked_payload()), grid=grid_data(0.029, 126.0)))
        self.assertTrue(ft.read_cues(path)["gridLocked"])
        with self.assertRaises(ft.TagError) as e:
            self.move(path, [{"pos": 0.04, "bpm": 126.0}])
        self.assertEqual(e.exception.kind, "gridLocked")
        self.assertFalse(ft.read_cues(self.file("b.mp3", mp3(blob(payload()), grid=grid_data(0.029, 126.0))))["gridLocked"])

    def test_a_file_without_a_grid_is_refused(self):
        path = self.file("a.mp3", mp3(blob(payload())))
        with self.assertRaises(ft.TagError) as e:
            ft.plan_edit(path, grid={"value": [{"pos": 0.04, "bpm": 126.0}], "was": None})
        self.assertIn(e.exception.kind, ("gridChanged", "noGrid"))

    def test_m4a_grid_is_moved_in_seratos_layout(self):
        item = freeform(b"beatgrid", serato_b64(ft._M4A_GRID_HEAD + grid_data(0.25, 128.0)[:-1]))  # M4A grids have no tail byte
        before = m4a(item)
        path = self.file("a.m4a", before)
        plan = self.move(path, [{"pos": 0.2635, "bpm": 128.0}])
        self.assertIsNone(plan.pieces)
        after = Path(path).read_bytes()
        self.assertEqual(len(after), len(before))
        self.assertTrue(after.endswith(AUDIO))
        self.assertEqual(ft.read_cues(path)["grid"], [{"pos": f32(0.2635), "bpm": 128.0}])
        new_item = freeform(b"beatgrid", serato_b64(ft._M4A_GRID_HEAD + grid_data(0.2635, 128.0)[:-1]))
        self.assertIn(new_item, after)

    def test_m4a_marker_added_in_seratos_layout(self):
        item = freeform(b"beatgrid", serato_b64(ft._M4A_GRID_HEAD + grid_data(0.25, 128.0)[:-1]))
        path = self.file("a.m4a", m4a(item))
        value = [{"pos": 0.25, "beats": 32}, {"pos": 15.25, "bpm": 128.0}]
        self.move(path, value)
        after = Path(path).read_bytes()
        self.assertTrue(after.endswith(AUDIO))
        self.assertEqual(ft.read_cues(path)["grid"], value)
        self.assertIn(freeform(b"beatgrid", serato_b64(ft._M4A_GRID_HEAD + two_markers(0.25, 32, 15.25, 128.0, tail=b""))), after)

    def test_m4a_grid_with_one_character_too_many_is_not_touched(self):
        text = base64.b64encode(ft._M4A_GRID_HEAD + grid_data(0.5, 128.0)).rstrip(b"=") + b"A"
        path = self.file("a.m4a", m4a(freeform(b"beatgrid", text)))
        with self.assertRaises(ft.TagError):
            self.move(path, [{"pos": 0.6, "bpm": 128.0}])

    def test_cues_and_grid_in_one_edit(self):
        path = self.file("a.mp3", mp3(blob(payload()), grid=grid_data(0.029, 126.0)))
        ft.write(ft.plan_edit(path, cues={"edits": {1: {"ms": 2000, "color": RED, "name": ""}}, "was": {1: None}}, grid={"value": [{"pos": 0.05, "bpm": 126.0}], "was": ft.read_cues(path)["grid"]}))
        got = ft.read_cues(path)
        self.assertEqual(got["grid"][0]["pos"], f32(0.05))
        self.assertEqual([c["ms"] for c in got["cues"]], [2000])


class ApplyMovesGrids(unittest.TestCase):
    """setGrid through Apply to Serato: checked by apply.py, written into the file by the server with a backup."""

    def setUp(self):
        if serato_running():
            self.skipTest("Serato DJ is running")
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.lib = self.tmp / "lib"
        make_library(self.lib)
        self.song = write_wav(self.tmp / "music" / "song.wav", seconds=0.5)
        data = bytearray(self.song.read_bytes())
        tag = mp3(blob(payload()), grid=grid_data(0.029, 126.0))[: -len(AUDIO)]
        data += b"id3 " + struct.pack("<I", len(tag)) + tag + (b"\x00" if len(tag) & 1 else b"")
        data[4:8] = struct.pack("<I", len(data) - 8)
        self.song.write_bytes(bytes(data))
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
        self.was = self.state.cues(self.a)["grid"]

    def op(self, pos: float, was=None, **kw):
        return {"type": "setGrid", "asset": self.a, "value": [{"pos": pos, "bpm": 126.0}], "was": self.was if was is None else was, **kw}

    def test_the_grid_goes_into_the_file_and_the_backup_restores_it(self):
        result = self.state.apply([{"id": "g", "ops": [self.op(0.035), self.op(0.041)]}], None)
        self.assertEqual(result["files"]["written"], 1)
        self.assertEqual(self.state.cues(self.a)["grid"], [{"pos": f32(0.041), "bpm": 126.0}])
        self.assertTrue(any("beatgrid" in c for c in result["checks"]))
        self.state.restore_serato(result["backup"])
        self.assertEqual(self.song.read_bytes(), self.original)

    def test_a_grid_serato_changed_meanwhile_leaves_the_file_alone(self):
        result = self.state.apply([{"id": "g", "ops": [self.op(0.041, was=[{"pos": 0.5, "bpm": 126.0}])]}], None)
        self.assertEqual(result["files"]["written"], 0)
        self.assertEqual(len(result["files"]["notWritten"]), 1)
        self.assertEqual(self.song.read_bytes(), self.original)

    def test_back_to_what_the_file_has_writes_nothing(self):
        result = apply_changes(self.lib, [{"id": "g", "ops": [self.op(0.041), self.op(self.was[0]["pos"])]}], None)
        self.assertEqual(result["fileTags"], [])

    def test_a_grid_locked_in_serato_is_refused(self):
        import sqlite3

        for name in ("master.sqlite",):
            con = sqlite3.connect(self.lib / name)
            con.execute("UPDATE asset SET is_beatgrid_locked = 1 WHERE id = ?", (self.a,))
            con.commit()
            con.close()
        with self.assertRaises(ApplyError):
            apply_changes(self.lib, [{"id": "g", "ops": [self.op(0.041)]}], None)

    def test_a_grid_with_a_tempo_change_goes_into_the_file(self):
        value = [{"pos": 0.029, "beats": 32}, {"pos": 15.3, "bpm": 126.0}]
        result = self.state.apply([{"id": "g", "ops": [{**self.op(0.029), "value": value}]}], None)
        self.assertEqual(result["files"]["written"], 1)
        self.assertEqual(self.state.cues(self.a)["grid"], [{"pos": f32(0.029), "beats": 32}, {"pos": f32(15.3), "bpm": 126.0}])
        self.state.restore_serato(result["backup"])
        self.assertEqual(self.song.read_bytes(), self.original)

    def test_unusable_ops_are_refused(self):
        bad = [
            {**self.op(0.041), "value": [{"pos": 2.0, "beats": 4}, {"pos": 1.0, "bpm": 126.0}]},  # not rising
            {**self.op(0.041), "value": [{"pos": 0.041, "beats": 0}, {"pos": 1.0, "bpm": 126.0}]},
            {**self.op(0.041), "value": [{"pos": "0.041", "bpm": 126.0}]},
            {**self.op(0.041), "value": [{"pos": 0.041, "bpm": 500.0}]},
            {**self.op(0.041), "value": []},
            {**self.op(0.041), "was": None},
            {**self.op(0.041), "asset": 999999},
        ]
        for op in bad:
            with self.subTest(op=op), self.assertRaises(ApplyError):
                apply_changes(self.lib, [{"id": "g", "ops": [op]}], None)


if __name__ == "__main__":
    unittest.main()
