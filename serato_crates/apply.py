"""Apply the staged plan to Serato DJ 4's library (only while Serato is closed).

How Serato 4 stores the local drive's library
---------------------------------------------
- root.sqlite is the drive's own database. master.sqlite mirrors it as location_id = 1, and
  Serato opens master with root ATTACHed as "db1" (root's triggers are written against db1.*).
  We do the same, so both files change in one transaction and roll back together.
- Crates: master.container <-> location_container(location 1).external_container_id <-> db1.container.
  Container ids differ between the two files.
- Songs: master.asset.external_id = db1.asset.id. Crate membership is container_asset in both:
  master rows point at the location_container and carry external_container_asset_id = the
  db1.container_asset id. Each file keeps its own list_order numbering.
- db1 rows carry a revision. We stamp touched rows with the current db1.serato.revision and
  leave that counter (and master.location.revision) alone: both sides are already identical,
  so Serato has nothing to re-sync.
- Master triggers write UI notification rows (updated_container, moved_container, …). They are
  empty while Serato is closed, so we clear what our changes added.

- Removing a song (removeTrack) is what Serato itself does on Cmd+Delete, verified by diffing the
  files before and after: delete the song's space_asset rows in both files and let the triggers
  delete the asset. Foreign keys then drop its crate memberships and set history_entry.asset_id
  to NULL (each history row keeps its own copy of title, artist and path, so play history stays).
  Serato also drops the song from its cached list tables (anonymous_table_*); their maintenance
  triggers only exist while Serato runs, so we delete those rows ourselves. The file on disk is
  not touched here; the server moves it to the Trash after a successful commit when asked to.

- Adding a song (importTrack) writes what Serato's own import writes, verified by
  diffing the files before and after Serato imported single files and folders: a db1.asset row
  (stamped with the revision), its db1.space_asset in the Serato Library space, the master.asset row
  (external_id = the db1 id, location 1) and its master space_asset. Every column we do not set gets
  the schema default, which is exactly what Serato stores ('' for text, 0 for flags, -1 key_value).
  Only what describes the file is filled (name, size, bit rate, sample rate, length from afinfo,
  dates) plus the title; artist, BPM, key, beatgrid and waveform come from Serato's own analysis
  (analysis_flags 0 = not analysed). master's asset triggers call two functions that only exist
  inside Serato, so apply_changes() registers equivalents (serato_str_norm, serato_key_type).
  Both files have a unique index on the path, so a song can never be added twice.

- Editing a song's genre or comment (setTag) changes that column of the song in both files (db1 row
  stamped with the revision). master's after_asset_update trigger then recomputes every search column
  and the key number with our stand-ins for Serato's functions; we put back Serato's own values for
  all of them except the edited field's, so nothing else about the song changes. Each op carries the
  value the page saw ("was"): if Serato's value differs now (edited in Serato meanwhile), nothing is
  written. Only the database changes, not the tags inside the music file.

- Setting a song's color (setColor) changes asset.color in both files (db1 row stamped). The value is one of
  Serato's track color picker (stored as 0xRRGGBB; None = no color). No trigger watches the column, but
  Serato keeps a cached copy of each list it shows (anonymous_table_*, described by assetlist_context), with
  a sort key per row; for lists sorted by color the key is the color's place in the picker (0xFF99FF = 0 …
  0xFFFFFF = 20, no color = 2147483647, read from real libraries). We update that key as Serato does while
  it runs, so a list sorted by color shows the song in its new place. As with setTag, "was" guards against
  changes made in Serato meanwhile, and the music file (where Serato also keeps the color) is not changed.

- Hot cues (setCue) live only in the music file: Serato 4's databases have no table for them, and Serato reads
  them from the file whenever it loads the song. So nothing changes here: the op is checked (the song is in the
  library, the slot and cue are ones Serato can show) and handed on in fileTags, and the server writes the file
  (filetags.py). Its "was" is what the page read from the file; the file must still have it when written.

- The beatgrid (setGrid) is also kept only in the file; the databases have the BPM and whether the grid is
  locked (asset.is_beatgrid_locked). setGrid writes a whole grid: moved, or with bar markers added, moved or
  removed (tempo changes). Only the file is written: Serato's own grids with tempo changes leave the database's
  BPM alone too. A grid locked in Serato is refused, as Serato refuses to edit one. "was" is the grid the page
  read from the file, as for cues.

Supported plan ops: createCrate, renameCrate, moveCrate, deleteCrate, mergeCrate, add, remove,
relocate, removeTrack, importTrack, leaveLibrary, setTag, setColor, setCue, setGrid.

Before committing we run integrity and foreign-key checks, check that master and root mirror
each other, and check that every crate's contents equal what the app expected. If anything
fails, nothing is written.
"""

from __future__ import annotations

import os
import re
import shutil
import sqlite3
import subprocess
import time
import unicodedata
from datetime import datetime
from pathlib import Path
from . import filetags
from .fileinfo import file_details
from .i18n import tr, trn

LIBRARY = "Serato Library"
LOCAL = 1  # location id of the local drive (root.sqlite)
# PRAGMA user_version of master.sqlite and root.sqlite that this writer has been verified against.
# 202 = Serato DJ Pro 4.0.x. A newer Serato migrates the files on launch; we refuse to write until
# the new schema has been checked, because the triggers and tables we rely on may have changed.
KNOWN_SCHEMAS = {202}
SUPPORTED = {"createCrate", "renameCrate", "moveCrate", "deleteCrate", "mergeCrate", "add", "remove", "relocate", "removeTrack", "importTrack", "leaveLibrary", "setTag", "setColor", "setCue", "setGrid"}
# Serato's track color picker, in its order: the value stored for each color -> its sort key in color-sorted
# lists. Hues 0xFF99FF…0xDD99FF are 0…17, then light grey, grey and white (PALETTE in colors.js).
COLOR_SORT = {
    c: i
    for i, c in enumerate(
        [0xFF99FF, 0xFF99DD, 0xFF99BB, 0xFF9999, 0xFFBB99, 0xFFDD99, 0xFFFF99, 0xDDFF99, 0xBBFF99, 0x99FF99, 0x99FFBB, 0x99FFDD, 0x99FFFF, 0x99DDFF, 0x99BBFF, 0x9999FF, 0xBB99FF, 0xDD99FF, 0xBBBBBB, 0x999999, 0xFFFFFF]
    )
}
NO_COLOR_SORT = 2147483647  # no color, or one the picker does not have
SETTABLE_COLORS = set(COLOR_SORT) - {0x999999}  # Serato's library column cannot show 0x999999
_SORT_SLOTS = (("primary_sort_column", "primary_sort"), ("secondary_sort_column", "secondary_sort"), *((f"fallback_{n}_sort_column", f"fallback_{n}_sort") for n in range(1, 7)))
TAG_FIELDS = ("genre", "comments")  # song columns setTag may change (same names in master and root)
TAG_MAX = 1000  # characters (the page refuses longer values too: TAG_MAX in model.js)
# master.asset columns that after_asset_update recomputes (see setTag in the module docstring).
_DERIVED = ("file_name_norm", "name_norm", "artist_norm", "album_norm", "genre_norm", "comments_norm", "label_norm", "remixer_norm", "grouping_norm", "composer_norm", "year_norm", "key_norm", "key_value")


