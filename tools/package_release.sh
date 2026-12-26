#!/bin/sh
# Build Cratify.app and package it for a GitHub release:
#   dist/Cratify-<version>-mac-<arch>.zip   the app (ditto keeps the code signature and attributes)
#   dist/release-notes.md                   this version's section of CHANGELOG.md
# It builds only committed code, so the zip is exactly what the tag will point to, and prints the
# commands that tag and publish it; it publishes nothing itself.
#
#   sh tools/package_release.sh
set -eu
cd "$(dirname "$0")/.."

fail() {
  echo "$1" >&2
  exit 1
}

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' src-rune/Cargo.toml | head -n 1)
lock_version=$(awk '/^name = "cratify"$/ { getline; gsub(/^version = "|"$/, ""); print; exit }' src-rune/Cargo.lock)
[ -n "$version" ] || fail "No version in src-rune/Cargo.toml."
[ "$version" = "$lock_version" ] ||
  fail "src-rune/Cargo.lock still says $lock_version: run \`cargo test --release\` in src-rune (it updates the lock file), then commit it."

if git rev-parse -q --verify "refs/tags/v$version" >/dev/null; then
  fail "Tag v$version already exists: this version was released. Set a new version in src-rune/Cargo.toml."
fi

mkdir -p dist
notes=dist/release-notes.md
sh tools/release_notes.sh "$version" > "$notes"  # refuses missing or empty notes

if [ -n "$(git status --porcelain)" ]; then
  git status --short >&2
  fail "Uncommitted changes (above): commit the version and the release notes first, so the build matches the tag."
fi

cargo test --quiet --release --manifest-path src-rune/Cargo.toml  # includes the translation check
sh src-rune/scripts/bundle.sh

app=src-rune/target/Cratify.app
zip="dist/Cratify-$version-mac-$(uname -m).zip"
rm -f "$zip"
ditto -c -k --sequesterRsrc --keepParent "$app" "$zip"

branch=$(git rev-parse --abbrev-ref HEAD)
echo
echo "Built $(git rev-parse --short HEAD) on $branch."
shasum -a 256 "$zip"
echo
echo "Test the zip, then publish:"
echo "  git tag -a v$version -m \"Cratify $version\""
echo "  git push origin $branch v$version"
echo "  gh release create v$version \"$zip\" --verify-tag --title \"Cratify $version\" --notes-file $notes"
