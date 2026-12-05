#!/bin/sh
# Removes the user LaunchAgents. Pass --all to also delete state and logs.
set -eu
AWAKE="$(command -v awake || echo "$HOME/.cargo/bin/awake")"
"$AWAKE" stop || true
"$AWAKE" unsetup
if [ "${1:-}" = "--all" ]; then
  rm -rf "$HOME/Library/Application Support/awake" "$HOME/Library/Logs/awake"
  echo "state and logs removed"
fi
