"""Putting trashed files back: from the home Trash, and from an external drive's own Trash (.Trashes/<uid>)."""

from __future__ import annotations

import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from serato_crates import trash


class Restore(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.root = Path(self._tmp.name)
        self.home_trash = self.root / "home-trash"
        self.home_trash.mkdir()
        self.log = self.root / "trash_log.jsonl"
        patcher = mock.patch.object(trash, "TRASH_DIR", self.home_trash)
        patcher.start()
        self.addCleanup(patcher.stop)

    def trashed(self, original: str, where: Path, name: str | None = None, data: bytes = b"audio") -> None:
        """Pretend macOS moved `original` to `where` (renamed to `name` if given), and log it as the app does."""
        where.mkdir(parents=True, exist_ok=True)
        (where / (name or os.path.basename(original))).write_bytes(data)
        with self.log.open("a") as log:
            log.write(json.dumps({"action": "trash", "path": original, "ok": True, "size": len(data)}) + "\n")

    def test_from_the_home_trash_also_when_macos_renamed_it(self):
        song = self.root / "music" / "a.mp3"
        self.trashed(str(song), self.home_trash, "a 2.mp3")
        self.assertEqual(trash.restore_from_trash([str(song)], self.log), [{"path": str(song), "ok": True}])
        self.assertEqual(song.read_bytes(), b"audio")

    def test_from_an_external_drives_own_trash(self):
        drive = self.root / "Volumes" / "DJ SSD"
        song = drive / "Music" / "b.mp3"
        drive_trash = drive / ".Trashes" / str(os.getuid())
        self.trashed(str(song), drive_trash)
        with mock.patch.object(trash, "trash_dirs", lambda p: [drive_trash, self.home_trash]):
            self.assertTrue(trash.restore_from_trash([str(song)], self.log)[0]["ok"])
        self.assertEqual(song.read_bytes(), b"audio")

    def test_the_drives_trash_comes_first_for_a_file_on_a_drive(self):
        self.assertEqual(trash.trash_dirs("/Users/x/Music/a.mp3"), [self.home_trash])
        with mock.patch.object(Path, "is_mount", lambda self: str(self) == "/Volumes/DJ SSD"):
            self.assertEqual(trash.trash_dirs("/Volumes/DJ SSD/Music/a.mp3"), [Path("/Volumes/DJ SSD/.Trashes") / str(os.getuid()), self.home_trash])
            self.assertEqual(trash.trash_dirs("/Volumes/Gone/a.mp3"), [self.home_trash])  # not a mounted drive

    def test_a_drive_that_never_trashed_anything_is_skipped(self):
        song = self.root / "music" / "c.mp3"
        self.trashed(str(song), self.home_trash)
        with mock.patch.object(trash, "trash_dirs", lambda p: [self.root / "nowhere" / ".Trashes" / "501", self.home_trash]):
            self.assertTrue(trash.restore_from_trash([str(song)], self.log)[0]["ok"])


if __name__ == "__main__":
    unittest.main()