def file_cue(value) -> dict | None:
    """A hot cue as the page read it from the file ({ms, color, name}, a setCue's "was"), kept exactly as it is so
    it compares equal to the file's own (any color, a name of any length or with spaces around it); None when it
    is not a cue (the slot was empty)."""
    if not isinstance(value, dict):
        return None
    ms, color, name = value.get("ms"), value.get("color"), value.get("name") or ""
    if not all(isinstance(v, int) and not isinstance(v, bool) for v in (ms, color)) or not isinstance(name, str):
        return None
    return {"ms": ms, "color": color, "name": name}


def clean_cue(value) -> dict | None:
    """A hot cue as written: {ms, color, name}, or None when it is not one Apply writes (cleanCue in model.js).
    Any 0xRRGGBB color: the page offers Serato's 18 picker colors, and a cue moved or renamed keeps the color it
    had, which another program may have chosen."""
    cue = file_cue(value)
    if cue is None:
        return None
    name = re.sub(r"[\x00-\x1f\x7f]+", " ", cue["name"]).strip()
    if not 0 <= cue["ms"] <= filetags.CUE_MS_MAX or not 0 <= cue["color"] <= 0xFFFFFF or len(name) > filetags.CUE_NAME_MAX:
        return None
    return {**cue, "name": name}


GRID_MARKERS_MAX = filetags.GRID_MARKERS_MAX


def clean_grid(value) -> list[dict] | None:
    """A beatgrid as written: markers {pos, beats} and a last one {pos, bpm}, positions in seconds and rising;
    None when it is not one Serato can use."""
    if not isinstance(value, list) or not 1 <= len(value) <= GRID_MARKERS_MAX:
        return None
    out = []
    for i, m in enumerate(value):
        if not isinstance(m, dict):
            return None
        pos = m.get("pos")
        if not isinstance(pos, (int, float)) or isinstance(pos, bool) or not -60 <= pos <= filetags.CUE_MS_MAX / 1000:
            return None
        if out and pos <= out[-1]["pos"]:
            return None
        if i < len(value) - 1:
            beats = m.get("beats")
            if not isinstance(beats, int) or isinstance(beats, bool) or beats < 1:
                return None
            out.append({"pos": float(pos), "beats": beats})
        else:
            bpm = m.get("bpm")
            if not isinstance(bpm, (int, float)) or isinstance(bpm, bool) or not 20 <= bpm <= 400:
                return None
            out.append({"pos": float(pos), "bpm": float(bpm)})
    return out


def clean_tag(value) -> str:
    """A genre or comment as it is written: one line, without spaces around it (cleanTag in model.js)."""
    return re.sub(r"[\r\n\t\v\f]+", " ", str(value or "")).strip()

# Serato fills some master.asset columns with functions that exist only inside Serato DJ (called by the
# after_asset_insert / after_asset_update triggers). To insert songs we register equivalents by the same name.


def serato_str_norm(value):
    """Serato's search text: decomposed, accents and modifier marks dropped, lower case. Equal to
    Serato's for 99.998 % of the 409,260 values in a real library (the rest: some Thai / Khmer marks,
    々, ·); Serato recomputes it with its own function whenever it updates the song, e.g. on analysis."""
    if value is None:
        return None
    return "".join(c for c in unicodedata.normalize("NFD", str(value)) if unicodedata.category(c) not in ("Mn", "Sk", "Lm")).lower()


_FORMATS = {"aif": "aiff"}  # what Serato stores in asset.format when it differs from the extension


def _name_key(name: str) -> str:
    return unicodedata.normalize("NFKC", name).lower()


def _path_key(pid: str) -> str:
    """A path the way two spellings of the same file compare equal (Unicode form and case)."""
    return unicodedata.normalize("NFC", pid).casefold()


_CAMELOT_MINOR = ["G#", "D#", "A#", "F", "C", "G", "D", "A", "E", "B", "F#", "C#"]  # 1A..12A
_CAMELOT_MAJOR = ["B", "F#", "C#", "G#", "D#", "A#", "F", "C", "G", "D", "A", "E"]  # 1B..12B
_SHARP = {"Ab": "G#", "Eb": "D#", "Bb": "A#", "Gb": "F#", "Db": "C#"}


def serato_key_type(value) -> int:
    """Serato's key number: Camelot 1A-12A -> 0-11, 1B-12B -> 12-23 ("Em" = 9A = 8); -1 if unknown."""
    s = str(value or "").strip()
    m = re.fullmatch(r"(1[0-2]|[1-9])([ABab])", s)
    if m:
        return int(m.group(1)) - 1 + (12 if m.group(2) in "Bb" else 0)
    m = re.fullmatch(r"([A-Ga-g])([#b]?)(m|min|minor)?", s)
    if not m:
        return -1
    note = m.group(1).upper() + m.group(2)
    note = _SHARP.get(note, note)
    table = _CAMELOT_MINOR if m.group(3) else _CAMELOT_MAJOR
    return table.index(note) + (0 if m.group(3) else 12) if note in table else -1
NOTIFY_TABLES = (
    "updated_container",
    "moved_container",
    "updated_container_tree",
    "updated_location",
    "removed_asset",
    "reordered_container_asset",
    "spaces_with_new_assets",
    "updated_container_asset_list_columns",
)


class ApplyError(RuntimeError):
    pass


# ---------- safety checks ----------
def serato_processes() -> list[str]:
    """Running Serato DJ apps ("pid name"), matched on the executable name only (not on arguments).

    If the check itself fails, returns a placeholder so the caller treats Serato as running.
    """
    try:
        r = subprocess.run(["/bin/ps", "-axo", "pid=,comm="], capture_output=True, text=True, timeout=5)
    except (OSError, subprocess.TimeoutExpired) as e:
        return [tr("applyError.checkFailed", error=e)]
    if r.returncode != 0:
        return [tr("applyError.psFailed", code=r.returncode)]
    found = []
    for line in r.stdout.splitlines():
        pid, _, comm = line.strip().partition(" ")
        name = os.path.basename(comm.strip())
        if name.startswith("Serato DJ"):
            found.append(f"{pid} {name}")
    return found


def serato_running() -> bool:
    return bool(serato_processes())


def files_in_use(lib_dir: Path) -> list[str]:
    paths = [str(lib_dir / n) for n in ("master.sqlite", "root.sqlite")]
    try:
        out = subprocess.run(["/usr/sbin/lsof", "-n", "-P", "-Fn", *paths], capture_output=True, text=True, timeout=10).stdout
    except (OSError, subprocess.TimeoutExpired):
        return paths
    return sorted({line[1:] for line in out.splitlines() if line.startswith("n")})


def backup(lib_dir: Path, backups_root: Path, label: str) -> Path:
    stamp = datetime.now().strftime("%Y-%m-%d %H%M%S")
    dest = backups_root / f"{stamp} {label}"
    dest.mkdir(parents=True, exist_ok=False)
    for name in ("master.sqlite", "master.sqlite-wal", "master.sqlite-shm", "root.sqlite", "root.sqlite-journal", "root.sqlite-wal"):
        src = lib_dir / name
        if src.exists():
            shutil.copy2(src, dest / name)
            if not _same(src, dest / name):
                raise ApplyError(tr("backup.copyMismatch", name=name))
    (dest / tr("backup.readmeName")).write_text(
        tr(
            "backup.readme",
            lib_dir=lib_dir,
        ),
        encoding="utf-8",
    )
    return dest


