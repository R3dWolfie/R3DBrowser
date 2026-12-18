#!/bin/sh
# Installs R3DBrowser for the current user, without root:
#
#     curl -fsSL https://github.com/R3dWolfie/R3DBrowser/releases/latest/download/install.sh | sh
#
# Add "-s -- --uninstall" after "sh" to remove it again. Run from an unpacked release, it
# installs the files next to it and downloads nothing.
#
# Everything goes under ~/.local: the program in bin, plus a menu entry and an icon. A copy
# installed this way keeps itself up to date.
set -eu

APP=com.r3dwolfie.r3dbrowser
SOURCE=https://github.com/R3dWolfie/R3DBrowser
RELEASES=${R3DBROWSER_RELEASES:-$SOURCE/releases}
# Plain http is only for trying the installer against a local server.
PROTOCOLS='=https'; [ -z "${R3DBROWSER_RELEASES:-}" ] || PROTOCOLS='=https,http'
# The public half of the release key; filled in when a release is made.
KEY=""

bin=$HOME/.local/bin
share=${XDG_DATA_HOME:-$HOME/.local/share}
program=$bin/R3DBrowser
desktop=$share/applications/$APP.desktop
icon=$share/icons/hicolor/256x256/apps/$APP.png

say() { printf '%s\n' "$*"; }
fail() { say "R3DBrowser was not installed: $*" >&2; exit 1; }

refresh_menu() {
    if command -v update-desktop-database > /dev/null; then
        update-desktop-database -q "$share/applications" 2> /dev/null || true
    fi
}

uninstall() {
    rm -f "$program" "$bin/.R3DBrowser.update" "$desktop" "$icon"
    refresh_menu
    say "R3DBrowser is removed."
    say "Your bookmarks, history and settings are still in $share/r3dbrowser;"
    say "delete that folder to remove them too. Saved passwords are in the system keyring."
}

download() {
    if command -v curl > /dev/null; then
        curl -fsSL --proto "$PROTOCOLS" -o "$2" "$1"
    elif command -v wget > /dev/null; then
        wget -q -O "$2" "$1"
    else
        fail "neither curl nor wget is here to download with."
    fi
}

# Prints the command that installs what R3DBrowser needs on this kind of system.
packages() {
    family=
    if [ -r /etc/os-release ]; then
        family=$(. /etc/os-release; say "${ID:-} ${ID_LIKE:-}")
    fi
    case " $family " in
        *" arch "*) say "sudo pacman -S --needed webkitgtk-6.0 libadwaita libsecret nss sqlite" ;;
        *" debian "* | *" ubuntu "*) say "sudo apt install libwebkitgtk-6.0-4 libadwaita-1-0 libsecret-1-0 libnss3 libsqlite3-0" ;;
        *" fedora "* | *" rhel "*) say "sudo dnf install webkitgtk6.0 libadwaita libsecret nss sqlite-libs" ;;
        *" suse "* | *" opensuse "*) say "sudo zypper install libwebkitgtk-6_0-4 libadwaita-1-0 libsecret-1-0 mozilla-nss libsqlite3-0" ;;
        *) say "(install with your package manager: WebKitGTK 6.0, libadwaita, libsecret, NSS, SQLite)" ;;
    esac
}

# Stops, saying what to do, unless the program in directory $1 can run on this system.
check_system() {
    missing=$(ldd "$1/R3DBrowser" 2> /dev/null | awk '/not found/ { print "  " $1 }' | sort -u)
    if [ -n "$missing" ]; then
        say "R3DBrowser needs libraries that this system does not have:" >&2
        say "$missing" >&2
        say "Install them with:" >&2
        say "  $(packages)" >&2
        fail "run this again afterwards."
    fi
    # LD_BIND_NOW makes the program look up every library function it will ever use, which
    # finds libraries that are present but too old.
    if ! problem=$(LD_BIND_NOW=1 "$1/R3DBrowser" --version 2>&1 > /dev/null); then
        say "R3DBrowser needs WebKitGTK 2.52, libadwaita 1.6 and GTK 4.18, or newer." >&2
        say "At least one of them is older on this system:" >&2
        say "  $problem" >&2
        say "Update the system, or the libraries with:" >&2
        say "  $(packages)" >&2
        fail "this system's libraries are too old."
    fi
}

