"""Which ffmpeg to use: the one chosen in Settings (settings.json "ffmpegPath"), else one found on its own.

The transcode check and the spectrum pictures (spectrum.py) and the titles of songs added to Serato
(fileinfo.py, through ffprobe next to it) use it. "Found on its own" means on PATH or in Homebrew's
bin folders: the Mac app is started by Finder with a short PATH that has neither. It is looked up
again on every use, so an ffmpeg installed while Cratify is open is found without restarting.

A chosen path must answer `-version` as ffmpeg. Homebrew links bin/ffmpeg to
Cellar/ffmpeg/<version>/bin/ffmpeg and the file dialog can return the Cellar path, which
`brew upgrade` removes, so such a path is saved as the link. If the chosen file disappears later, the
one found on its own is used and Settings says so.
"""

from __future__ import annotations

import os
import re
import shutil
import subprocess
from pathlib import Path

from .i18n import tr
from .settings import read_settings, update_settings

KEY = "ffmpegPath"
SEARCH_PATHS = ("/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg")
VERSION_RE = re.compile(r"ffmpeg version (\S+)")

_chosen: str | None = None
_versions: dict[tuple[str, float], str | None] = {}  # (real path, mtime) -> version (None: not ffmpeg)


def load(data_dir: Path) -> None:
    global _chosen
    value = read_settings(data_dir).get(KEY)
    _chosen = value if isinstance(value, str) and value else None


def runnable(path: str) -> bool:
    return os.path.isfile(path) and os.access(path, os.X_OK)


def found() -> str | None:
    """An ffmpeg found without being chosen: on PATH, else in Homebrew's bin folders."""
    return shutil.which("ffmpeg") or next((p for p in SEARCH_PATHS if runnable(p)), None)


def current() -> str | None:
    """The ffmpeg to use now (None: there is none)."""
    if _chosen and runnable(_chosen):
        return _chosen
    return found()


def version(path: str) -> str | None:
    """ffmpeg's version ("9.0.2"), or None when `path` is not an ffmpeg that runs."""
    try:
        real = os.path.realpath(path)
        key = (real, os.stat(real).st_mtime)
    except OSError:
        return None
    if key not in _versions:
        try:
            out = subprocess.run([path, "-hide_banner", "-version"], capture_output=True, text=True, timeout=10).stdout
        except (OSError, subprocess.TimeoutExpired, ValueError):
            return None  # not cached: it may work next time
        m = VERSION_RE.match(out)
        _versions[key] = m.group(1) if m else None
    return _versions[key]


def status() -> dict:
    path = current()
    chosen_ok = bool(_chosen) and path == _chosen
    return {
        "path": path,
        "version": version(path) if path else None,
        "source": ("chosen" if chosen_ok else "found") if path else None,
        "chosen": _chosen,
        "chosenMissing": bool(_chosen) and not chosen_ok,
    }


def stable(path: str) -> str:
    """A Homebrew Cellar path as the link to it in the prefix's bin folder, which survives upgrades."""
    m = re.fullmatch(r"(.+)/Cellar/[^/]+/[^/]+/bin/ffmpeg", path)
    if m:
        link = os.path.join(m.group(1), "bin", "ffmpeg")
        if os.path.realpath(link) == os.path.realpath(path):
            return link
    return path


def choose(data_dir: Path, path: str | None) -> None:
    """Use `path` from now on (None: go back to finding ffmpeg on its own). ValueError if it is not ffmpeg."""
    global _chosen
    if path is not None:
        path = os.path.expanduser(str(path).strip())
        if not os.path.isabs(path):
            raise ValueError(tr("ffmpeg.notFullPath", path=path))
        if not runnable(path):
            raise ValueError(tr("ffmpeg.notFound", path=path))
        if not version(path):
            raise ValueError(tr("ffmpeg.notFfmpeg", path=path))
        path = stable(path)
    update_settings(data_dir, **{KEY: path})
    _chosen = path


def ask() -> str | None:
    """Ask with the macOS file dialog (osascript, so no extra permission). None when cancelled."""
    prompt = tr("ffmpeg.choosePrompt")
    quoted = '"' + prompt.replace("\\", "\\\\").replace('"', '\\"') + '"'
    start = next((d for d in ("/opt/homebrew/bin", "/usr/local/bin") if os.path.isdir(d)), None)
    where = f' default location (POSIX file "{start}")' if start else ""
    script = f"POSIX path of (choose file with prompt {quoted}{where})"
    try:
        # "activate" brings the dialog in front of the app window.
        done = subprocess.run(["osascript", "-e", "activate", "-e", script], capture_output=True, text=True, timeout=900)
    except (OSError, subprocess.TimeoutExpired):
        return None
    path = done.stdout.strip()
    return path if done.returncode == 0 and path else None
