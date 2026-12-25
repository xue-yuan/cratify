#!/bin/bash
# Checks out Rune at the revision Cratify is built against into vendor/rune: a shallow clone
# without the demo media (about 400 MB). Does nothing when it is already there.
set -euo pipefail
REV=080b6271e3f0d3e15b2d7c0a718265217a6a8084
cd "$(dirname "$0")/.."
DIR=vendor/rune
if [ -d "$DIR/.git" ] && [ "$(git -C "$DIR" rev-parse HEAD)" = "$REV" ]; then
  exit 0
fi
rm -rf "$DIR"
mkdir -p vendor
git init -q "$DIR"
git -C "$DIR" remote add origin https://github.com/anomalyco/rune
git -C "$DIR" config core.sparseCheckout true
git -C "$DIR" sparse-checkout set --no-cone '/*' '!/demo/' '!/site/' '!/www/'
git -C "$DIR" fetch -q --depth 1 origin "$REV"
git -C "$DIR" checkout -q FETCH_HEAD
