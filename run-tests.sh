#!/bin/sh
# Runs every test, including the ones that drive real WebKit pages on a virtual display.
# Rendering is in software, so the tests do not load the graphics card.
set -e
cd "$(dirname "$0")"
cargo test
XDG_DATA_HOME=$(mktemp -d) XDG_CACHE_HOME=$(mktemp -d) GDK_BACKEND=x11 LIBGL_ALWAYS_SOFTWARE=1 \
    dbus-run-session -- xvfb-run -a cargo test -- --ignored
