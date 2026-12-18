#!/bin/bash
# usage: scripts/headless.sh SECONDS command...
# Runs a command on a virtual display with its own D-Bus, a throwaway profile, no access to the
# graphics card (tests must never disturb the desktop) and at most 8 GB of memory.
# Inside, $DISPLAY works with: ffmpeg -f x11grab -video_size 1280x900 -i $DISPLAY -frames:v 1 shot.png
# SCREEN=2560x1440x24 changes the display size. PROFILE=dir keeps the profile there.
limit=$1; shift
work=$(mktemp -d "${TMPDIR:-/tmp}/r3dbrowser-test.XXXXXX"); trap 'rm -rf "$work"' EXIT
profile=${PROFILE:-$work/profile}; mkdir -p "$profile"
# A bus that starts no services: no desktop portals, no keyring prompts.
cat > "$work/bus.conf" <<'X'
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig><type>session</type><listen>unix:tmpdir=/tmp</listen><policy context="default">
<allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/></policy></busconfig>
X
hide=(--tmpfs /dev/dri); for n in /dev/nvidia* /dev/kfd; do [ -c "$n" ] && hide+=(--ro-bind /dev/null "$n"); done
unset WAYLAND_DISPLAY DISPLAY
export XDG_DATA_HOME=$profile/data XDG_CACHE_HOME=$profile/cache XDG_CONFIG_HOME=$profile/config
export GDK_BACKEND=x11 LIBGL_ALWAYS_SOFTWARE=1 GTK_A11Y=none GTK_USE_PORTAL=0
# libsecret's file backend, so password tests never touch the real keyring.
export SECRET_BACKEND=file SECRET_FILE_TEST_PATH=$profile/keyring SECRET_FILE_TEST_PASSWORD=test
mkdir -p "$XDG_DATA_HOME" "$XDG_CACHE_HOME" "$XDG_CONFIG_HOME"
# Downloads made by a test go into the profile, not into the real Downloads folder.
mkdir -p "$profile/downloads"; echo "XDG_DOWNLOAD_DIR=\"$profile/downloads\"" > "$XDG_CONFIG_HOME/user-dirs.dirs"
# Screenshots likewise, not into the real Pictures folder.
echo "XDG_PICTURES_DIR=\"$profile/pictures\"" >> "$XDG_CONFIG_HOME/user-dirs.dirs"
box=(bwrap --dev-bind / / "${hide[@]}" --die-with-parent --unshare-pid --proc /proc)
# GitHub's machines have no graphics card to hide, and Ubuntu's AppArmor rules for bwrap forbid
# the sandbox that WebKit makes for itself inside this one.
[ -z "$CI" ] || box=()
run=(timeout -k 5 "$limit" "${box[@]}"
  dbus-run-session --config-file="$work/bus.conf" -- xvfb-run -a -s "-screen 0 ${SCREEN:-1280x900x24}" "$@")
if command -v systemd-run > /dev/null && [ -z "$CI" ]; then
  run=(systemd-run --user --scope --quiet --nice=10 -p MemoryMax=8G -p MemorySwapMax=0 "${run[@]}")
fi
"${run[@]}" < /dev/null
