#!/bin/sh
# usage: scripts/package.sh [BINARY]
# Makes the files of a release in dist/ from a built program (default: target/release/R3DBrowser):
#   R3DBrowser-linux-ARCH           the program alone, which installed copies update from
#   R3DBrowser-linux-ARCH.tar.gz    program, icon, menu entry and installer
#   install.sh                      the installer, for "curl ... | sh"
# Signatures and checksums are added by the release workflow (.github/workflows/release.yml).
set -eu
cd "$(dirname "$0")/.."
binary=${1:-target/release/R3DBrowser}
app=com.r3dwolfie.r3dbrowser
name=R3DBrowser-linux-$(uname -m)

rm -rf dist
mkdir -p "dist/$name"
cp "$binary" "dist/$name/R3DBrowser"
cp "$binary" "dist/$name.bin"
cp data/logo.png "dist/$name/$app.png"
cp "data/$app.desktop" "dist/$name/"
# The installer carries the public key, to check the download where minisign is installed.
key=$(grep -v -e '^#' -e ' ' data/update.pub | tail -n 1 || true)
sed "s|^KEY=\"\"\$|KEY=\"$key\"|" install.sh > "dist/$name/install.sh"
chmod 755 "dist/$name/install.sh" "dist/$name/R3DBrowser"
cp "dist/$name/install.sh" dist/install.sh
# The same archive, byte for byte, whoever builds it and when.
tar -C dist --sort=name --owner=0 --group=0 --numeric-owner --mtime="@${SOURCE_DATE_EPOCH:-0}" -cf - "$name" | gzip -9n > "dist/$name.tar.gz"
rm -r "dist/$name"
mv "dist/$name.bin" "dist/$name"
ls -l dist
