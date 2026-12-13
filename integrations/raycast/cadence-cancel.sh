#!/usr/bin/env bash

# Required parameters:
# @raycast.schemaVersion 1
# @raycast.title Cancel Cadence Dictation
# @raycast.mode silent

# Optional parameters:
# @raycast.icon 🛑
# @raycast.packageName Cadence

# Documentation:
# @raycast.description Cancel active Cadence recording without pasting
# @raycast.author Cadence
# @raycast.authorURL https://github.com/happypeepo/Cadence

set -euo pipefail

find_cadence() {
  if command -v cadence-desktop >/dev/null 2>&1; then
    command -v cadence-desktop
    return 0
  fi
  for candidate in \
    "/Applications/Cadence.app/Contents/MacOS/cadence-desktop" \
    "$HOME/Applications/Cadence.app/Contents/MacOS/cadence-desktop" \
    "/opt/homebrew/bin/cadence-desktop" \
    "/usr/local/bin/cadence-desktop" \
    "$HOME/.local/bin/cadence-desktop" \
    "$HOME/.cargo/bin/cadence-desktop"; do
    if [ -x "$candidate" ]; then
      printf '%s\n' "$candidate"
      return 0
    fi
  done
  return 1
}

if ! CADENCE_BIN="$(find_cadence)"; then
  echo "cadence-desktop not found; install Cadence or add it to PATH" >&2
  exit 1
fi

"$CADENCE_BIN" --cancel
echo "Cancelled Cadence dictation"
