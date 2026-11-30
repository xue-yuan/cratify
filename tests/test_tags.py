"""Apply to Serato writes a song's genre and comment (setTag) and changes nothing else about the song."""

from __future__ import annotations

import shutil
import sqlite3
import tempfile
import unittest
from pathlib import Path

from serato_crates.apply import ApplyError, apply_changes, serato_key_type, serato_str_norm
from tests.serato_fixture import make_library, write_wav

# Columns master's after_asset_update trigger recomputes with our stand-ins for Serato's functions.
DERIVED = "name_norm, artist_norm, key_norm, key_value, file_name_norm"


def connect(lib: Path) -> sqlite3.Connection:
    con = sqlite3.connect(lib / "master.sqlite", isolation_level=None)
    con.create_function("serato_str_norm", 1, serato_str_norm, deterministic=True)
    con.create_function("serato_raw_key_string_to_key_type", 1, serato_key_type, deterministic=True)
    con.execute("ATTACH DATABASE ? AS db1", (str(lib / "root.sqlite"),))
    return con


class SetTag(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.lib = self.tmp / "lib"
        make_library(self.lib)
        song = write_wav(self.tmp / "music" / "song.wav")
        result = apply_changes(self.lib, [{"id": "setup", "ops": [{"type": "importTrack", "id": "imp", "path": str(song)}]}], None)
        self.aid = result["imported"]["imp"]
        # As Serato leaves an analysed song: its own search text and key number, which our stand-ins
        # would compute differently ("々" and an odd key number make that visible).
        con = connect(self.lib)
        try:
            con.execute("UPDATE main.asset SET name = '東京々', artist = 'DJ', key = 'Fm', genre = 'house', comments = 'www.example.com' WHERE id = ?", (self.aid,))
            con.execute("UPDATE main.asset SET name_norm = 'serato-own', key_value = 42 WHERE id = ?", (self.aid,))
            self.rasset = con.execute("SELECT external_id FROM main.asset WHERE id = ?", (self.aid,)).fetchone()[0]
            con.execute("UPDATE db1.asset SET name = '東京々', artist = 'DJ', key = 'Fm', genre = 'house', comments = 'www.example.com' WHERE id = ?", (self.rasset,))
            self.derived = con.execute(f"SELECT {DERIVED} FROM main.asset WHERE id = ?", (self.aid,)).fetchone()
            self.revision = con.execute("SELECT revision FROM db1.serato").fetchone()[0]
        finally:
            con.close()

    def song(self) -> dict:
        con = connect(self.lib)
        try:
            con.row_factory = sqlite3.Row
            m = dict(con.execute("SELECT * FROM main.asset WHERE id = ?", (self.aid,)).fetchone())
            r = dict(con.execute("SELECT * FROM db1.asset WHERE id = ?", (self.rasset,)).fetchone())
            derived = tuple(con.execute(f"SELECT {DERIVED} FROM main.asset WHERE id = ?", (self.aid,)).fetchone())
        finally:
            con.close()
        return {"master": m, "root": r, "derived": derived}

    def apply(self, *ops: dict, dry_run: bool = False) -> dict:
        return apply_changes(self.lib, [{"id": "c", "ops": list(ops)}], None, dry_run=dry_run)

    def test_genre_and_comment_are_written_to_both_files(self):
        result = self.apply(
            {"type": "setTag", "asset": self.aid, "field": "genre", "value": "Tech House", "was": "house"},
            {"type": "setTag", "asset": self.aid, "field": "comments", "value": "", "was": "www.example.com"},
        )
        s = self.song()
        for side in ("master", "root"):
            self.assertEqual((s[side]["genre"], s[side]["comments"]), ("Tech House", ""), side)
        self.assertEqual(s["master"]["genre_norm"], "tech house")
        self.assertEqual(s["master"]["comments_norm"], "")
        self.assertEqual(s["root"]["revision"], self.revision)  # stamped with the current revision
        self.assertEqual(s["derived"], tuple(self.derived), "Serato's own search text and key number are kept")
        self.assertTrue(any("1" in c for c in result["checks"]))

    def test_an_edit_made_when_serato_had_another_value_writes_nothing(self):
        before = self.song()
        with self.assertRaises(ApplyError) as ctx:
            self.apply(
                {"type": "setTag", "asset": self.aid, "field": "comments", "value": "ok", "was": "www.example.com"},
                {"type": "setTag", "asset": self.aid, "field": "genre", "value": "Techno", "was": "Deep House"},
            )
        self.assertIn("house", str(ctx.exception))  # names the value Serato has now
        self.assertEqual(self.song(), before)

    def test_a_field_edited_twice_compares_each_edit_with_seratos_value(self):
        self.apply(
            {"type": "setTag", "asset": self.aid, "field": "genre", "value": "Techno", "was": "house"},
            {"type": "setTag", "asset": self.aid, "field": "genre", "value": "Melodic Techno", "was": "house"},
        )
        self.assertEqual(self.song()["root"]["genre"], "Melodic Techno")

    def test_a_rehearsal_writes_nothing(self):
        before = self.song()
        self.apply({"type": "setTag", "asset": self.aid, "field": "genre", "value": "Techno", "was": "house"}, dry_run=True)
        self.assertEqual(self.song(), before)

    def test_other_columns_cannot_be_edited(self):
        for field in ("artist", "genre_norm", "genre; DROP TABLE asset"):
            with self.subTest(field), self.assertRaises(ApplyError):
                self.apply({"type": "setTag", "asset": self.aid, "field": field, "value": "x"})


if __name__ == "__main__":
    unittest.main()
