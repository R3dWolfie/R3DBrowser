#!/bin/sh
# usage: windows/renew-webkit.sh FOLDER
# Looks for a newer build of WebKit for Windows than webkit-build.txt names. If there is one,
# downloads it to FOLDER and points webkit-build.txt and the installer's THIRD-PARTY.txt at it,
# at the address its copy will have among this repository's releases. Uploading that copy and
# proposing the change is left to .github/workflows/webkit-windows.yml, which runs this monthly.
# Prints "revision=", "commit=" and "zip=" lines for the workflow, or nothing when up to date.
set -eu
folder=${1:?usage: windows/renew-webkit.sh FOLDER}
cd "$(dirname "$0")"
repository=https://github.com/R3dWolfie/R3DBrowser
# WebKit's build server keeps each build for about two weeks. Its storage cannot be listed, so
# the newest is asked of the builder that makes them.
builds="https://build.webkit.org/api/v2/builders/Windows-64-bit-Release-Build/builds?complete=true&results=0&order=-number&limit=10&property=identifier&property=got_revision"
archives=https://s3-us-west-2.amazonaws.com/archives.webkit.org/win-x86_64-release

pinned=$(sed -n 's/^revision  *\([0-9]*\)@main.*/\1/p' webkit-build.txt)
[ -n "$pinned" ] || { echo "webkit-build.txt names no revision" >&2; exit 1; }

# A build that passed has usually been uploaded, but not always at once: the newest that is there.
found=
for build in $(curl -fsS --proto '=https' "$builds" | jq -r '.builds[] | "\(.properties.identifier[0])/\(.properties.got_revision[0])/\(.complete_at)"'); do
    identifier=${build%%/*}
    # Only builds of the main branch, which are numbered in order.
    case "$identifier" in *@main) ;; *) continue ;; esac
    case "${identifier%@main}" in *[!0-9]* | "") continue ;; esac
    if curl -fsSI --proto '=https' -o /dev/null "$archives/$identifier.zip"; then
        found=$build
        break
    fi
done
[ -n "$found" ] || { echo "the build server lists no Windows build that can be downloaded" >&2; exit 1; }
revision=${found%%@*}
rest=${found#*/}
commit=${rest%%/*}
date=$(LC_ALL=C date -u -d "@${rest#*/}" '+%-d %B %Y')
case "$commit" in *[!0-9a-f]* | "") echo "the build server gave no commit for $revision" >&2; exit 1 ;; esac

if [ "$revision" -le "$pinned" ]; then
    echo "WebKit $pinned@main is still the newest build." >&2
    exit 0
fi

mkdir -p "$folder"
zip=$folder/webkit-win-x86_64-$revision.zip
echo "Downloading WebKit $revision@main" >&2
curl -fsSL --proto '=https' --retry 3 -o "$zip" "$archives/$revision@main.zip"
sum=$(sha256sum "$zip" | cut -d' ' -f1)

# Line by line, so that GTK's lines further down stay as they are.
sed -i \
    -e "s|^revision .*|revision  $revision@main ($commit), $date|" \
    -e "s|^from .*|from      $archives/$revision@main.zip|" \
    -e "s|^address .*|address   $repository/releases/download/webkit-$revision/webkit-win-x86_64-$revision.zip|" \
    -e "0,/^sha256 /s|^sha256 .*|sha256    $sum (as downloaded; WebKit publishes none)|" \
    webkit-build.txt
sed -i \
    -e "s|^WebKit [0-9]*@main,|WebKit $revision@main,|" \
    -e "s|^  Source: https://github.com/WebKit/WebKit/tree/.*|  Source: https://github.com/WebKit/WebKit/tree/$commit|" \
    installer/THIRD-PARTY.txt
grep -q "^sha256    $sum " webkit-build.txt && grep -q "^WebKit $revision@main," installer/THIRD-PARTY.txt || {
    echo "webkit-build.txt or THIRD-PARTY.txt is not laid out as expected" >&2
    exit 1
}
printf 'revision=%s\ncommit=%s\nzip=%s\n' "$revision" "$commit" "$zip"
