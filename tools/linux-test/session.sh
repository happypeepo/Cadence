#!/bin/bash
# Starts the virtual desktop, then runs the given command in it.
set -e
export XDG_RUNTIME_DIR=/tmp/run-$UID XDG_SESSION_TYPE=x11 GTK_MODULES=gail:atk-bridge
mkdir -pm 700 "$XDG_RUNTIME_DIR"
Xvfb "$DISPLAY" -screen 0 1280x900x24 -nolisten tcp >/tmp/xvfb.log 2>&1 &
until xdpyinfo >/dev/null 2>&1; do sleep 0.1; done
eval "$(dbus-launch --sh-syntax)"
gsettings set org.gnome.desktop.interface toolkit-accessibility true
openbox >/tmp/openbox.log 2>&1 &
# What plays into "mic" is what the default microphone hears.
pulseaudio --start --exit-idle-time=-1
pactl load-module module-null-sink sink_name=mic >/dev/null
pactl set-default-source mic.monitor
exec "$@"
