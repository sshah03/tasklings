#!/bin/sh
# Builds the app for other people to download: target/download/Tasklings-<version>-<arch>.zip.
# Apart from the everyday bundle, so its flags don't rebuild that one:
# paths the compiler writes into the binaries start with ~ instead of this
# Mac's home folder. Stops if one is left, or if the signature doesn't hold
# (macOS calls a downloaded app with a broken one damaged).
set -eu
cd "$(dirname "$0")"
root=$(cd ../.. && pwd)
export CARGO_TARGET_DIR="$root/target/download"
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=~"
export TASKLINGS_FOR_DOWNLOAD=1
cargo tauri build --config tauri.bundle.json

app="$CARGO_TARGET_DIR/release/bundle/macos/Tasklings.app"
codesign --verify --deep --strict "$app"
if grep -rlaF "$HOME" "$app"; then
  echo "release.sh: the files above name this Mac's home folder" >&2
  exit 1
fi
version=$(plutil -extract CFBundleShortVersionString raw "$app/Contents/Info.plist")
zip="$CARGO_TARGET_DIR/Tasklings-$version-$(uname -m).zip"
rm -f "$zip"
ditto -c -k --keepParent "$app" "$zip"
echo "$zip"
