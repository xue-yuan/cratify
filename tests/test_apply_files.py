"""Apply to Serato writes genre, comment and color into the music files too, backs them up, and puts them
back when the database write fails or the backup is restored (serato_crates/server.py AppState.apply)."""

from __future__ import annotations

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
from tests.test_filetags import id3


def add_id3_chunk(path: Path) -> None:
    """Append an ID3 chunk (genre House, a Spotify comment, Serato's cyan) to a WAV file, as Serato does."""
    data = bytearray(path.read_bytes())
    tag = id3()
    data += b"id3 " + struct.pack("<I", len(tag)) + tag + (b"\x00" if len(tag) & 1 else b"")
    data[4:8] = struct.pack("<I", len(data) - 8)
    path.write_bytes(bytes(data))


class ApplyWritesFiles(unittest.TestCase):
    def setUp(self):
        if serato_running():
            self.skipTest("Serato DJ is running")
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.lib = self.tmp / "lib"
        make_library(self.lib)
        self.song = write_wav(self.tmp / "music" / "song.wav", seconds=0.5)
        add_id3_chunk(self.song)
        self.plain = write_wav(self.tmp / "music" / "plain.wav", seconds=0.5)  # no tag to write into
        result = apply_changes(self.lib, [{"id": "setup", "ops": [{"type": "importTrack", "id": "a", "path": str(self.song)}, {"type": "importTrack", "id": "b", "path": str(self.plain)}]}], None)
        self.a, self.b = result["imported"]["a"], result["imported"]["b"]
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

    def ops(self):
        return [
            {"type": "setTag", "asset": self.a, "field": "genre", "value": "Tech House", "was": ""},
            {"type": "setTag", "asset": self.a, "field": "comments", "value": "", "was": ""},
            {"type": "setColor", "asset": self.a, "value": 0xFF9999, "was": None},
            {"type": "setTag", "asset": self.b, "field": "genre", "value": "Techno", "was": ""},
        ]

    def test_tags_go_into_the_file_and_the_backup_restores_them(self):
        result = self.state.apply([{"id": "c", "ops": self.ops()}], None)
        self.assertEqual(ft.read_tags(str(self.song)), {"genre": "Tech House", "comment": "", "color": 0xFF9999})
        files = result["files"]
        self.assertEqual(files["written"], 1)
        self.assertEqual([r["path"] for r in files["notWritten"]], [str(self.plain)])  # reported, not fatal
        backup = Path(result["backup"])
        self.assertEqual((backup / "files" / "00001.wav").read_bytes(), self.original)
        restored = self.state.restore_serato(str(backup))
        self.assertEqual(restored["filesRestored"], 1)
        self.assertEqual(self.song.read_bytes(), self.original)

    def test_files_go_back_when_the_database_write_fails(self):
        calls = []

        def failing(lib_dir, *args, **kw):
            calls.append(lib_dir)
            if Path(lib_dir) == self.lib:
                raise ApplyError("database write failed")
            return apply_changes(lib_dir, *args, **kw)

        with mock.patch.object(server, "apply_changes", failing), self.assertRaises(ApplyError):
            self.state.apply([{"id": "c", "ops": self.ops()}], None)
        self.assertEqual(len(calls), 2)  # rehearsal, then the real write
        self.assertEqual(self.song.read_bytes(), self.original)


if __name__ == "__main__":
    unittest.main()
