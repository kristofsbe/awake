#!/bin/sh
# Stops and removes the root daemon. Clears SleepDisabled only if awake set it.
set -eu
cd "$(dirname "$0")/.."
BIN=./target/release/awake
[ -x "$BIN" ] || cargo build --release
sudo "$BIN" daemon uninstall
