#!/bin/sh
# usage: scripts/ci-setup.sh arch|debian
# Installs what a build needs inside a fresh CI container. Not for a real computer.
set -eu
case "$1" in
    arch)
        pacman -Syu --noconfirm --needed base-devel git rust webkitgtk-6.0 libadwaita libsecret nss sqlite \
            xorg-server-xvfb libxtst bubblewrap dbus ffmpeg python desktop-file-utils xdg-utils curl \
            gst-plugins-base gst-plugins-good gst-plugins-bad libnice
        ;;
    debian)
        apt-get update
        apt-get install -y --no-install-recommends build-essential pkg-config git curl ca-certificates python3 \
            desktop-file-utils libwebkitgtk-6.0-dev libadwaita-1-dev libsecret-1-dev libsqlite3-dev libnss3 libxtst6
        # Debian's own Rust is older than the dependencies ask for.
        curl -fsS --proto '=https' --tlsv1.2 https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain stable
        echo "$HOME/.cargo/bin" >> "$GITHUB_PATH"
        ;;
esac
