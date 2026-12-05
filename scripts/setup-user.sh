#!/bin/sh
# Installs awake into ~/.cargo/bin and loads the user LaunchAgents
# (B orphan watchdog; menu bar login item with --login).
set -eu
cd "$(dirname "$0")/.."
cargo install --path crates/awake --locked --force
exec "$HOME/.cargo/bin/awake" setup "$@"
