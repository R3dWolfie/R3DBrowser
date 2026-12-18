#!/bin/sh
# usage: packaging/aur/update.sh VERSION
# Points both AUR packages at a published release: sets the version, takes the checksum of the
# ready-made program from the release's signed SHA256SUMS, and writes each .SRCINFO again.
# Needs makepkg, so it runs on Arch. docs/RELEASING.md says what to do with the result.
set -eu
version=${1:?usage: packaging/aur/update.sh VERSION, for example 0.2.0}
cd "$(dirname "$0")"
release=https://github.com/R3dWolfie/R3DBrowser/releases/download/v$version
archive=R3DBrowser-linux-x86_64.tar.gz

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
curl -fsSL --proto '=https' -o "$work/SHA256SUMS" "$release/SHA256SUMS"
curl -fsSL --proto '=https' -o "$work/SHA256SUMS.minisig" "$release/SHA256SUMS.minisig"
# The checksum is what everyone who installs the package will trust, so it has to come from a
# real release.
if command -v minisign > /dev/null; then
    minisign -Vq -p ../../data/update.pub -m "$work/SHA256SUMS"
    grep -q "^trusted comment: version:$version file:SHA256SUMS\$" "$work/SHA256SUMS.minisig" || {
        echo "the signature is for another version than $version" >&2
        exit 1
    }
else
    echo "minisign is not installed, so the release's signature was NOT checked." >&2
    echo "Install it (pacman -S minisign) and run this again before publishing." >&2
fi
sum=$(awk -v name="$archive" '$2 == name { print $1 }' "$work/SHA256SUMS")
[ ${#sum} = 64 ] || { echo "SHA256SUMS of $version does not list $archive" >&2; exit 1; }

for package in r3dbrowser r3dbrowser-bin; do
    sed -i -e "s/^pkgver=.*/pkgver=$version/" -e "s/^pkgrel=.*/pkgrel=1/" "$package/PKGBUILD"
done
sed -i "s/^sha256sums=('[0-9a-f]*')/sha256sums=('$sum')/" r3dbrowser-bin/PKGBUILD
grep -q "^sha256sums=('$sum')" r3dbrowser-bin/PKGBUILD || { echo "could not set the checksum" >&2; exit 1; }
for package in r3dbrowser r3dbrowser-bin; do
    (cd "$package" && makepkg --printsrcinfo > .SRCINFO)
done
echo "Both packages now describe $version."
