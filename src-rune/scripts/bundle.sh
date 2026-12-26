#!/bin/sh
# Builds src-rune/target/Cratify.app: the Rune app with the Python server and a Python runtime inside,
# (Contents/Resources/server, Contents/Resources/python), ad-hoc signed.
# Run from anywhere: sh src-rune/scripts/bundle.sh
set -eu
here=$(cd "$(dirname "$0")/.." && pwd -P)
repo=$(cd "$here/.." && pwd -P)
cd "$here"

version=$(sed -n 's/^ *"version": *"\([^"]*\)".*/\1/p' "$repo/package.json" | head -1)
[ -n "$version" ] || { echo "no version in package.json" >&2; exit 1; }

[ -d "$here/vendor/rune" ] || { echo "Rune is missing: run sh src-rune/scripts/fetch-rune.sh first" >&2; exit 1; }

# The Python runtime the server runs on (uv's managed Python, trimmed), staged in src-rune/python.
sh "$repo/tools/bundle_python.sh" "$here/python"

cargo build --profile dist --no-default-features

app="$here/target/Cratify.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources/server/serato_crates"
cp target/dist/cratify "$app/Contents/MacOS/cratify"
cp "$here/assets/icon.icns" "$app/Contents/Resources/icon.icns"
cp "$repo/app.py" "$repo/package.json" "$app/Contents/Resources/server/"
cp "$repo"/serato_crates/*.py "$app/Contents/Resources/server/serato_crates/"
# Of static/, the server only reads the translations (the web page there is not used by the app).
rsync -a --exclude ".DS_Store" "$repo/static/locales/" "$app/Contents/Resources/server/static/locales/"
rsync -a --exclude ".gitkeep" "$here/python/" "$app/Contents/Resources/python/"

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Cratify</string>
  <key>CFBundleDisplayName</key><string>Cratify</string>
  <key>CFBundleIdentifier</key><string>dev.xueyuan.cratify</string>
  <key>CFBundleExecutable</key><string>cratify</string>
  <key>CFBundleIconFile</key><string>icon.icns</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>14.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.music</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSHumanReadableCopyright</key><string>MIT License</string>
</dict>
</plist>
PLIST

codesign --force --deep --sign - "$app" >/dev/null
echo "built $app ($version)"
