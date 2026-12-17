#!/bin/sh
# usage: scripts/test-install.sh [BINARY]
# Installs a packaged release from a local web server into a throwaway home directory, the way
# "curl ... | sh" does, and removes it again. Nothing outside a temporary directory is touched.
set -eu
cd "$(dirname "$0")/.."
scripts/package.sh "${1:-target/release/R3DBrowser}" > /dev/null
app=com.r3dwolfie.r3dbrowser
arch=$(uname -m)
work=$(mktemp -d)
trap 'kill "$server" 2> /dev/null; rm -rf "$work"' EXIT

mkdir -p "$work/site/latest/download" "$work/home" "$work/empty"
cp dist/* "$work/site/latest/download/"
(cd "$work/site/latest/download" && sha256sum R3DBrowser-linux-* > SHA256SUMS)
PYTHONUNBUFFERED=1 python3 -m http.server --bind 127.0.0.1 --directory "$work/site" 0 > "$work/server.log" 2>&1 &
server=$!
for _ in 1 2 3 4 5 6 7 8 9 10; do
    port=$(sed -n 's/.*port \([0-9]*\).*/\1/p' "$work/server.log")
    [ -z "$port" ] || break
    sleep 0.3
done
[ -n "$port" ] || { echo "the test server did not start" >&2; exit 1; }
export R3DBROWSER_RELEASES="http://127.0.0.1:$port" HOME="$work/home"
unset XDG_DATA_HOME
installer="$R3DBROWSER_RELEASES/latest/download/install.sh"
check() { "$@" || { echo "FAILED: $*" >&2; exit 1; }; }

echo "== install"
(cd "$work/empty" && curl -fsSL "$installer" | sh)
check test -x "$HOME/.local/bin/R3DBrowser"
check test "$("$HOME/.local/bin/R3DBrowser" --version)" = "$(dist/R3DBrowser-linux-"$arch" --version)"
check grep -qx "Exec=\"$HOME/.local/bin/R3DBrowser\" %U" "$HOME/.local/share/applications/$app.desktop"
check cmp -s data/logo.png "$HOME/.local/share/icons/hicolor/256x256/apps/$app.png"
if command -v desktop-file-validate > /dev/null; then
    check desktop-file-validate "$HOME/.local/share/applications/$app.desktop"
fi

echo "== install again, over the first"
(cd "$work/empty" && curl -fsSL "$installer" | sh > /dev/null)
check test "$(ls -A "$HOME/.local/bin")" = R3DBrowser

echo "== a damaged download is refused"
rm -rf "$HOME/.local"
cp "$work/site/latest/download/SHA256SUMS" "$work/sums"
sed -i 's/^..../0000/' "$work/site/latest/download/SHA256SUMS"
check sh -c "! (curl -fsSL '$installer' | sh) 2> '$work/error'"
check grep -q damaged "$work/error"
check test ! -e "$HOME/.local/bin/R3DBrowser"
cp "$work/sums" "$work/site/latest/download/SHA256SUMS"

echo "== from an unpacked release, without a network"
tar -xzf "dist/R3DBrowser-linux-$arch.tar.gz" -C "$work"
R3DBROWSER_RELEASES=http://127.0.0.1:1 sh "$work/R3DBrowser-linux-$arch/install.sh" > /dev/null
check test -x "$HOME/.local/bin/R3DBrowser"

echo "== uninstall keeps the profile"
mkdir -p "$HOME/.local/share/r3dbrowser"
curl -fsSL "$installer" | sh -s -- --uninstall > /dev/null
check test -z "$(find "$HOME/.local" -name '*R3DBrowser*' -o -name "$app*")"
check test -d "$HOME/.local/share/r3dbrowser"

if command -v cc > /dev/null; then
    echo "== missing and outdated libraries are named, and nothing is installed"
    fake=$work/R3DBrowser-linux-$arch
    echo 'void r3d_new_function(void) {}' > "$work/new.c"
    echo 'void r3d_old_function(void) {}' > "$work/old.c"
    echo 'void r3d_new_function(void); int main(void) { r3d_new_function(); return 0; }' > "$work/main.c"
    cc -shared -o "$work/libr3dtest.so" "$work/new.c"
    cc -o "$fake/R3DBrowser" "$work/main.c" -L"$work" -lr3dtest
    check sh -c "! sh '$fake/install.sh' 2> '$work/error'"
    check grep -q 'libr3dtest.so' "$work/error"
    check grep -q 'Install them with' "$work/error"
    cc -shared -o "$work/libr3dtest.so" "$work/old.c"
    check sh -c "! LD_LIBRARY_PATH='$work' sh '$fake/install.sh' 2> '$work/error'"
    check grep -q 'r3d_new_function' "$work/error"
    check grep -q 'too old' "$work/error"
    check test ! -e "$HOME/.local/bin/R3DBrowser"
fi
echo "All installer tests passed."
