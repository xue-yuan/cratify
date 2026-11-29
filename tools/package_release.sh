#!/bin/sh
# Build Cratify.app and package it for a GitHub release:
#   dist/Cratify-<version>-mac-<arch>.zip   the app (ditto keeps the code signature and attributes)
#   dist/release-notes.md                   this version's section of CHANGELOG.md
# It builds only committed code, so the zip is exactly what the tag will point to, and prints the
# commands that tag and publish it; it publishes nothing itself.
#
#   pnpm app:release
set -eu
cd "$(dirname "$0")/.."

fail() {
  echo "$1" >&2
  exit 1
}

version=$(node -p "require('./package.json').version")
cargo_version=$(sed -n 's/^version = "\(.*\)"$/\1/p' src-tauri/Cargo.toml | head -n 1)
lock_version=$(awk '/^name = "cratify"$/ { getline; gsub(/^version = "|"$/, ""); print; exit }' src-tauri/Cargo.lock)
[ "$version" = "$cargo_version" ] ||
  fail "package.json is $version but src-tauri/Cargo.toml is $cargo_version: set both to the same version."
[ "$version" = "$lock_version" ] ||
  fail "src-tauri/Cargo.lock still says $lock_version: run \`pnpm test\` (it updates the lock file), then commit it."

if git rev-parse -q --verify "refs/tags/v$version" >/dev/null; then
  fail "Tag v$version already exists: this version was released. Set a new version in package.json and src-tauri/Cargo.toml."
fi

mkdir -p dist
notes=dist/release-notes.md
sh tools/release_notes.sh "$version" > "$notes"  # refuses missing or empty notes

if [ -n "$(git status --porcelain)" ]; then
  git status --short >&2
  fail "Uncommitted changes (above): commit the version and the release notes first, so the build matches the tag."
fi

pnpm test  # includes the translation check
pnpm app:build

app=src-tauri/target/release/bundle/macos/Cratify.app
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
