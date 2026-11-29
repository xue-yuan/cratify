#!/bin/sh
# The release notes of a version: its "## <version>" section of CHANGELOG.md, up to the next "## ".
# Refuses a section that is missing or only a heading.
#
#   sh tools/release_notes.sh 0.1.2              print them
#   sh tools/release_notes.sh 0.1.2 --publish    replace the notes of GitHub release v0.1.2 with them
set -eu
cd "$(dirname "$0")/.."

version=${1:?usage: sh tools/release_notes.sh <version> [--publish]}
notes=$(awk -v head="## $version" '/^## / { on = (index($0, head) == 1) } on' CHANGELOG.md)
if ! printf '%s\n' "$notes" | grep -v -e '^## ' -e '^[[:space:]]*$' | grep -q .; then
  echo "CHANGELOG.md has no release notes under \"## $version\": write them first." >&2
  exit 1
fi

if [ "${2:-}" = --publish ]; then
  printf '%s\n' "$notes" | gh release edit "v$version" --notes-file -
  echo "Replaced the notes of release v$version on GitHub."
else
  printf '%s\n' "$notes"
fi
