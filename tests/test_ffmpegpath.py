"""Which ffmpeg is used: chosen in Settings, else found on its own (with stand-in ffmpeg scripts)."""

from __future__ import annotations

import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from serato_crates import ffmpegpath


def fake_ffmpeg(path: Path, first_line: str = "ffmpeg version 9.9-test Copyright (c) 2000-2026 the FFmpeg developers") -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(f"#!/bin/sh\necho '{first_line}'\n")
    path.chmod(0o755)
    return path


class FfmpegPath(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)
        self.data = self.tmp / "data"
        self.data.mkdir()
        ffmpegpath.load(self.data)
        nothing_found = mock.patch.object(ffmpegpath, "found", return_value=None)  # whatever this Mac has installed
        nothing_found.start()
        self.addCleanup(nothing_found.stop)

    def tearDown(self):
        ffmpegpath.load(self.data / "none")  # nothing chosen, for the other tests
        self._tmp.cleanup()

    def saved(self):
        return json.loads((self.data / "settings.json").read_text()).get("ffmpegPath")

    def test_version(self):
        self.assertEqual(ffmpegpath.version(str(fake_ffmpeg(self.tmp / "a/ffmpeg"))), "9.9-test")
        self.assertIsNone(ffmpegpath.version(str(fake_ffmpeg(self.tmp / "b/ffmpeg", "ffprobe version 9.9"))))
        self.assertIsNone(ffmpegpath.version(str(self.tmp / "missing")))

    def test_choose_and_go_back(self):
        chosen = fake_ffmpeg(self.tmp / "tools/ffmpeg")
        ffmpegpath.choose(self.data, str(chosen))
        self.assertEqual(self.saved(), str(chosen))
        self.assertEqual(ffmpegpath.current(), str(chosen))
        status = ffmpegpath.status()
        self.assertEqual((status["path"], status["version"], status["source"], status["chosenMissing"]), (str(chosen), "9.9-test", "chosen", False))

        ffmpegpath.choose(self.data, None)
        self.assertIsNone(self.saved())
        self.assertEqual(ffmpegpath.status(), {"path": None, "version": None, "source": None, "chosen": None, "chosenMissing": False})

    def test_refuses_what_is_not_ffmpeg(self):
        for path in ("ffmpeg", str(self.tmp / "missing/ffmpeg"), str(fake_ffmpeg(self.tmp / "probe/ffprobe", "ffprobe version 9.9"))):
            with self.subTest(path=path), self.assertRaises(ValueError):
                ffmpegpath.choose(self.data, path)
        self.assertFalse((self.data / "settings.json").exists())

    def test_homebrew_cellar_path_is_saved_as_its_link(self):
        cellar = fake_ffmpeg(self.tmp / "brew/Cellar/ffmpeg/9.9/bin/ffmpeg")
        (self.tmp / "brew/bin").mkdir()
        os.symlink("../Cellar/ffmpeg/9.9/bin/ffmpeg", self.tmp / "brew/bin/ffmpeg")
        ffmpegpath.choose(self.data, str(cellar))
        self.assertEqual(self.saved(), str(self.tmp / "brew/bin/ffmpeg"))
        # A Cellar path whose bin link points elsewhere (another version) is kept as it is.
        other = fake_ffmpeg(self.tmp / "brew/Cellar/ffmpeg/9.8/bin/ffmpeg")
        self.assertEqual(ffmpegpath.stable(str(other)), str(other))

    def test_chosen_file_gone_falls_back_to_found(self):
        chosen = fake_ffmpeg(self.tmp / "tools/ffmpeg")
        ffmpegpath.choose(self.data, str(chosen))
        chosen.unlink()
        found = fake_ffmpeg(self.tmp / "found/ffmpeg")
        with mock.patch.object(ffmpegpath, "found", return_value=str(found)):
            status = ffmpegpath.status()
        self.assertEqual((status["path"], status["source"], status["chosen"], status["chosenMissing"]), (str(found), "found", str(chosen), True))

    def test_chosen_path_is_read_back_on_start(self):
        chosen = fake_ffmpeg(self.tmp / "tools/ffmpeg")
        ffmpegpath.choose(self.data, str(chosen))
        ffmpegpath.load(self.data / "none")
        self.assertIsNone(ffmpegpath.current())
        ffmpegpath.load(self.data)
        self.assertEqual(ffmpegpath.current(), str(chosen))


if __name__ == "__main__":
    unittest.main()
