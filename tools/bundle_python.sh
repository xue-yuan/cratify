#!/bin/sh
# Copy a Python runtime into a folder for the Mac app to bundle (Contents/Resources/python), so users
# do not need to install Python themselves. `pnpm app:build` (src-rune/scripts/bundle.sh) runs it first.
#
#   sh tools/bundle_python.sh [folder]     default: src-rune/python
#
# The runtime is the uv-managed interpreter (python-build-standalone, which can be moved anywhere)
# for this Mac's architecture. Parts the server never uses (pip, Tk, IDLE, headers…) are left out.
set -eu
cd "$(dirname "$0")/.."

python=$(uv python find --no-project --managed-python ">=3.12")
root=$(cd "$(dirname "$(realpath "$python")")/.." && pwd -P)
version=$("$python" -c 'import sys; print(f"{sys.version_info[0]}.{sys.version_info[1]}")')
dest=${1:-src-rune/python}

# Empty it but keep .gitkeep: the folder is a resource the app build always needs (a build that
# skips this script gets an empty folder and falls back to uv).
mkdir -p "$dest"
find "$dest" -mindepth 1 -maxdepth 1 ! -name .gitkeep -exec rm -rf {} +
mkdir -p "$dest/bin"
rsync -a \
  --exclude "/bin/" \
  --exclude "/.gitkeep" \
  --exclude "/include/" \
  --exclude "/share/" \
  --exclude "/lib/pkgconfig/" \
  --exclude "/lib/tcl*" --exclude "/lib/tk*" --exclude "/lib/itcl*" --exclude "/lib/thread*" \
  --exclude "/lib/libtcl*" --exclude "/lib/libtk*" --exclude "/lib/libpython*" \
  --exclude "/lib/python$version/site-packages/*" \
  --exclude "/lib/python$version/config-*" \
  --exclude "/lib/python$version/idlelib/" \
  --exclude "/lib/python$version/tkinter/" \
  --exclude "/lib/python$version/turtledemo/" \
  --exclude "/lib/python$version/ensurepip/" \
  --exclude "/lib/python$version/test/" \
  --exclude "/lib/python$version/lib-dynload/_tkinter*" \
  "$root/" "$dest/"
cp "$root/bin/python$version" "$dest/bin/python3" # one real file: links would be copied twice into the app
# Without its local symbols (~1.4 MB); stripping breaks the signature, so it is signed again (ad hoc).
strip -x "$dest/bin/python3"
codesign --force --sign - "$dest/bin/python3"

# The server must run on it (standard library only).
"$dest/bin/python3" -E -s -B -c 'import json, sqlite3, http.server, subprocess, wave, unicodedata' >/dev/null
echo "Bundled Python $version ($(du -sh "$dest" | cut -f1)) from $root"
