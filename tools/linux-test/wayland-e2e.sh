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

dump_diag() {
    echo "wayland-e2e diag: gtk_alive=$(kill -0 "$gtk_pid" 2>/dev/null && echo yes || echo no)" >&2
    echo "wayland-e2e diag: overview=$(gdbus call --session -d org.gnome.Shell -o /org/gnome/Shell -m org.freedesktop.DBus.Properties.Get org.gnome.Shell OverviewActive 2>&1 || true)" >&2
    echo "wayland-e2e diag: a11y_enabled=$(gdbus call --session -d org.a11y.Bus -o /org/a11y/bus -m org.freedesktop.DBus.Properties.Get org.a11y.Status IsEnabled 2>&1 || true)" >&2
    if [ -n "${AT_SPI_BUS_ADDRESS:-}" ]; then
        echo "wayland-e2e diag: a11y_apps=$(DBUS_SESSION_BUS_ADDRESS="$AT_SPI_BUS_ADDRESS" gdbus call --session -d org.a11y.atspi.Registry -o /org/a11y/atspi/accessible/root -m org.a11y.atspi.Accessible.GetChildren 2>&1 || true)" >&2
    fi
    if [ -f "${CADENCE_WAYLAND_TEST_DIR:-}/gnome-shell.log" ]; then
        echo "wayland-e2e diag: gnome-shell.log tail:" >&2
        tail -n 20 "$CADENCE_WAYLAND_TEST_DIR/gnome-shell.log" >&2 || true
    fi
}

if ! "$insert_bin" "$expected"; then
    dump_diag
    exit 1
fi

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
