#!/usr/bin/env bash
# Runs a command inside an isolated, headless GNOME Shell Wayland session with private D-Bus,
# AT-SPI accessibility bus, and Mutter RemoteDesktop EIS enabled (no host desktop side effects).
#
# Usage:
#   tools/linux-test/wayland-session.sh <command> [args...]
set -euo pipefail

if [ "$#" -lt 1 ]; then
    echo "Usage: $0 <command> [args...]" >&2
    exit 2
fi

if [ -z "${CADENCE_WAYLAND_TEST_DIR:-}" ]; then
    # Keep runtime dir path short so Wayland's sun_path fits within 108 bytes.
    tmp_root=$(mktemp -d "${XDG_RUNTIME_DIR:-/tmp}/cadence-wl-XXXX")
    cleanup_outer() {
        fusermount3 -uz "$tmp_root/run/doc" 2>/dev/null || true
        rm -rf "$tmp_root"
    }
    trap cleanup_outer EXIT

    mkdir -p "$tmp_root/run" "$tmp_root/config/glib-2.0/settings" "$tmp_root/data"
    chmod 700 "$tmp_root/run"

    cat > "$tmp_root/config/glib-2.0/settings/keyfile" <<'EOF'
[org/gnome/shell]
welcome-dialog-last-shown-version='999'

[org/gnome/desktop/interface]
toolkit-accessibility=true
enable-hot-corners=false
enable-animations=false
EOF

    # Headless cloud runners (e.g. GitHub Actions ubuntu-24.04) lack GPU render nodes;
    # fall back to Mesa llvmpipe software rendering unless caller overrides it.
    sw_gl="${LIBGL_ALWAYS_SOFTWARE:-}"
    if [ -z "$sw_gl" ] && ! ls /dev/dri/renderD* >/dev/null 2>&1; then
        sw_gl=1
    fi

    extra_env=()
    if [ -n "${CARGO_TARGET_DIR:-}" ]; then
        extra_env+=("CARGO_TARGET_DIR=$CARGO_TARGET_DIR")
    fi

    exec env -i \
        HOME="$HOME" \
        PATH="$PATH" \
        USER="${USER:-$(id -un)}" \
        LANG="${LANG:-C.UTF-8}" \
        TERM="${TERM:-dumb}" \
        CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" \
        RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" \
        ${extra_env[@]+"${extra_env[@]}"} \
        XDG_RUNTIME_DIR="$tmp_root/run" \
        XDG_CONFIG_HOME="$tmp_root/config" \
        XDG_DATA_HOME="$tmp_root/data" \
        XDG_DATA_DIRS="${XDG_DATA_DIRS:-/usr/local/share:/usr/share}" \
        LIBGL_ALWAYS_SOFTWARE="${sw_gl:-0}" \
        NO_AT_BRIDGE=0 \
        GSETTINGS_BACKEND=keyfile \
        CADENCE_WAYLAND_TEST_DIR="$tmp_root" \
        dbus-run-session -- "$0" "$@"
fi

session_dir="$CADENCE_WAYLAND_TEST_DIR"
shell_log="$session_dir/gnome-shell.log"
pids=()

cleanup_inner() {
    for pid in "${pids[@]:-}"; do
        kill "$pid" 2>/dev/null || true
    done
    for pid in "${pids[@]:-}"; do
        wait "$pid" 2>/dev/null || true
    done
}
trap cleanup_inner EXIT

# Locate AT-SPI daemons across Debian/Ubuntu and Fedora libexec layouts.
find_daemon() {
    for candidate in "$@"; do
        if [ -x "$candidate" ]; then
            printf '%s\n' "$candidate"
            return 0
        fi
    done
    return 1
}

if launcher=$(find_daemon /usr/libexec/at-spi-bus-launcher /usr/lib/at-spi2-core/at-spi-bus-launcher); then
    "$launcher" --launch-immediately >/dev/null 2>&1 &
    pids+=("$!")