install_from() {
    check_system "$1"
    mkdir -p "$bin" "$(dirname "$desktop")" "$(dirname "$icon")"
    # Copied beside the old program and then renamed over it: a running R3DBrowser keeps
    # working, and the path never holds half a program.
    cp "$1/R3DBrowser" "$program.new"
    chmod 755 "$program.new"
    mv -f "$program.new" "$program"
    cp "$1/$APP.png" "$icon"
    # The menu does not search ~/.local/bin on every system, so the entry names the full path.
    # Quoted only if it must be: outside Plasma, xdg-settings does not understand the quotes and
    # could not make R3DBrowser the default browser.
    case "$program" in
        *[!A-Za-z0-9/._-]*) exec="\"$program\"" ;;
        *) exec=$program ;;
    esac
    sed "s|^Exec=R3DBrowser|Exec=$exec|" "$1/$APP.desktop" > "$desktop"
    refresh_menu

    say "$("$program" --version) is installed. It is in the applications menu."
    # Two copies would both be in the menu's reach, and only this one keeps itself up to date.
    if [ -x /usr/bin/R3DBrowser ]; then
        say "Your package manager has installed R3DBrowser too, as /usr/bin/R3DBrowser."
        say "The menu now starts this copy. Remove one of the two to avoid surprises."
    fi
    if ! command -v ldconfig > /dev/null || ! ldconfig -p 2> /dev/null | grep -q 'libnss3\.so'; then
        say "To import passwords from Firefox, also install NSS (see: $(packages))."
    fi
    case ":$PATH:" in
        *":$bin:"*) ;;
        *) say "To start it from a terminal, add $bin to your PATH, or run $program." ;;
    esac
}

main() {
    [ "$(id -u)" != 0 ] || fail "run this as yourself, without sudo. It installs for one user."
    case "${1:-}" in
        --uninstall) uninstall; exit ;;
        "") ;;
        *) fail "unknown option $1. The only one is --uninstall." ;;
    esac
    [ "$(uname -s)" = Linux ] || fail "this installer is for Linux."

    # Unpacked release: the files are next to this script.
    case "$0" in
        *install.sh)
            here=$(dirname "$0")
            if [ -f "$here/R3DBrowser" ] && [ -f "$here/$APP.desktop" ]; then
                install_from "$here"
                exit
            fi ;;
    esac

    arch=$(uname -m)
    case "$arch" in
        x86_64) ;;
        *) fail "there is no ready-made R3DBrowser for $arch computers yet. Build it from source: $SOURCE" ;;
    esac
    if ldd --version 2>&1 | grep -qi musl; then
        fail "the ready-made R3DBrowser needs glibc, and this system uses musl. Build it from source: $SOURCE"
    fi

    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    archive=R3DBrowser-linux-$arch.tar.gz
    say "Downloading R3DBrowser..."
    download "$RELEASES/latest/download/$archive" "$work/$archive" || fail "could not download $RELEASES/latest/download/$archive"
    download "$RELEASES/latest/download/SHA256SUMS" "$work/SHA256SUMS" || fail "could not download the checksums."
    (cd "$work" && grep " $archive\$" SHA256SUMS | sha256sum -c --status) || fail "the download is damaged. Try again."

    # The checksum only shows that the download arrived whole. The signature shows that it is
    # a real release, and is checked wherever minisign is installed. (Updates are always checked.)
    if [ -n "$KEY" ] && command -v minisign > /dev/null; then
        download "$RELEASES/latest/download/$archive.minisig" "$work/$archive.minisig" || fail "could not download the signature."
        minisign -Vq -P "$KEY" -m "$work/$archive" || fail "the download is not signed by R3DBrowser's release key."
        say "Signature checked."
    fi

    tar -xzf "$work/$archive" -C "$work"
    install_from "$work/R3DBrowser-linux-$arch"
}

# Nothing runs until the whole script has arrived.
main "$@"
