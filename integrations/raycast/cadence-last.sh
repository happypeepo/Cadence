#!/usr/bin/env bash

# Required parameters:
# @raycast.schemaVersion 1
# @raycast.title Copy Last Cadence Dictation
# @raycast.mode silent

# Optional parameters:
# @raycast.icon 📋
# @raycast.packageName Cadence

# Documentation:
# @raycast.description Fetch the most recent Cadence transcript and copy it to the clipboard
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

LAST_TEXT="$("$CADENCE_BIN" --last)"
if [ -z "$LAST_TEXT" ]; then
  echo "No recent Cadence dictation found"
  exit 0
fi

if command -v pbcopy >/dev/null 2>&1; then
  printf '%s' "$LAST_TEXT" | pbcopy
fi

echo "Copied: $LAST_TEXT"
