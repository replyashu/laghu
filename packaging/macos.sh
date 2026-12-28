#!/bin/sh
# Builds FerroStudio.app into dist/. Needs Rust 1.95 or newer and Xcode's command-line tools.
set -eu
cd "$(dirname "$0")/.."
# Cargo's working files take about a gigabyte, so they go to a temporary folder that is removed at the end, also after an error.
CARGO_TARGET_DIR=$(mktemp -d "${TMPDIR:-/tmp}/ferrostudio-build.XXXXXX")
export CARGO_TARGET_DIR
trap 'rm -rf "$CARGO_TARGET_DIR"' EXIT
trap 'exit 1' HUP INT TERM
cargo build --release --locked
app=dist/FerroStudio.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$CARGO_TARGET_DIR/release/ferrostudio" "$app/Contents/MacOS/"
cp packaging/icon.icns "$app/Contents/Resources/"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>FerroStudio</string>
<key>CFBundleIdentifier</key><string>dev.ferrostudio.app</string>
<key>CFBundleExecutable</key><string>ferrostudio</string>
<key>CFBundleIconFile</key><string>icon</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$version</string>
<key>LSMinimumSystemVersion</key><string>11.0</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
EOF
# A local signature. Sharing the app with other people needs an Apple developer certificate.
codesign --force --sign - "$app"
du -sh "$app"
