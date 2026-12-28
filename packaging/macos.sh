#!/bin/sh
# Builds Laghu.app into dist/. Needs Rust 1.95 or newer and Xcode's command-line tools.
set -eu
cd "$(dirname "$0")/.."
# Cargo's working files take about a gigabyte, so they go to a temporary folder that is removed at the end, also after an error.
CARGO_TARGET_DIR=$(mktemp -d "${TMPDIR:-/tmp}/laghu-build.XXXXXX")
export CARGO_TARGET_DIR
trap 'rm -rf "$CARGO_TARGET_DIR"' EXIT
trap 'exit 1' HUP INT TERM
# Error messages in the program name source files. These flags keep the user name and folders of this computer out of them.
# The most exact folder comes last, because the last match counts. The odd separator allows spaces in paths.
sep=$(printf '\037')
flags=""
add() { [ -z "$1" ] || flags="${flags:+$flags$sep}--remap-path-prefix=$1=$2"; }
add "$HOME" /home
add "${RUSTUP_HOME:-$HOME/.rustup}" /rustup
add "${CARGO_HOME:-$HOME/.cargo}" /cargo
add "$PWD" /laghu
add "$CARGO_TARGET_DIR" /build
add "$(cd "$CARGO_TARGET_DIR" && pwd -P)" /build
export CARGO_ENCODED_RUSTFLAGS="$flags"
cargo build --release --locked
if strings "$CARGO_TARGET_DIR/release/laghu" | grep -F -q -e "$HOME" -e "/Users/$(id -un)"; then echo "The program still contains a path of this computer." >&2; exit 1; fi
app=dist/Laghu.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$CARGO_TARGET_DIR/release/laghu" "$app/Contents/MacOS/"
cp packaging/icon.icns LICENSE NOTICE THIRD_PARTY_NOTICES "$app/Contents/Resources/"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
# macOS wants plain numbers here.
version=${version%%-*}
cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>Laghu</string>
<key>CFBundleIdentifier</key><string>dev.laghu.app</string>
<key>CFBundleExecutable</key><string>laghu</string>
<key>CFBundleIconFile</key><string>icon</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$version</string>
<key>LSMinimumSystemVersion</key><string>11.0</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSHumanReadableCopyright</key><string>Copyright 2026 Ashutosh. Apache License 2.0.</string>
</dict></plist>
EOF
# A local signature. Sharing the app with other people needs an Apple developer certificate.
codesign --force --sign - "$app"
du -sh "$app"