fi

compositor="mutter"
if command -v mutter >/dev/null 2>&1; then
    mutter --headless --wayland --no-x11 --virtual-monitor 1280x800 >"$shell_log" 2>&1 &
    shell_pid=$!
    pids+=("$shell_pid")
else
    compositor="gnome-shell"
    gnome-shell --headless --wayland --no-x11 --virtual-monitor 1280x800 >"$shell_log" 2>&1 &
    shell_pid=$!
    pids+=("$shell_pid")
fi

# Wait for the AT-SPI bus and explicitly enable accessibility status.
a11y_addr=""
for _ in $(seq 40); do
    if raw=$(gdbus call --session -d org.a11y.Bus -o /org/a11y/bus -m org.a11y.Bus.GetAddress 2>/dev/null); then
        a11y_addr=$(printf '%s' "$raw" | sed -n "s/.*'\(unix:[^']*\)'.*/\1/p")
        break
    fi
    sleep 0.15
done
gdbus call --session -d org.a11y.Bus -o /org/a11y/bus \
    -m org.freedesktop.DBus.Properties.Set org.a11y.Status IsEnabled '<true>' >/dev/null 2>&1 || true
gsettings set org.gnome.desktop.interface toolkit-accessibility true >/dev/null 2>&1 || true
if [ -n "$a11y_addr" ]; then
    export AT_SPI_BUS_ADDRESS="$a11y_addr"
fi

if registry=$(find_daemon /usr/libexec/at-spi2-registryd /usr/lib/at-spi2-core/at-spi2-registryd); then
    "$registry" >/dev/null 2>&1 &
    pids+=("$!")
fi

ready=0
for _ in $(seq 60); do
    if ! kill -0 "$shell_pid" 2>/dev/null; then
        echo "wayland-session: $compositor exited prematurely:" >&2
        tail -n 30 "$shell_log" >&2 || true
        exit 1
    fi
    if [ -S "$XDG_RUNTIME_DIR/wayland-0" ]; then
        if [ "$compositor" = "mutter" ]; then
            if gdbus introspect --session -d org.gnome.Mutter.RemoteDesktop \
                -o /org/gnome/Mutter/RemoteDesktop >/dev/null 2>&1; then
                ready=1
                break
            fi
        elif grep -q "GNOME Shell started" "$shell_log" 2>/dev/null && \
           gdbus call --session -d org.gnome.Shell -o /org/gnome/Shell \
             -m org.freedesktop.DBus.Properties.Get org.gnome.Shell OverviewActive >/dev/null 2>&1; then
            ready=1
            break
        fi
    fi
    sleep 0.25
done

if [ "$ready" -ne 1 ]; then
    echo "wayland-session: timed out waiting for headless $compositor:" >&2
    tail -n 30 "$shell_log" >&2 || true
    exit 1
fi

if [ "$compositor" = "gnome-shell" ]; then
    # Exit GNOME Overview (retrying past startup animation) so app windows receive focus.
    for _ in $(seq 12); do
        gdbus call --session -d org.gnome.Shell -o /org/gnome/Shell \
            -m org.freedesktop.DBus.Properties.Set org.gnome.Shell OverviewActive '<false>' >/dev/null 2>&1 || true
        overview=$(gdbus call --session -d org.gnome.Shell -o /org/gnome/Shell \
            -m org.freedesktop.DBus.Properties.Get org.gnome.Shell OverviewActive 2>/dev/null || true)
        if [[ "$overview" == *false* ]]; then
            break
        fi
        sleep 0.25
    done
fi

export WAYLAND_DISPLAY=wayland-0
export XDG_SESSION_TYPE=wayland
export GDK_BACKEND=wayland
export GTK_MODULES=gail:atk-bridge
export CADENCE_EXPERIMENTAL_INSERT=1
export CADENCE_LINUX_INPUT=mutter

"$@"