def _same(a: Path, b: Path) -> bool:
    if a.stat().st_size != b.stat().st_size:
        return False
    with open(a, "rb") as fa, open(b, "rb") as fb:
        while True:
            x, y = fa.read(1 << 20), fb.read(1 << 20)
            if x != y:
                return False
            if not x:
                return True


def restore(lib_dir: Path, backup_dir: Path) -> None:
    if serato_running():
        raise ApplyError(tr("backup.seratoOpen"))
    if not (backup_dir / "master.sqlite").exists() or not (backup_dir / "root.sqlite").exists():
        raise ApplyError(tr("backup.noDatabase"))
    for name in ("master.sqlite-wal", "master.sqlite-shm", "root.sqlite-journal", "root.sqlite-wal"):
        (lib_dir / name).unlink(missing_ok=True)
    for name in ("master.sqlite", "master.sqlite-wal", "master.sqlite-shm", "root.sqlite"):
        src = backup_dir / name
        if src.exists():
            tmp = lib_dir / f".{name}.restore"
            shutil.copy2(src, tmp)
            os.replace(tmp, lib_dir / name)


# ---------- the writer ----------
class _Writer:
    def __init__(self, con: sqlite3.Connection):
        self.con = con
        q = con.execute
        self.mspace = q("SELECT id FROM main.space WHERE name = ?", (LIBRARY,)).fetchone()[0]
        self.rspace = q("SELECT id FROM db1.space WHERE name = ?", (LIBRARY,)).fetchone()[0]
        self.mroot = q("SELECT id FROM main.container WHERE space_id = ? AND type = 0", (self.mspace,)).fetchone()[0]
        self.rroot = self._root_of(self.mroot)
        self.rev = q("SELECT revision FROM db1.serato").fetchone()[0]
        self.now = int(time.time())
        self.new_ids: dict[str, int] = {}  # plan's "new-…" ids -> master container ids
        self.removed: list[dict] = []  # songs removed by removeTrack: {asset, path, deleteFile}
        self.imported: dict[str, int] = {}  # importTrack: plan id (or path) -> new master asset id
        self.known_paths: set[str] | None = None  # normalised paths of every local song, read on the first importTrack
        self.tag_was: dict[tuple[int, str], str] = {}  # setTag: (song, field) -> value before this plan
        self.tagged: dict[tuple[int, str], str] = {}  # setTag: (song, field) -> value written last
        self.derived: dict[int, dict[str, object]] = {}  # setTag: song -> columns the trigger recomputes, as Serato had them
        self.color_was: dict[int, int | None] = {}  # setColor: song -> color before this plan
        self.colored: dict[int, int | None] = {}  # setColor: song -> color written last
        self._color_lists: list[tuple[str, str]] | None = None  # cached lists sorted by color: (table, sort column)
        self.cued: dict[tuple[int, int], dict | None] = {}  # setCue: (song, slot) -> the cue written last (None: removed)
        self.cue_was: dict[tuple[int, int], dict | None] = {}  # setCue: (song, slot) -> what the file had (first op's "was")
        self.gridded: dict[int, list[dict]] = {}  # setGrid: song -> the beatgrid written last
        self.grid_was: dict[int, list[dict]] = {}  # setGrid: song -> the grid the file had (first op's "was")
        # Serato's cached asset lists ("All...", search results): anonymous_table_N with an asset_id column.
        self.list_caches = [
            t
            for (t,) in q("SELECT name FROM main.sqlite_master WHERE type = 'table' AND name LIKE 'anonymous\\_table\\_%' ESCAPE '\\'")
            if any(c[1] == "asset_id" for c in q(f"PRAGMA main.table_info('{t}')"))
        ]

    # -- lookups --
    def _one(self, sql: str, args=()) -> object:
        row = self.con.execute(sql, args).fetchone()
        return row[0] if row else None

    def _root_of(self, mid: int) -> int:
        rid = self._one("SELECT external_container_id FROM main.location_container WHERE container_id = ? AND location_id = ?", (mid, LOCAL))
        if rid is None:
            raise ApplyError(tr("applyError.crateNotInRoot", id=mid))
        return rid

    def _lc(self, mid: int) -> int:
        return self._one("SELECT id FROM main.location_container WHERE container_id = ? AND location_id = ?", (mid, LOCAL))

    def crate(self, ref, *, allow_root: bool = False) -> int:
        mid = self.new_ids.get(ref) if isinstance(ref, str) else ref
        if mid is None:
            raise ApplyError(tr("applyError.crateNotFound", ref=ref))
        row = self.con.execute("SELECT space_id, type FROM main.container WHERE id = ?", (mid,)).fetchone()
        if not row or row[0] != self.mspace or (row[1] != 1 and not (allow_root and mid == self.mroot)):
            raise ApplyError(tr("applyError.crateGone", id=mid))
        return mid

    def asset(self, aid: int) -> tuple[int, int, int]:
        """(root asset id, master space_asset id, root space_asset id) for a library song."""
        rasset = self._one("SELECT external_id FROM main.asset WHERE id = ? AND location_id = ?", (aid, LOCAL))
        msa = self._one("SELECT id FROM main.space_asset WHERE asset_id = ? AND space_id = ?", (aid, self.mspace))
        rsa = self._one("SELECT id FROM db1.space_asset WHERE asset_id = ? AND space_id = ?", (rasset, self.rspace)) if rasset is not None else None
        if rasset is None or msa is None or rsa is None:
            raise ApplyError(tr("applyError.songNotInLibrary", id=aid))
        return rasset, msa, rsa

    def _sibling_named(self, mparent: int, name: str, except_mid: int | None = None) -> int | None:
        """The crate under `mparent` with this name, compared as the page compares names (sameName in model.js):
        letter case of any alphabet and Unicode-equivalent forms (é as one or two code points, full-width
        letters) count as the same; accents do not."""
        key = _name_key(name)
        for cid, cname in self.con.execute("SELECT id, name FROM main.container WHERE parent_id = ? AND type = 1", (mparent,)):
            if cid != except_mid and _name_key(cname) == key:
                return cid
        return None

    def _name_taken(self, mparent: int, name: str, except_mid: int | None = None) -> bool:
        return self._sibling_named(mparent, name, except_mid) is not None

    def _next_order(self, schema: str, parent: int) -> int:
        return (self._one(f"SELECT MAX(list_order) FROM {schema}.container WHERE parent_id = ?", (parent,)) or 0) + 1

    def _subtree(self, mid: int) -> list[int]:
        out, todo = [], [mid]
        while todo:
            cur = todo.pop()
            out.append(cur)
            todo.extend(r[0] for r in self.con.execute("SELECT id FROM main.container WHERE parent_id = ?", (cur,)))
        return out

    def _members(self, mid: int) -> list[int]:
        return [r[0] for r in self.con.execute("SELECT asset_id FROM main.container_asset WHERE location_container_id = ? ORDER BY list_order", (self._lc(mid),))]

    # -- operations --
    def create(self, op: dict) -> None:
        mparent = self.crate(op["parent"], allow_root=True)
        name = str(op["name"]).strip()
        if not name:
            raise ApplyError(tr("applyError.emptyName"))
        if self._name_taken(mparent, name):
            raise ApplyError(tr("applyError.nameTakenNamed", name=name))
        rparent = self._root_of(mparent)
        cur = self.con.execute(
            "INSERT INTO db1.container (revision, parent_id, name, type, list_order, space_id, time_added, expanded, portable_id, color) "
            "VALUES (?, ?, ?, 1, ?, ?, ?, 0, '', 0)",
            (self.rev, rparent, name, self._next_order("db1", rparent), self.rspace, self.now),
        )
        rid = cur.lastrowid
        cur = self.con.execute(
            "INSERT INTO main.container (parent_id, name, type, list_order, space_id, time_added, expanded, portable_id, color) "
            "VALUES (?, ?, 1, ?, ?, ?, 0, '', 0)",
            (mparent, name, self._next_order("main", mparent), self.mspace, self.now),
        )
        mid = cur.lastrowid
        self.con.execute("INSERT INTO main.location_container (container_id, location_id, external_container_id) VALUES (?, ?, ?)", (mid, LOCAL, rid))
        self.new_ids[str(op["id"])] = mid

    def rename(self, op: dict) -> None:
        mid = self.crate(op["crate"])
        name = str(op["name"]).strip()
        if not name:
            raise ApplyError(tr("applyError.emptyName"))
        mparent = self._one("SELECT parent_id FROM main.container WHERE id = ?", (mid,))
        if self._name_taken(mparent, name, mid):
            raise ApplyError(tr("applyError.nameTakenAtLevel", name=name))
        self.con.execute("UPDATE main.container SET name = ? WHERE id = ?", (name, mid))
        self.con.execute("UPDATE db1.container SET name = ?, revision = ? WHERE id = ?", (name, self.rev, self._root_of(mid)))

    def move(self, op: dict) -> None:
        mid = self.crate(op["crate"])
        mparent = self.crate(op["parent"], allow_root=True)
        if mparent in self._subtree(mid):
            raise ApplyError(tr("applyError.cannotMoveIntoItself"))
        name = self._one("SELECT name FROM main.container WHERE id = ?", (mid,))
        if self._name_taken(mparent, name, mid):
            raise ApplyError(tr("applyError.nameTakenInTarget", name=name))
        rid, rparent = self._root_of(mid), self._root_of(mparent)
        if "before" not in op:  # plans from before crates could be placed: to the end of the level, as always
            self.con.execute("UPDATE db1.container SET parent_id = ?, list_order = ?, revision = ? WHERE id = ?", (rparent, self._next_order("db1", rparent), self.rev, rid))
            self.con.execute("UPDATE main.container SET parent_id = ?, list_order = ? WHERE id = ?", (mparent, self._next_order("main", mparent), mid))
            return
        # Placed: just before the sibling `before` (None or no longer a sibling: last). Like Serato when you drag
        # a crate, each file renumbers that level 1..N on its own (master has crates root does not); only a crate
        # that changes parent gets a new revision (Serato does not bump it for a reorder).
        mbefore = None
        if op["before"] is not None:
            try:
                mbefore = self.crate(op["before"])
            except ApplyError:
                mbefore = None
            if mbefore is not None and (mbefore == mid or self._one("SELECT parent_id FROM main.container WHERE id = ?", (mbefore,)) != mparent):
                mbefore = None
        if self._one("SELECT parent_id FROM main.container WHERE id = ?", (mid,)) != mparent:
            self.con.execute("UPDATE db1.container SET parent_id = ?, revision = ? WHERE id = ?", (rparent, self.rev, rid))
            self.con.execute("UPDATE main.container SET parent_id = ? WHERE id = ?", (mparent, mid))
        self._place("main", mid, mparent, mbefore)
        rbefore = None
        if mbefore is not None:  # a crate with no root counterpart (only songs from other drives): place last in root
            rbefore = self._one("SELECT external_container_id FROM main.location_container WHERE container_id = ? AND location_id = ?", (mbefore, LOCAL))
        self._place("db1", rid, rparent, rbefore)

    def _place(self, schema: str, cid: int, parent: int, before: int | None) -> None:
        """Renumber the children of `parent` 1..N with `cid` just before `before` (None: last)."""
        rest = [r[0] for r in self.con.execute(f"SELECT id FROM {schema}.container WHERE parent_id = ? AND id != ? ORDER BY list_order, id", (parent, cid))]
        rest.insert(rest.index(before) if before in rest else len(rest), cid)
        for n, x in enumerate(rest, 1):
            self.con.execute(f"UPDATE {schema}.container SET list_order = ? WHERE id = ? AND list_order IS NOT ?", (n, x, n))

    def delete(self, op: dict) -> None:
        mid = self.crate(op["crate"])
        mids = self._subtree(mid)
        rids = [self._root_of(x) for x in mids]
        # Foreign keys cascade to location_container, container_asset, keep-alive and metadata rows.
        self.con.execute(f"DELETE FROM db1.container WHERE id IN ({','.join('?' * len(rids))})", rids)
        self.con.execute(f"DELETE FROM main.container WHERE id IN ({','.join('?' * len(mids))})", mids)

    def merge(self, op: dict) -> None:
        src, dst = self.crate(op["from"]), self.crate(op["into"])
        if dst in self._subtree(src):  # itself or one of its child crates: merging would delete the target
            raise ApplyError(tr("applyError.cannotMergeIntoItself"))
        self._merge(src, dst)

    def _merge(self, src: int, dst: int) -> None:
        have = set(self._members(dst))
        for aid in self._members(src):
            if aid not in have:
                self._add(dst, aid)
                have.add(aid)
        for (child, name) in self.con.execute("SELECT id, name FROM main.container WHERE parent_id = ? AND type = 1", (src,)).fetchall():
            clash = self._sibling_named(dst, name)
            if clash is not None:
                self._merge(child, clash)
            else:
                self.move({"crate": child, "parent": dst})
        self.delete({"crate": src})

    def add(self, op: dict) -> None:
        self._add(self.crate(op["crate"]), int(op["asset"]))

    def _add(self, mid: int, aid: int) -> None:
        rasset, msa, rsa = self.asset(aid)
        rid, lc = self._root_of(mid), self._lc(mid)
        if self._one("SELECT id FROM db1.container_asset WHERE container_id = ? AND space_asset_id = ?", (rid, rsa)) is not None:
            return  # already in the crate
        r_order = (self._one("SELECT MAX(list_order) FROM db1.container_asset WHERE container_id = ?", (rid,)) or 0) + 1
        rca = self.con.execute(
            "INSERT INTO db1.container_asset (revision, container_id, space_asset_id, list_order, time_added) VALUES (?, ?, ?, ?, ?)",
            (self.rev, rid, rsa, r_order, self.now),
        ).lastrowid
        m_order = (self._one("SELECT MAX(list_order) FROM main.container_asset WHERE location_container_id = ?", (lc,)) or 0) + 1
        self.con.execute(
            "INSERT INTO main.container_asset (asset_id, location_container_id, space_asset_id, external_container_asset_id, list_order, time_added) "
            "VALUES (?, ?, ?, ?, ?, ?)",
            (aid, lc, msa, rca, m_order, self.now),
        )

    def import_track(self, op: dict) -> None:
        """Add a file to the local Serato Library like Serato's import, minus what its analysis fills in."""
        path = str(op["path"])
        if not path.startswith("/") or path.startswith("/Volumes/"):
            raise ApplyError(tr("applyError.importInternalOnly", path=path))
        try:
            st = os.stat(path)
        except OSError:
            raise ApplyError(tr("applyError.fileNotFound", path=path)) from None
        if "fileSize" not in op:  # from the page: read the details now (same numbers in the rehearsal and the real write)
            try:
                op = {**op, **file_details(path)}
            except ValueError as e:
                raise ApplyError(str(e)) from None
        if st.st_size != int(op["fileSize"]) or int(st.st_mtime) != int(op["mtime"]):
            raise ApplyError(tr("applyError.fileChanged", path=path))
        pid = path[1:]
        # The unique indexes compare bytes (ignoring case only); "é" can be stored precomposed or as e + accent,
        # and a few of Serato's own paths use the other form than the disk. Compare normalised as well.
        if self.known_paths is None:
            self.known_paths = {_path_key(r[0]) for r in self.con.execute("SELECT portable_id FROM db1.asset")}
            self.known_paths |= {_path_key(r[0]) for r in self.con.execute("SELECT portable_id FROM main.asset WHERE location_id = ?", (LOCAL,))}
        if _path_key(pid) in self.known_paths:
            raise ApplyError(tr("applyError.alreadyInSerato", path=path))
        base = os.path.basename(path)
        values = {
            "portable_id": pid,
            "file_name": base,
            "file_size": st.st_size,
            "file_bit_rate": float(op["bitRate"]) if op.get("bitRate") else None,
            "file_sample_rate": float(op["sampleRate"]) if op.get("sampleRate") else None,
            "type": "audio",
            "format": _FORMATS.get(ext := os.path.splitext(base)[1].lower().lstrip("."), ext),
            "name": str(op.get("name") or os.path.splitext(base)[0]),
            "length_ms": int(op["lengthMs"]) if op.get("lengthMs") else None,
            "time_added": self.now,
            "time_modified": self.now,  # Serato's import stores the import time here, not the file's date
        }
        cols, args = ", ".join(values), list(values.values())
        marks = ", ".join("?" * len(values))
        rasset = self.con.execute(f"INSERT INTO db1.asset (revision, {cols}) VALUES (?, {marks})", (self.rev, *args)).lastrowid
        self.con.execute("INSERT INTO db1.space_asset (asset_id, space_id) VALUES (?, ?)", (rasset, self.rspace))
        mid = self.con.execute(f"INSERT INTO main.asset (external_id, location_id, {cols}) VALUES (?, ?, {marks})", (rasset, LOCAL, *args)).lastrowid
        self.con.execute("INSERT INTO main.space_asset (asset_id, space_id) VALUES (?, ?)", (mid, self.mspace))
        self.imported[str(op.get("id") or path)] = mid
        self.known_paths.add(_path_key(pid))
        if op.get("crate") is not None:
            self._add(self.crate(op["crate"]), mid)

    def remove(self, op: dict) -> None:
        mid, aid = self.crate(op["crate"]), int(op["asset"])
        _, msa, rsa = self.asset(aid)
        self.con.execute("DELETE FROM db1.container_asset WHERE container_id = ? AND space_asset_id = ?", (self._root_of(mid), rsa))
        self.con.execute("DELETE FROM main.container_asset WHERE location_container_id = ? AND space_asset_id = ?", (self._lc(mid), msa))

    def relocate(self, op: dict) -> None:
        aid, path = int(op["asset"]), str(op["path"])
        if not path.startswith("/") or path.startswith("/Volumes/"):
            raise ApplyError(tr("applyError.relocateLocalOnly", path=path))
        if not os.path.isfile(path):
            raise ApplyError(tr("applyError.relocateMissing", path=path))
        rasset, _, _ = self.asset(aid)
        pid = path[1:]
        # Another record on the same file, also when it spells the path in another Unicode form or letter case.
        key = _path_key(pid)
        if any(_path_key(other) == key for (other,) in self.con.execute("SELECT portable_id FROM db1.asset WHERE id <> ?", (rasset,))):
            raise ApplyError(tr("applyError.relocateTaken", path=path))
        self.con.execute("UPDATE main.asset SET portable_id = ? WHERE id = ? AND location_id = ?", (pid, aid, LOCAL))
        self.con.execute("UPDATE db1.asset SET portable_id = ?, revision = ? WHERE id = ?", (pid, self.rev, rasset))
        if self.known_paths is not None:  # a song added later in the plan must not take this file either
            self.known_paths.add(key)

    def remove_track(self, op: dict) -> None:
        aid = int(op["asset"])
        rasset, _, _ = self.asset(aid)  # must be a song of the local Serato Library
        pid = self._one("SELECT portable_id FROM main.asset WHERE id = ?", (aid,))
        # Every space the song is in (a few are also in Prepare), so the triggers delete the asset itself.
        self.con.execute("DELETE FROM db1.space_asset WHERE asset_id = ?", (rasset,))
        self.con.execute("DELETE FROM main.space_asset WHERE asset_id = ?", (aid,))
        for t in self.list_caches:
            self.con.execute(f"DELETE FROM main.'{t}' WHERE asset_id = ?", (aid,))
        if self._one("SELECT COUNT(*) FROM main.asset WHERE id = ?", (aid,)) or self._one("SELECT COUNT(*) FROM db1.asset WHERE id = ?", (rasset,)):
            raise ApplyError(tr("applyError.removeIncomplete", id=aid))
        self.removed.append({"asset": aid, "path": "/" + pid, "deleteFile": bool(op.get("deleteFile"))})

    def leave_library(self, op: dict) -> None:
        """Take a song out of the Serato Library but keep it where else Serato has it (the Apple Music view):
        the inverse of dragging an Apple Music song into a crate. Its crate rows go with it (foreign key cascade);
        the song itself stays because another space still holds it (after_space_asset_delete only deletes orphans)."""
        aid = int(op["asset"])
        rasset, msa, rsa = self.asset(aid)
        if not self._one("SELECT COUNT(*) FROM main.space_asset WHERE asset_id = ? AND id != ?", (aid, msa)):
            raise ApplyError(tr("applyError.libraryOnlySong", id=aid))
        self.con.execute("DELETE FROM db1.space_asset WHERE id = ?", (rsa,))
        self.con.execute("DELETE FROM main.space_asset WHERE id = ?", (msa,))
        for t in self.list_caches:  # Serato's cached lists; it rebuilds them (as on removeTrack)
            self.con.execute(f"DELETE FROM main.'{t}' WHERE asset_id = ?", (aid,))
        if not self._one("SELECT COUNT(*) FROM main.asset WHERE id = ?", (aid,)) or not self._one("SELECT COUNT(*) FROM db1.asset WHERE id = ?", (rasset,)):
            raise ApplyError(tr("applyError.wouldDelete", id=aid))

    def _song_label(self, aid: int) -> str:
        row = self.con.execute("SELECT artist, name, file_name FROM main.asset WHERE id = ?", (aid,)).fetchone()
        if not row:
            return f"#{aid}"
        title = row[1] or row[2] or f"#{aid}"
        return f"{row[0]} – {title}" if row[0] else title

    def set_tag(self, op: dict) -> None:
        """Set a song's genre or comment in both files (see setTag in the module docstring)."""
        field = op.get("field")
        if field not in TAG_FIELDS:
            raise ApplyError(tr("applyError.tagField", field=field))
        aid = int(op["asset"])
        rasset, _, _ = self.asset(aid)  # must be a song of the local Serato Library
        value = clean_tag(op.get("value"))
        if len(value) > TAG_MAX:
            raise ApplyError(tr("applyError.tagTooLong", n=TAG_MAX))
        key = (aid, field)
        if key not in self.tag_was:
            self.tag_was[key] = self._one(f"SELECT {field} FROM main.asset WHERE id = ?", (aid,)) or ""
        if "was" in op and (op["was"] or "") != self.tag_was[key]:
            song, now = self._song_label(aid), self.tag_was[key]
            if field == "genre":
                raise ApplyError(tr("applyError.tagChanged", song=song, now=now))
            raise ApplyError(tr("applyError.commentChanged", song=song, now=now))
        if aid not in self.derived:  # Serato's own values, read before this plan touched the song
            row = self.con.execute(f"SELECT {', '.join(_DERIVED)} FROM main.asset WHERE id = ?", (aid,)).fetchone()
            self.derived[aid] = dict(zip(_DERIVED, row))
        self.con.execute(f"UPDATE main.asset SET {field} = ? WHERE id = ?", (value, aid))
        self.tagged[key] = value
        # The trigger recomputed all of them; put Serato's back, except the search text of the edited fields.
        keep = self.kept_columns(aid)
        self.con.execute(f"UPDATE main.asset SET {', '.join(f'{c} = ?' for c in keep)} WHERE id = ?", (*(self.derived[aid][c] for c in keep), aid))
        self.con.execute(f"UPDATE db1.asset SET {field} = ?, revision = ? WHERE id = ?", (value, self.rev, rasset))

    def kept_columns(self, aid: int) -> list[str]:
        edited = {f"{f}_norm" for (a, f) in self.tagged if a == aid}
        return [c for c in _DERIVED if c not in edited]

    def tag_problems(self) -> list[str]:
        """Every edited song has the new value in both files, its search text for it, and nothing else changed."""
        problems = []
        for (aid, field), value in self.tagged.items():
            row = self.con.execute(f"SELECT external_id, {field}, {field}_norm FROM main.asset WHERE id = ?", (aid,)).fetchone()
            if row is None:
                continue  # removed later in the plan
            rvalue = self._one(f"SELECT {field} FROM db1.asset WHERE id = ?", (row[0],))
            if row[1] != value or rvalue != value or row[2] != serato_str_norm(value):
                problems.append(tr("check.tagDiffers", song=self._song_label(aid)))
        for aid, before in self.derived.items():
            keep = self.kept_columns(aid)
            row = self.con.execute(f"SELECT {', '.join(keep)} FROM main.asset WHERE id = ?", (aid,)).fetchone()
            if row is not None and list(row) != [before[c] for c in keep]:
                problems.append(tr("check.tagSideEffect", song=self._song_label(aid)))
        return problems[:20]

    def color_lists(self) -> list[tuple[str, str]]:
        """Serato's cached lists that sort by color: (table, its sort column for the color)."""
        if self._color_lists is None:
            self._color_lists = []
            ctx_cols = {r[1] for r in self.con.execute("PRAGMA main.table_info('assetlist_context')")}
            if "source_table" in ctx_cols:
                for row in self.con.execute(f"SELECT source_table, {', '.join(c for c, _ in _SORT_SLOTS if c in ctx_cols)} FROM main.assetlist_context"):
                    table, columns = row[0], row[1:]
                    if not table or not re.fullmatch(r"anonymous_table_\d+", table):
                        continue
                    have = {r[1] for r in self.con.execute(f"PRAGMA main.table_info('{table}')")}
                    for (_, slot), column in zip(_SORT_SLOTS, columns):
                        if column == "color" and slot in have and "asset_id" in have:
                            self._color_lists.append((table, slot))
        return self._color_lists

    def set_color(self, op: dict) -> None:
        """Set a song's color in both files and in Serato's lists sorted by color (see setColor above)."""
        aid = int(op["asset"])
        rasset, _, _ = self.asset(aid)
        value = op.get("value")
        if value is not None and (not isinstance(value, int) or isinstance(value, bool) or value not in SETTABLE_COLORS):
            raise ApplyError(tr("applyError.colorUnknown", value=value))
        if aid not in self.color_was:
            self.color_was[aid] = self._one("SELECT color FROM main.asset WHERE id = ?", (aid,))
        if "was" in op and op["was"] != self.color_was[aid]:
            now = self.color_was[aid]
            raise ApplyError(tr("applyError.colorChanged", song=self._song_label(aid), now="–" if now is None else f"#{now:06X}"))
        self.con.execute("UPDATE main.asset SET color = ? WHERE id = ?", (value, aid))
        self.con.execute("UPDATE db1.asset SET color = ?, revision = ? WHERE id = ?", (value, self.rev, rasset))
        key = COLOR_SORT.get(value, NO_COLOR_SORT) if value is not None else NO_COLOR_SORT
        for table, slot in self.color_lists():
            self.con.execute(f"UPDATE main.'{table}' SET {slot} = ? WHERE asset_id = ?", (key, aid))
        self.colored[aid] = value

    def color_problems(self) -> list[str]:
        """Every recolored song has its color in both files and the matching sort key in Serato's lists."""
        problems = []
        for aid, value in self.colored.items():
            row = self.con.execute("SELECT external_id, color FROM main.asset WHERE id = ?", (aid,)).fetchone()
            if row is None:
                continue  # removed later in the plan
            key = COLOR_SORT.get(value, NO_COLOR_SORT) if value is not None else NO_COLOR_SORT
            stale = any(self._one(f"SELECT COUNT(*) FROM main.'{t}' WHERE asset_id = ? AND {slot} IS NOT ?", (aid, key)) for t, slot in self.color_lists())
            if row[1] != value or self._one("SELECT color FROM db1.asset WHERE id = ?", (row[0],)) != value or stale:
                problems.append(tr("check.colorDiffers", song=self._song_label(aid)))
        return problems[:20]

    def set_cue(self, op: dict) -> None:
        """Set or remove one hot cue of a song (see setCue above): checked here, written into the file later."""
        aid = int(op["asset"])
        self.asset(aid)  # must be a song of the local Serato Library
        slot, value = op.get("slot"), op.get("value")
        if not isinstance(slot, int) or isinstance(slot, bool) or not 0 <= slot < filetags.CUE_SLOTS:
            raise ApplyError(tr("applyError.cueSlot", slot=slot))
        cue = clean_cue(value)
        if value is not None and cue is None:
            raise ApplyError(tr("applyError.cueInvalid", slot=slot + 1))
        key = (aid, slot)
        if key not in self.cue_was and "was" in op:
            self.cue_was[key] = file_cue(op["was"])
        self.cued[key] = cue

    def set_grid(self, op: dict) -> None:
        """Set a song's beatgrid (see setGrid above): checked here, written into the file later."""
        aid = int(op["asset"])
        self.asset(aid)  # must be a song of the local Serato Library
        grid, was = clean_grid(op.get("value")), clean_grid(op.get("was"))
        if grid is None or was is None:
            raise ApplyError(tr("applyError.gridInvalid", song=self._song_label(aid)))
        self.grid_was.setdefault(aid, was)
        if self._one("SELECT is_beatgrid_locked FROM main.asset WHERE id = ?", (aid,)):
            raise ApplyError(tr("applyError.gridLocked", song=self._song_label(aid)))
        self.gridded[aid] = grid

    def file_tags(self) -> list[dict]:
        """What to write into the music files of the songs whose genre, comment, color, hot cues or beatgrid the
        plan set: {asset, path, song, genre?, comments?, color?, cues?, cuesWas?, trackColor?, grid?, gridWas?}
        with the final values (color None: no color; cues: [{slot, cue}], cue None = removed; trackColor: starts
        a new cue block; grid: the markers, gridWas: what the file had)."""
        out: dict[int, dict] = {}
        for (aid, field), value in self.tagged.items():
            out.setdefault(aid, {})[field] = value
        for aid, value in self.colored.items():
            out.setdefault(aid, {})["color"] = value
        for (aid, slot), cue in sorted(self.cued.items()):
            if (aid, slot) in self.cue_was and filetags._same_cue(self.cue_was[(aid, slot)], cue):
                continue  # back to what the file has: nothing to write
            item = out.setdefault(aid, {})
            item.setdefault("cues", []).append({"slot": slot, "cue": cue})
            if (aid, slot) in self.cue_was:
                item.setdefault("cuesWas", []).append({"slot": slot, "cue": self.cue_was[(aid, slot)]})
            item["trackColor"] = self._one("SELECT color FROM main.asset WHERE id = ?", (aid,))
        for aid, grid in self.gridded.items():
            if filetags._same_grid(grid, self.grid_was[aid]):
                continue  # back to what the file has: nothing to write
            out.setdefault(aid, {}).update(grid=grid, gridWas=self.grid_was[aid])
        items = []
        for aid, fields in out.items():
            pid = self._one("SELECT portable_id FROM main.asset WHERE id = ? AND location_id = ?", (aid, LOCAL))
            if pid is not None:  # still in the library
                items.append({"asset": aid, "path": "/" + pid, "song": self._song_label(aid), **fields})
        return items

    def set_file_sizes(self, sizes: dict) -> None:
        """Songs whose file grew or shrank because its tag was rewritten: record the new size in both files."""
        for aid, size in sizes.items():
            rasset, _, _ = self.asset(int(aid))
            self.con.execute("UPDATE main.asset SET file_size = ? WHERE id = ?", (int(size), int(aid)))
            self.con.execute("UPDATE db1.asset SET file_size = ?, revision = ? WHERE id = ?", (int(size), self.rev, rasset))

    def run(self, op: dict) -> None:
        kind = op.get("type")
        if kind not in SUPPORTED:
            raise ApplyError(tr("applyError.unsupported", kind=kind))
        {
            "createCrate": self.create,
            "renameCrate": self.rename,
            "moveCrate": self.move,
            "deleteCrate": self.delete,
            "mergeCrate": self.merge,
            "add": self.add,
            "remove": self.remove,
            "relocate": self.relocate,
            "removeTrack": self.remove_track,
            "importTrack": self.import_track,
            "leaveLibrary": self.leave_library,
            "setTag": self.set_tag,
            "setColor": self.set_color,
            "setCue": self.set_cue,
            "setGrid": self.set_grid,
        }[kind](op)

    # -- verification --
    def actual_tree(self) -> dict[str, list[int]]:
        """Crate path -> sorted song ids, read from master exactly like the app reads it."""
        rows = self.con.execute(
            "SELECT id, parent_id, name FROM main.container WHERE space_id = ? AND type = 1 AND id NOT IN (SELECT container_id FROM main.smart_crate_rules)",
            (self.mspace,),
        ).fetchall()
        by_id = {r[0]: r for r in rows}

        def path(i: int) -> str:  # joined with U+0000 so a "/" inside a crate name cannot collide
            _, parent, name = by_id[i]
            return f"{path(parent)}\x00{name}" if parent in by_id else name

        out = {path(i): [] for i in by_id}
        for cid, aid in self.con.execute(
            "SELECT lc.container_id, ca.asset_id FROM main.container_asset ca JOIN main.location_container lc ON lc.id = ca.location_container_id"
        ):
            if cid in by_id:
                out[path(cid)].append(aid)
        return {k: sorted(set(v)) for k, v in out.items()}

    def _by_path(self, key: str) -> int | None:
        """Master id of the crate at this path (names joined with U+0000, like actual_tree); "" is the top level."""
        mid = self.mroot
        for name in key.split("\x00") if key else []:
            mid = self._one(
                "SELECT id FROM main.container WHERE parent_id = ? AND name = ? AND space_id = ? AND type = 1 AND id NOT IN (SELECT container_id FROM main.smart_crate_rules)",
                (mid, name, self.mspace),
            )
            if mid is None:
                return None
        return mid

    def order_problems(self, expected_order: dict[str, list[str]]) -> list[str]:
        """For each level the plan reordered: master lists the crates in the expected order, and root agrees."""
        problems = []
        for key, want in expected_order.items():
            label = key.replace("\x00", " / ") or tr("check.topLevel")
            mparent = self._by_path(key)
            if mparent is None:
                problems.append(tr("check.levelMissing", level=label))
                continue
            rows = self.con.execute(
                "SELECT c.id, c.name FROM main.container c WHERE c.parent_id = ? AND c.space_id = ? AND c.type = 1 "
                "AND c.id NOT IN (SELECT container_id FROM main.smart_crate_rules) ORDER BY c.list_order, c.id",
                (mparent, self.mspace),
            ).fetchall()
            if [r[1] for r in rows] != list(want):
                problems.append(tr("check.levelOrder", level=label))
                continue
            r_orders = [
                self._one("SELECT list_order FROM db1.container WHERE id = ?", (rid,))
                for mid, _ in rows
                if (rid := self._one("SELECT external_container_id FROM main.location_container WHERE container_id = ? AND location_id = ?", (mid, LOCAL))) is not None
            ]
            if any(b is None or a is None or b <= a for a, b in zip(r_orders, r_orders[1:])):
                problems.append(tr("check.levelRootOrder", level=label))
        return problems

    def mirror_problems(self) -> list[str]:
        """Master's view of the local drive must equal root.sqlite's."""
        problems = []
        rows = self.con.execute(
            "SELECT c.id, c.parent_id, c.name, lc.id, lc.external_container_id FROM main.container c "
            "LEFT JOIN main.location_container lc ON lc.container_id = c.id AND lc.location_id = ? "
            "WHERE c.space_id = ? AND c.type = 1",
            (LOCAL, self.mspace),
        ).fetchall()
        mapped = set()
        for mid, mparent, name, lc, rid in rows:
            if rid is None:
                continue  # crates that only hold songs from other drives
            mapped.add(rid)
            r = self.con.execute("SELECT parent_id, name, type, space_id FROM db1.container WHERE id = ?", (rid,)).fetchone()
            if not r:
                problems.append(tr("check.rootCrateMissing", mid=mid, rid=rid))
                continue
            if r[1] != name or r[2] != 1 or r[3] != self.rspace:
                problems.append(tr("check.crateNameDiffers", name=name))
            if mparent != self.mroot or r[0] != self.rroot:
                if self._one("SELECT external_container_id FROM main.location_container WHERE container_id = ? AND location_id = ?", (mparent, LOCAL)) != r[0]:
                    problems.append(tr("check.crateParentDiffers", name=name))
            m_set = {x[0] for x in self.con.execute("SELECT a.external_id FROM main.container_asset ca JOIN main.asset a ON a.id = ca.asset_id WHERE ca.location_container_id = ?", (lc,))}
            r_set = {x[0] for x in self.con.execute("SELECT sa.asset_id FROM db1.container_asset ca JOIN db1.space_asset sa ON sa.id = ca.space_asset_id WHERE ca.container_id = ?", (rid,))}
            if m_set != r_set:
                problems.append(tr("check.crateCountDiffers", name=name, m=len(m_set), r=len(r_set)))
            dangling = self._one(
                "SELECT COUNT(*) FROM main.container_asset ca WHERE ca.location_container_id = ? AND ca.external_container_asset_id NOT IN (SELECT id FROM db1.container_asset WHERE container_id = ?)",
                (lc, rid),
            )
            if dangling:
                problems.append(tr("check.crateRowsUnmatched", name=name, n=dangling))
        orphans = self._one(
            f"SELECT COUNT(*) FROM db1.container WHERE space_id = ? AND type = 1 AND id NOT IN ({','.join('?' * len(mapped)) or 'NULL'})",
            (self.rspace, *mapped),
        )
        if orphans:
            problems.append(tr("check.rootExtraCrates", n=orphans))
        m_assets = {r[0] for r in self.con.execute("SELECT external_id FROM main.asset WHERE location_id = ?", (LOCAL,))}
        r_assets = {r[0] for r in self.con.execute("SELECT id FROM db1.asset")}
        if m_assets != r_assets:
            problems.append(tr("check.songListsDiffer", m=len(m_assets - r_assets), r=len(r_assets - m_assets)))
        return problems[:20]


