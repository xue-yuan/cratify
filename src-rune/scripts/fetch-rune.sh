#!/bin/bash
# Checks out Rune at the revision Cratify is built against into vendor/rune: a shallow clone
# without the demo media (about 400 MB), then applies Cratify's patches (patches/rune/*.patch).
# Does nothing when both are already there.
set -euo pipefail
REV=080b6271e3f0d3e15b2d7c0a718265217a6a8084
cd "$(dirname "$0")/.."
DIR=vendor/rune
if ! { [ -d "$DIR/.git" ] && [ "$(git -C "$DIR" rev-parse HEAD)" = "$REV" ]; }; then
  rm -rf "$DIR"
  mkdir -p vendor
  git init -q "$DIR"
  git -C "$DIR" remote add origin https://github.com/anomalyco/rune
  git -C "$DIR" config core.sparseCheckout true
  git -C "$DIR" sparse-checkout set --no-cone '/*' '!/demo/' '!/site/' '!/www/'
  git -C "$DIR" fetch -q --depth 1 origin "$REV"
  git -C "$DIR" checkout -q FETCH_HEAD
fi

# Each patch once: skipped when it is already applied (it reverses cleanly).
for patch in patches/rune/*.patch; do
  [ -e "$patch" ] || continue
  if git -C "$DIR" apply --reverse --check "../../$patch" 2>/dev/null; then
    continue
  fi
  git -C "$DIR" apply "../../$patch"
  echo "applied $patch"
done
