#!/bin/sh
# Builds what the app bundle takes in: the web client (served by the
# daemon from Contents/Resources/web) and the `tasklings` binary (Tauri
# wants the target triple in its name). Run by
# `cargo tauri build --config tauri.bundle.json`, from this directory.
set -eu
cd "$(dirname "$0")"
(cd ../../web && npm run --silent build)
cargo build --release -p tasklings
triple=$(rustc -vV | sed -n 's/^host: //p')
mkdir -p binaries
cp "${CARGO_TARGET_DIR:-../../target}/release/tasklings" "binaries/tasklings-$triple"
