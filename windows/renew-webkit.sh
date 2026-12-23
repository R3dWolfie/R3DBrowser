#!/bin/sh
# usage: windows/renew-webkit.sh newest
#        windows/renew-webkit.sh pin REVISION COMMIT DATE
#        windows/renew-webkit.sh built ADDRESS SHA256
# The parts of renewing WebKit for Windows that are not building it. The workflows
# webkit-windows.yml and webkit-build-windows.yml run them, and docs/WINDOWS-WEBKIT.md, section 6,
# says when to run them by hand.
# newest  asks WebKit's build server for the newest commit its Windows builder built. If that is
#         newer than the one webkit-build.txt names, prints "revision=", "commit=" and "date="
#         lines; nothing when up to date. Changes no file.
# pin     points webkit-build.txt and the installer's THIRD-PARTY.txt at that commit, so that
#         build-webkit.py builds it. The address and checksum still name the build before.
# built   puts in the address and checksum of our build of the commit that is pinned.
set -eu
cd "$(dirname "$0")"
usage() { echo "usage: windows/renew-webkit.sh newest | pin REVISION COMMIT DATE | built ADDRESS SHA256" >&2; exit 2; }
archives=https://s3-us-west-2.amazonaws.com/archives.webkit.org/win-x86_64-release

case "${1-}" in
newest)
    [ $# -eq 1 ] || usage
    # Its storage cannot be listed, so the newest is asked of the builder that makes them.
    builds="https://build.webkit.org/api/v2/builders/Windows-64-bit-Release-Build/builds?complete=true&results=0&order=-number&limit=10&property=identifier&property=got_revision"
    pinned=$(sed -n 's/^revision  *\([0-9]*\)@main.*/\1/p' webkit-build.txt)
    [ -n "$pinned" ] || { echo "webkit-build.txt names no revision" >&2; exit 1; }

    # The newest whose archive is there: only then did every step of that build pass, and the
    # line "from" names something that can be compared with ours while WebKit keeps it.
    found=
    for build in $(curl -fsS --proto '=https' --retry 3 "$builds" | jq -r '.builds[] | "\(.properties.identifier[0])/\(.properties.got_revision[0])/\(.complete_at)"'); do
        identifier=${build%%/*}
        # Only builds of the main branch, which are numbered in order.
        case "$identifier" in *@main) ;; *) continue ;; esac
        case "${identifier%@main}" in *[!0-9]* | "") continue ;; esac
        if curl -fsSI --proto '=https' -o /dev/null "$archives/$identifier.zip"; then
            found=$build
            break
        fi
    done
    [ -n "$found" ] || { echo "the build server lists no Windows build that passed and was uploaded" >&2; exit 1; }
    revision=${found%%@*}
    rest=${found#*/}
    commit=${rest%%/*}
    # What the build server says goes on to the run's outputs and an issue's text: only a commit.
    case "$commit" in *[!0-9a-f]* | "") echo "the build server gave no commit for $revision" >&2; exit 1 ;; esac
    [ ${#commit} -eq 40 ] || { echo "the build server gave no commit for $revision" >&2; exit 1; }
    if [ "$revision" -le "$pinned" ]; then
        echo "WebKit $pinned@main is still the newest build." >&2
        exit 0
    fi
    printf 'revision=%s\ncommit=%s\ndate=%s\n' "$revision" "$commit" "$(LC_ALL=C date -u -d "@${rest#*/}" '+%-d %B %Y')"
    ;;
pin)
    [ $# -eq 4 ] || usage
    revision=$2 commit=$3 date=$4
    # They end up in sed's hands, and the commit in git's.
    case "$revision" in *[!0-9]* | "") echo "not a revision: $revision" >&2; exit 1 ;; esac
    case "$commit" in *[!0-9a-f]*) echo "not a commit: $commit" >&2; exit 1 ;; esac
    [ ${#commit} -eq 40 ] || { echo "not a commit: $commit" >&2; exit 1; }
    case "$date" in *[!0-9A-Za-z\ ]* | "") echo "not a date: $date" >&2; exit 1 ;; esac
    # Line by line, so that every other line stays as it is.
    sed -i \
        -e "s|^revision .*|revision  $revision@main ($commit), $date|" \
        -e "s|^from .*|from      $archives/$revision@main.zip|" \
        webkit-build.txt
    sed -i \
        -e "s|^WebKit [0-9]*@main,|WebKit $revision@main,|" \
        -e "s|^  Source: https://github.com/WebKit/WebKit/tree/.*|  Source: https://github.com/WebKit/WebKit/tree/$commit|" \
        installer/THIRD-PARTY.txt
    grep -q "^revision  $revision@main ($commit), " webkit-build.txt && grep -q "^from .*/$revision@main.zip$" webkit-build.txt \
        && grep -q "^WebKit $revision@main," installer/THIRD-PARTY.txt && grep -q "^  Source: .*/tree/$commit$" installer/THIRD-PARTY.txt || {
        echo "webkit-build.txt or THIRD-PARTY.txt is not laid out as expected" >&2
        exit 1
    }
    ;;
built)
    [ $# -eq 3 ] || usage
    address=$2 sum=$3
    case "$address" in https://github.com/*/releases/download/*.zip) ;; *) echo "not the address of a release's file: $address" >&2; exit 1 ;; esac
    case "$address" in *[!0-9A-Za-z:/._-]*) echo "not the address of a release's file: $address" >&2; exit 1 ;; esac
    case "$sum" in *[!0-9a-f]*) echo "not a checksum: $sum" >&2; exit 1 ;; esac
    [ ${#sum} -eq 64 ] || { echo "not a checksum: $sum" >&2; exit 1; }
    # Only the first checksum: the second is GTK's.
    sed -i \
        -e "s|^address .*|address   $address|" \
        -e "0,/^sha256 /s|^sha256 .*|sha256    $sum (our build, as published)|" \
        webkit-build.txt
    grep -q "^address   $address$" webkit-build.txt && [ "$(grep -c '^sha256 ' webkit-build.txt)" -eq 2 ] \
        && [ "$(grep -m1 '^sha256 ' webkit-build.txt)" = "sha256    $sum (our build, as published)" ] || {
        echo "webkit-build.txt is not laid out as expected" >&2
        exit 1
    }
    ;;
*) usage ;;
esac
