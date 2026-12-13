"""The shared plan cases (cases/plan_cases.json) applied by Apply to Serato to a fresh library."""

from __future__ import annotations

import json
import shutil
import sqlite3
import tempfile
import unittest
from pathlib import Path

from serato_crates.apply import ApplyError, _Writer, apply_changes, serato_key_type, serato_str_norm
from tests.serato_fixture import make_library, write_wav

CASES = json.loads((Path(__file__).parent / "cases/plan_cases.json").read_text())
ROOT = 5  # the Serato Library root crate in a fresh library (serato_fixture)


def connect(lib: Path) -> sqlite3.Connection:
    con = sqlite3.connect(lib / "master.sqlite")
    con.create_function("serato_str_norm", 1, serato_str_norm, deterministic=True)
    con.create_function("serato_raw_key_string_to_key_type", 1, serato_key_type, deterministic=True)
    con.execute("ATTACH DATABASE ? AS db1", (str(lib / "root.sqlite"),))
    return con


class PlanCases(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = Path(tempfile.mkdtemp())
        cls.template = cls.tmp / "template"
        make_library(cls.template)
        setup = CASES["setup"]
        files = {s: write_wav(cls.tmp / "music" / f"{s}.wav") for s in setup["songs"] + setup.get("files", [])}
        cls.files = files
        create = [
            {"type": "createCrate", "id": f"new-{path}", "name": path.split("/")[-1], "parent": f"new-{path.rsplit('/', 1)[0]}" if "/" in path else ROOT}
            for path in setup["crates"]
        ]
        imports = [{"type": "importTrack", "id": f"imp-{s}", "path": str(files[s])} for s in setup["songs"]]
        result = apply_changes(cls.template, [{"id": "setup", "ops": create + imports}], None)
        cls.crates = {path: result["newIds"][f"new-{path}"] for path in setup["crates"]}
        cls.songs = {s: result["imported"][f"imp-{s}"] for s in setup["songs"]}
        adds = [{"type": "add", "crate": cls.crates[c], "asset": cls.songs[s]} for c, songs in setup["members"].items() for s in songs]
        apply_changes(cls.template, [{"id": "members", "ops": adds}], None)

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.tmp, ignore_errors=True)

    def crate_ref(self, ref):
        if ref is None or (isinstance(ref, str) and ref.startswith("new-")):
            return ref
        return ROOT if ref == "" else self.crates[ref]

    def translate(self, op: dict) -> dict:
        out = dict(op)
        for field in ("crate", "parent", "from", "into", "before"):
            if field in out:
                out[field] = self.crate_ref(out[field])
        if "asset" in out:
            out["asset"] = self.songs[out["asset"]]
        if "file" in out:
            out["path"] = str(self.files[out.pop("file")])
        return out

    def result(self, lib: Path) -> tuple[dict, dict]:
        """(crate path -> song names, crate path -> child names in order), paths joined with "/"."""
        names = {v: k for k, v in self.songs.items()}
        con = connect(lib)
        try:
            w = _Writer(con)
            tree = {path.replace("\x00", "/"): sorted(names[a] for a in ids) for path, ids in w.actual_tree().items()}
            order = {}
            for path in ["", *tree]:
                mid = w._by_path(path.replace("/", "\x00"))
                order[path] = [r[0] for r in con.execute("SELECT name FROM main.container WHERE parent_id = ? AND type = 1 ORDER BY list_order, id", (mid,))]
        finally:
            con.close()
        return tree, order

    def tags(self, lib: Path, aid: int, field: str | None = None):
        """The song's genre and comment (or one field), the same in master and root."""
        con = connect(lib)
        try:
            m = con.execute("SELECT genre, comments, color, external_id FROM main.asset WHERE id = ?", (aid,)).fetchone()
            r = con.execute("SELECT genre, comments, color FROM db1.asset WHERE id = ?", (m[3],)).fetchone()
        finally:
            con.close()
        self.assertEqual(tuple(m[:3]), tuple(r), "master and root differ")
        if field == "color":
            return m[2]
        return {"genre": m[0] or "", "comments": m[1] or ""}

    def test_cases(self):
        for case in CASES["cases"]:
            with self.subTest(case["name"]):
                lib = self.tmp / "case"
                shutil.rmtree(lib, ignore_errors=True)
                shutil.copytree(self.template, lib)
                ops = [self.translate(op) for op in case["ops"]]
                if case.get("error"):
                    with self.assertRaises(ApplyError):
                        apply_changes(lib, [{"id": "case", "ops": ops}], None)
                    continue
                result = apply_changes(lib, [{"id": "case", "ops": ops}], None)
                tree, order = self.result(lib)
                if "tree" in case:
                    self.assertEqual(tree, {k: sorted(v) for k, v in case["tree"].items()})
                for level, children in case.get("order", {}).items():
                    self.assertEqual(order[level], children, f"order of {level or 'the top level'}")
                for song, fields in case.get("tags", {}).items():
                    self.assertEqual(self.tags(lib, self.songs[song]), fields, f"genre and comment of {song}")
                for song, color in case.get("colors", {}).items():
                    self.assertEqual(self.tags(lib, self.songs[song], "color"), color, f"color of {song}")
                for song, cues in case.get("cues", {}).items():  # hot cues go into the file: see fileTags
                    item = next((i for i in result["fileTags"] if i["asset"] == self.songs[song]), {})
                    self.assertEqual({str(c["slot"]): c["cue"] for c in item.get("cues", [])}, cues, f"hot cues of {song}")
                for song, grid in case.get("grids", {}).items():  # so does the beatgrid
                    item = next((i for i in result["fileTags"] if i["asset"] == self.songs[song]), {})
                    self.assertEqual(item.get("grid"), grid, f"beatgrid of {song}")


class RelocateSpelling(unittest.TestCase):
    """macOS finds "é" written as one code point or as e + accent as the same file; so must Apply."""

    def test_another_spelling_of_a_used_file_is_refused(self):
        import unicodedata

        tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, tmp, True)
        lib = tmp / "lib"
        make_library(lib)
        used = write_wav(tmp / "music" / unicodedata.normalize("NFC", "Café.wav"))
        other = write_wav(tmp / "music" / "other.wav")
        result = apply_changes(lib, [{"id": "setup", "ops": [
            {"type": "importTrack", "id": "imp-used", "path": str(used)},
            {"type": "importTrack", "id": "imp-other", "path": str(other)},
        ]}], None)
        same_file = unicodedata.normalize("NFD", str(used))
        if not Path(same_file).is_file():
            self.skipTest("this file system tells the two spellings apart")
        with self.assertRaises(ApplyError):
            apply_changes(lib, [{"id": "c", "ops": [{"type": "relocate", "asset": result["imported"]["imp-other"], "path": same_file}]}], None)


if __name__ == "__main__":
    unittest.main()
