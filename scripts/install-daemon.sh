#!/bin/sh
# Builds awake + awaked (release) and installs the root daemon for the invoking user.
# Asks for your sudo password once.
set -eu
cd "$(dirname "$0")/.."
cargo build --release
sudo ./target/release/awake daemon install --uid "$(id -u)"
./target/release/awake doctor || true
