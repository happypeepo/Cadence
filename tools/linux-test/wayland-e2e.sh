#!/usr/bin/env bash
# End-to-end Linux Wayland insertion smoke check inside a throwaway headless GNOME Shell.
# Launches a focused GTK3 entry, invokes Cadence's `insert_linux` example (AT-SPI + libei Mutter
# fallback), and asserts the entry received the exact expected string.
set -euo pipefail

script_dir=$(cd "$(dirname "$0")" && pwd)
repo_root=$(cd "$script_dir/../.." && pwd)
expected="${1:-Hello from Cadence Wayland}"
target_dir="${CARGO_TARGET_DIR:-$repo_root/target}"
insert_bin="$target_dir/debug/examples/insert_linux"

if [ ! -x "$insert_bin" ]; then
    cargo build --locked --manifest-path "$repo_root/Cargo.toml" \
        -p cadence-desktop --example insert_linux
fi

if [ -z "${CADENCE_WAYLAND_TEST_DIR:-}" ]; then
    exec "$script_dir/wayland-session.sh" "$0" "$expected"
fi

export CADENCE_EXPERIMENTAL_INSERT=1
export CADENCE_LINUX_INPUT=mutter

out_file=$(mktemp "${XDG_RUNTIME_DIR:-/tmp}/cadence-e2e-out-XXXX")
trap 'rm -f "$out_file"' EXIT

python3 - "$out_file" <<'PY' &
import sys
import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk, GLib

out_path = sys.argv[1]
win = Gtk.Window(title="Cadence Wayland E2E Target")
win.set_default_size(480, 120)
entry = Gtk.Entry()
win.add(entry)
win.show_all()
win.present()
entry.grab_focus()

def poll_and_save():
    text = entry.get_text()
    if text:
        with open(out_path, "w", encoding="utf-8") as f:
            f.write(text)
    return True

GLib.timeout_add(100, poll_and_save)
GLib.timeout_add_seconds(60, Gtk.main_quit)
Gtk.main()
PY
gtk_pid=$!
trap 'kill "$gtk_pid" 2>/dev/null || true; rm -f "$out_file"' EXIT

# Let GTK map and focus the entry window.
sleep 1.2

"$insert_bin" "$expected"

received=""
for _ in $(seq 30); do
    if [ -s "$out_file" ]; then
        received=$(cat "$out_file")
        if [ "$received" = "$expected" ]; then
            echo "wayland-e2e PASS: received '$received'"
            exit 0
        fi
    fi
    sleep 0.1
done

echo "wayland-e2e FAIL: expected '$expected', got '$received'" >&2
exit 1
