#!/bin/bash
# usage: scripts/headless.sh SECONDS scripts/kwin.sh command...
# Runs a command under a KWin of its own, on Wayland without a screen, for tests of what only
# KDE's window manager does. Inside headless.sh, so this KWin is on that script's bus and never
# the desktop's.
export XDG_RUNTIME_DIR=$(mktemp -d "${TMPDIR:-/tmp}/r3dbrowser-kwin.XXXXXX")
trap 'kill $kwin 2> /dev/null; rm -rf "$XDG_RUNTIME_DIR"' EXIT
KWIN_COMPOSE=Q kwin_wayland --virtual --no-lockscreen --no-global-shortcuts --socket wayland-test > /dev/null 2>&1 &
kwin=$!
for _ in $(seq 50); do [ -S "$XDG_RUNTIME_DIR/wayland-test" ] && break; sleep 0.2; done
unset DISPLAY
export XDG_CURRENT_DESKTOP=KDE GDK_BACKEND=wayland WAYLAND_DISPLAY=wayland-test GSK_RENDERER=cairo
"$@"