def apply_changes(lib_dir: Path, changes: list[dict], expected: dict[str, list[int]] | None, *, expected_order: dict[str, list[str]] | None = None, dry_run: bool = False, file_sizes: dict | None = None) -> dict:
    master, root = lib_dir / "master.sqlite", lib_dir / "root.sqlite"
    con = sqlite3.connect(master, isolation_level=None)
    try:
        con.execute("PRAGMA foreign_keys = ON")
        con.create_function("serato_str_norm", 1, serato_str_norm, deterministic=True)
        con.create_function("serato_raw_key_string_to_key_type", 1, serato_key_type, deterministic=True)
        con.execute("ATTACH DATABASE ? AS db1", (str(root),))
        versions = {schema: con.execute(f"PRAGMA {schema}.user_version").fetchone()[0] for schema in ("main", "db1")}
        if not set(versions.values()) <= KNOWN_SCHEMAS:
            raise ApplyError(
                tr(
                    "check.unknownVersion",
                    main=versions["main"],
                    root=versions["db1"],
                    known=", ".join(map(str, sorted(KNOWN_SCHEMAS))),
                )
            )
        con.execute("BEGIN IMMEDIATE")
        w = _Writer(con)
        before = {t: w._one(f"SELECT COUNT(*) FROM main.{t}") for t in NOTIFY_TABLES}
        history_before = w._one("SELECT COUNT(*) FROM main.history_entry")
        applied = 0
        for change in changes:
            for op in change.get("ops", []):
                try:
                    w.run(op)
                except ApplyError as e:
                    raise ApplyError(tr("applyError.actionError", action=op.get("text") or op.get("type"), error=e)) from None
                applied += 1
        if file_sizes:
            w.set_file_sizes(file_sizes)
        for t, n in before.items():  # UI notifications Serato would consume while running
            if n == 0:
                con.execute(f"DELETE FROM main.{t}")

        checks = []
        for schema in ("main", "db1"):
            res = con.execute(f"PRAGMA {schema}.integrity_check").fetchone()[0]
            if res != "ok":
                raise ApplyError(tr("check.integrityFailed", schema=schema, result=res))
        fk = con.execute("PRAGMA foreign_key_check").fetchall()
        if fk:
            raise ApplyError(tr("check.foreignKeys", rows=fk[:3]))
        checks.append(tr("check.integrityPassed"))
        if w._one("SELECT COUNT(*) FROM main.history_entry") != history_before:
            raise ApplyError(tr("check.historyChanged"))
        if w.removed:
            checks.append(trn(len(w.removed), "check.removedKeptHistory", history=history_before))
        problems = w.mirror_problems()
        if problems:
            raise ApplyError(tr("check.mirrorDiffers", problems=tr("sep.semicolon").join(problems)))
        checks.append(tr("check.mirrorPassed"))
        if w.tagged:
            problems = w.tag_problems()
            if problems:
                raise ApplyError(tr("check.tagsDiffer", problems=tr("sep.semicolon").join(problems)))
            checks.append(trn(len({aid for aid, _ in w.tagged}), "check.tagsPassed"))
        if w.colored:
            problems = w.color_problems()
            if problems:
                raise ApplyError(tr("check.colorsDiffer", problems=tr("sep.semicolon").join(problems)))
            checks.append(trn(len(w.colored), "check.colorsPassed"))
        if w.cued:
            checks.append(trn(len({aid for aid, _ in w.cued}), "check.cuesPassed"))
        if w.gridded:
            checks.append(trn(len(w.gridded), "check.gridsPassed"))
        if expected is not None:
            actual = w.actual_tree()
            # Songs the plan added are listed by their plan id ("imp-…"): use the id they got.
            want = {k: sorted({w.imported.get(x, x) if isinstance(x, str) else x for x in v}, key=lambda y: (isinstance(y, str), str(y) if isinstance(y, str) else y)) for k, v in expected.items()}
            show = lambda keys: [k.replace("\x00", " / ") for k in keys]
            missing = show(sorted(set(want) - set(actual)))
            extra = show(sorted(set(actual) - set(want)))
            wrong = show(sorted(k for k in set(want) & set(actual) if want[k] != actual[k]))
            if missing or extra or wrong:
                details = tr("sep.semicolon").join(
                    x
                    for x in (
                        tr("check.missing", names=missing[:5]) if missing else "",
                        tr("check.extra", names=extra[:5]) if extra else "",
                        tr("check.different", names=wrong[:5]) if wrong else "",
                    )
                    if x
                )
                raise ApplyError(
                    tr(
                        "check.cratesDiffer",
                        details=details,
                    )
                )
            checks.append(tr("check.cratesPassed", n=len(actual)))
        if expected_order:
            problems = w.order_problems(expected_order)
            if problems:
                raise ApplyError(tr("check.orderDiffers", problems=tr("sep.semicolon").join(problems)))
            checks.append(trn(len(expected_order), "check.orderPassed"))
        if dry_run:
            con.execute("ROLLBACK")
        else:
            con.execute("COMMIT")
            try:
                con.execute("PRAGMA main.wal_checkpoint(TRUNCATE)")  # leave the files as a cleanly closed Serato would
            except sqlite3.Error:
                pass  # committed all the same; Serato checkpoints the log itself when it opens the library
        if w.imported:
            checks.append(trn(len(w.imported), "check.imported"))
        return {"ok": True, "applied": applied, "checks": checks, "newIds": w.new_ids, "removed": w.removed, "imported": w.imported, "fileTags": w.file_tags(), "dryRun": dry_run}
    except Exception as e:
        if con.in_transaction:
            con.execute("ROLLBACK")
        if isinstance(e, sqlite3.Error):  # e.g. "database is locked" when Serato starts meanwhile: nothing was written
            raise ApplyError(tr("applyError.database", error=e)) from e
        raise
    finally:
        con.close()
