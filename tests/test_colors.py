"""Apply to Serato sets a song's color (setColor) in both files and in Serato's lists sorted by color."""

from __future__ import annotations

import shutil
import sqlite3
import tempfile
import unittest
from pathlib import Path

from serato_crates.apply import NO_COLOR_SORT, ApplyError, apply_changes
from tests.serato_fixture import make_library, write_wav
from tests.test_tags import connect

CACHE = """CREATE TABLE anonymous_table_90 (container_asset_id INTEGER NOT NULL, asset_id INTEGER NOT NULL, primary_sort BLOB,
    secondary_sort BLOB, fallback_1_sort BLOB, fallback_2_sort BLOB, fallback_3_sort BLOB, fallback_4_sort BLOB,
    fallback_5_sort BLOB, fallback_6_sort BLOB, is_visible INTEGER, list_order INTEGER, PRIMARY KEY (asset_id))"""


class SetColor(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.lib = self.tmp / "lib"
        make_library(self.lib)
        songs = [write_wav(self.tmp / "music" / f"{n}.wav") for n in ("a", "b")]
        result = apply_changes(self.lib, [{"id": "setup", "ops": [{"type": "importTrack", "id": f"imp{i}", "path": str(p)} for i, p in enumerate(songs)]}], None)
        self.a, self.b = result["imported"]["imp0"], result["imported"]["imp1"]
        con = connect(self.lib)
        try:
            con.execute("UPDATE main.asset SET color = ? WHERE id = ?", (0x99FFFF, self.a))
            ra = con.execute("SELECT external_id FROM main.asset WHERE id = ?", (self.a,)).fetchone()[0]
            con.execute("UPDATE db1.asset SET color = ? WHERE id = ?", (0x99FFFF, ra))
            # A list Serato shows sorted by color (cyan = 12), and one sorted by name that must stay as it is.
            con.execute(CACHE)
            con.execute(CACHE.replace("anonymous_table_90", "anonymous_table_91"))
            for table, column in (("anonymous_table_90", "color"), ("anonymous_table_91", "name")):
                con.execute(
                    "INSERT INTO main.assetlist_context (source_type, source_table, primary_sort_column, is_primary_sort_ascending) VALUES (5, ?, ?, 1)",
                    (table, column),
                )
                con.execute(f"INSERT INTO {table} (container_asset_id, asset_id, primary_sort, list_order) VALUES (1, ?, ?, 1)", (self.a, 12 if column == "color" else "a"))
        finally:
            con.close()

    def row(self, aid: int) -> tuple:
        con = connect(self.lib)
        try:
            ext, m = con.execute("SELECT external_id, color FROM main.asset WHERE id = ?", (aid,)).fetchone()
            r = con.execute("SELECT color FROM db1.asset WHERE id = ?", (ext,)).fetchone()[0]
            keys = tuple(con.execute(f"SELECT primary_sort FROM {t} WHERE asset_id = ?", (aid,)).fetchone() for t in ("anonymous_table_90", "anonymous_table_91"))
        finally:
            con.close()
        return m, r, keys

    def apply(self, *ops):
        return apply_changes(self.lib, [{"id": "c", "ops": list(ops)}], None)

    def test_color_is_written_to_both_files_and_the_color_sorted_list(self):
        result = self.apply({"type": "setColor", "asset": self.a, "value": 0xFF9999, "was": 0x99FFFF}, {"type": "setColor", "asset": self.b, "value": 0xBBFF99, "was": None})
        self.assertEqual(self.row(self.a), (0xFF9999, 0xFF9999, ((3,), ("a",))))  # red is 3rd in the picker; the name list is left alone
        self.assertEqual(self.row(self.b)[:2], (0xBBFF99, 0xBBFF99))
        self.assertTrue(any("2" in c for c in result["checks"]))

    def test_no_color_sorts_last(self):
        self.apply({"type": "setColor", "asset": self.a, "value": None, "was": 0x99FFFF})
        self.assertEqual(self.row(self.a), (None, None, ((NO_COLOR_SORT,), ("a",))))

    def test_an_edit_made_when_serato_had_another_color_writes_nothing(self):
        before = self.row(self.a)
        with self.assertRaises(ApplyError):
            self.apply({"type": "setColor", "asset": self.a, "value": 0xFF9999, "was": None})
        self.assertEqual(self.row(self.a), before)

    def test_only_colors_of_the_picker(self):
        for value in (0x123456, 0x999999, "red", True, -1):
            with self.subTest(value=value), self.assertRaises(ApplyError):
                self.apply({"type": "setColor", "asset": self.a, "value": value})


if __name__ == "__main__":
    unittest.main()
