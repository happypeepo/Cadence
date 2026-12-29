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
win.maximize()
entry = Gtk.Entry()
entry.set_hexpand(True)
entry.set_vexpand(True)
win.add(entry)
win.show_all()
win.present()
entry.grab_focus()

def focus_via_mutter():
    win.present()
    entry.grab_focus()
    try:
        import time
        from gi.repository import Gio
        bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
        # Dismiss GNOME Shell Overview after startup finishes so the GTK window can take focus.
        for _ in range(10):
            bus.call_sync(
                "org.gnome.Shell",
                "/org/gnome/Shell",
                "org.freedesktop.DBus.Properties",
                "Set",
                GLib.Variant("(ssv)", ("org.gnome.Shell", "OverviewActive", GLib.Variant("b", False))),
                None, Gio.DBusCallFlags.NONE, 2000, None,
            )
            (ov,) = bus.call_sync(
                "org.gnome.Shell",
                "/org/gnome/Shell",
                "org.freedesktop.DBus.Properties",
                "Get",
                GLib.Variant("(ss)", ("org.gnome.Shell", "OverviewActive")),
                None, Gio.DBusCallFlags.NONE, 2000, None,
            ).unpack()
            if not ov:
                break
            time.sleep(0.15)
        (session_path,) = bus.call_sync(
            "org.gnome.Mutter.RemoteDesktop",
            "/org/gnome/Mutter/RemoteDesktop",
            "org.gnome.Mutter.RemoteDesktop",
            "CreateSession",
            None, None, Gio.DBusCallFlags.NONE, 2000, None,
        ).unpack()
        bus.call_sync(
            "org.gnome.Mutter.RemoteDesktop",
            session_path,
            "org.gnome.Mutter.RemoteDesktop.Session",
            "Start",
            None, None, Gio.DBusCallFlags.NONE, 2000, None,
        )
        # Send Escape (KEY_ESC = 1) in case Overview or a shell popup still holds input grab.
        for pressed in (True, False):
            bus.call_sync(
                "org.gnome.Mutter.RemoteDesktop",
                session_path,
                "org.gnome.Mutter.RemoteDesktop.Session",
                "NotifyKeyboardKeycode",
                GLib.Variant("(ub)", (1, pressed)),
                None, Gio.DBusCallFlags.NONE, 2000, None,
            )
        time.sleep(0.15)
        # Clamp pointer to (0, 0) then move to (640, 400) (center of 1280x800, away from top-left Activities).
        for dx, dy in ((-2000.0, -2000.0), (640.0, 400.0)):
            bus.call_sync(
                "org.gnome.Mutter.RemoteDesktop",
                session_path,
                "org.gnome.Mutter.RemoteDesktop.Session",
                "NotifyPointerMotionRelative",
                GLib.Variant("(dd)", (dx, dy)),
                None, Gio.DBusCallFlags.NONE, 2000, None,
            )
        # BTN_LEFT (0x110 = 272) clicks the maximized Gtk.Entry to activate and focus it.
        for pressed in (True, False):
            bus.call_sync(
                "org.gnome.Mutter.RemoteDesktop",
                session_path,
                "org.gnome.Mutter.RemoteDesktop.Session",
                "NotifyPointerButton",
                GLib.Variant("(ib)", (272, pressed)),
                None, Gio.DBusCallFlags.NONE, 2000, None,
            )
        bus.call_sync(
            "org.gnome.Mutter.RemoteDesktop",
            session_path,
            "org.gnome.Mutter.RemoteDesktop.Session",
            "Stop",
            None, None, Gio.DBusCallFlags.NONE, 2000, None,
        )
    except Exception as exc:
        print(f"wayland-e2e: mutter focus click warning: {exc}", file=sys.stderr)
    return False

GLib.timeout_add(600, focus_via_mutter)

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

# Let GTK map and focus_via_mutter dismiss Overview and click the entry.
sleep 1.8

dump_diag() {
    echo "wayland-e2e diag: gtk_alive=$(kill -0 "$gtk_pid" 2>/dev/null && echo yes || echo no)" >&2
    echo "wayland-e2e diag: overview=$(gdbus call --session -d org.gnome.Shell -o /org/gnome/Shell -m org.freedesktop.DBus.Properties.Get org.gnome.Shell OverviewActive 2>&1 || true)" >&2
    echo "wayland-e2e diag: a11y_enabled=$(gdbus call --session -d org.a11y.Bus -o /org/a11y/bus -m org.freedesktop.DBus.Properties.Get org.a11y.Status IsEnabled 2>&1 || true)" >&2
    echo "wayland-e2e diag: a11y_addr=${AT_SPI_BUS_ADDRESS:-unset}" >&2
    if [ -n "${AT_SPI_BUS_ADDRESS:-}" ]; then
        python3 - <<'PY' >&2 || true
import os
from gi.repository import Gio, GLib
bus = Gio.DBusConnection.new_for_address_sync(
    os.environ["AT_SPI_BUS_ADDRESS"],
    Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
    None, None,
)
def call(dest, path, iface, method):
    return bus.call_sync(dest, path, iface, method, None, None, Gio.DBusCallFlags.NONE, 500, None).unpack()
def prop(dest, path, iface, name):
    return bus.call_sync(dest, path, "org.freedesktop.DBus.Properties", "Get", GLib.Variant("(ss)", (iface, name)), None, Gio.DBusCallFlags.NONE, 500, None).unpack()[0]
apps = call("org.a11y.atspi.Registry", "/org/a11y/atspi/accessible/root", "org.a11y.atspi.Accessible", "GetChildren")[0]
for a_bus, a_path in apps:
    try:
        aname = prop(a_bus, a_path, "org.a11y.atspi.Accessible", "Name")
        wins = call(a_bus, a_path, "org.a11y.atspi.Accessible", "GetChildren")[0]
        print(f"  app {a_bus} name={aname!r} wins={len(wins)}")
        for w_bus, w_path in wins:
            wname = prop(w_bus, w_path, "org.a11y.atspi.Accessible", "Name")
            wrole = call(w_bus, w_path, "org.a11y.atspi.Accessible", "GetRoleName")[0]
            wstate = call(w_bus, w_path, "org.a11y.atspi.Accessible", "GetState")[0]
            kids = call(w_bus, w_path, "org.a11y.atspi.Accessible", "GetChildren")[0]
            print(f"    win {w_bus}:{w_path} name={wname!r} role={wrole!r} state={wstate} kids={len(kids)}")
            for k_bus, k_path in kids[:8]:
                krole = call(k_bus, k_path, "org.a11y.atspi.Accessible", "GetRoleName")[0]
                kstate = call(k_bus, k_path, "org.a11y.atspi.Accessible", "GetState")[0]
                print(f"      kid {k_bus}:{k_path} role={krole!r} state={kstate}")
    except Exception as exc:
        print(f"  app {a_bus} err={exc}")
PY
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
