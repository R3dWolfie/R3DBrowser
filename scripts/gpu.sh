#!/bin/bash
# usage: scripts/gpu.sh SECONDS command...
# As scripts/headless.sh, but drawn on the graphics card: for benchmarks only, never for tests.
# A KWin of its own on a screen that is not there (1920x1080, OpenGL), its own D-Bus and runtime
# folder, a throwaway profile, at most 8 GB of memory. Nothing reaches the desktop's session, which
# may be locked. Do not run it while the card is busy with something that matters, such as a stream.
limit=$1; shift
work=$(mktemp -d "${TMPDIR:-/tmp}/r3dbrowser-gpu.XXXXXX"); trap 'rm -rf "$work"' EXIT
profile=${PROFILE:-$work/profile}; mkdir -p "$profile"
# A bus that starts no services: no desktop portals, no keyring prompts.
cat > "$work/bus.conf" <<'X'
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig><type>session</type><listen>unix:tmpdir=/tmp</listen><policy context="default">
<allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/></policy></busconfig>
X
unset WAYLAND_DISPLAY DISPLAY
export XDG_DATA_HOME=$profile/data XDG_CACHE_HOME=$profile/cache XDG_CONFIG_HOME=$profile/config
export GTK_A11Y=none GTK_USE_PORTAL=0
export SECRET_BACKEND=file SECRET_FILE_TEST_PATH=$profile/keyring SECRET_FILE_TEST_PASSWORD=test
mkdir -p "$XDG_DATA_HOME" "$XDG_CACHE_HOME" "$XDG_CONFIG_HOME"
runtime=$work/runtime; mkdir -m 700 "$runtime"
cat > "$work/inside" <<'I'
KWIN_COMPOSE=O2 kwin_wayland --virtual --no-lockscreen --no-global-shortcuts --width 1920 --height 1080 --socket wayland-gpu > /dev/null 2>&1 &
kwin=$!
for _ in $(seq 50); do [ -S "$XDG_RUNTIME_DIR/wayland-gpu" ] && break; sleep 0.2; done
export WAYLAND_DISPLAY=wayland-gpu GDK_BACKEND=wayland XDG_CURRENT_DESKTOP=KDE MOZ_ENABLE_WAYLAND=1
"$@"; status=$?
kill $kwin 2> /dev/null; wait $kwin 2> /dev/null
exit $status
I
# systemd-run still talks to the desktop's systemd; only what it starts gets the runtime folder.
run=(env -u DBUS_SESSION_BUS_ADDRESS XDG_RUNTIME_DIR="$runtime" timeout -k 5 "$limit"
  dbus-run-session --config-file="$work/bus.conf" -- bash "$work/inside" "$@")
if command -v systemd-run > /dev/null; then
  run=(systemd-run --user --scope --quiet --nice=5 -p MemoryMax=8G -p MemorySwapMax=0 "${run[@]}")
fi
"${run[@]}" < /dev/null
