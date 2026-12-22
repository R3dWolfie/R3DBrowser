#!/bin/sh
# usage: scripts/build-webkit-windows.sh [--accept-microsoft-licence] [STEP]
# Builds WebKit's Windows port on this Linux machine, at the commit windows/webkit-build.txt names,
# with content extensions (the ad blocker's engine) switched on. docs/WINDOWS-WEBKIT.md explains
# every choice made here. STEP is one of: tools, source, sdk, runtime, vcpkg, build, all (default).
#
# NOTHING IN THIS FILE HAS BEEN RUN. It was written from WebKit's source while the compiler was
# not installed. Each step says what could not be checked; expect to fix things on the first run.
#
# It never runs a Windows program. It downloads, each checked against a SHA-256 written here:
#   xwin 0.7.0 (MIT or Apache-2.0), which then downloads Microsoft's C runtime and Windows SDK;
#   one library out of LLVM's Windows release (Apache-2.0 with LLVM exception);
#   vcpkg (MIT), which downloads and builds the libraries WebKit needs.
# The Microsoft download happens only with --accept-microsoft-licence, which is the owner's to give:
# it accepts https://go.microsoft.com/fwlink/?LinkId=2086102 on their behalf.
#
# Environment: R3D_WEBKIT_ROOT (default ~/.cache/r3dbrowser-webkit-build), R3D_WEBKIT_JOBS
# (default 8; each compiler job can take 2 GB), R3D_MEDIA_SOURCE=1 (fails to compile until a Media
# Source backend for Windows exists, see the document), R3D_DEBUG_INFO=1 (keep debug information:
# several times the disk and memory).
#
# R3D_GSTREAMER=FOLDER builds video on WebKit's GStreamer backend, with Media Source, and without
# the Media Foundation player ("Video through GStreamer" in the document). Off by default. FOLDER
# holds GLib and GStreamer for Windows, unpacked: include/, lib/*.lib and lib/pkgconfig/*.pc. GLib
# is in the GTK bundle windows/webkit-build.txt names; GStreamer has to be built against that
# GLib first, with gvsbuild on a Windows machine, and unpacked over it. Nothing in FOLDER is run.
# It needs our patch in windows/webkit-patches/, which is not written yet: WebKit's Windows build
# files have no GStreamer option, so without the patch the options given here change nothing.
set -eu

accept=
step=all
for argument in "$@"; do
    case "$argument" in
        --accept-microsoft-licence) accept=1 ;;
        tools | source | sdk | runtime | vcpkg | build | all) step=$argument ;;
        *) echo "usage: scripts/build-webkit-windows.sh [--accept-microsoft-licence] [tools|source|sdk|runtime|vcpkg|build|all]" >&2; exit 2 ;;
    esac
done

repository=$(cd "$(dirname "$0")/.." && pwd)
root=${R3D_WEBKIT_ROOT:-$HOME/.cache/r3dbrowser-webkit-build}
jobs=${R3D_WEBKIT_JOBS:-8}
source=$root/WebKit
libraries=$source/WebKitLibraries/windows
output=$root/out

commit=$(sed -n 's/^revision .*(\([0-9a-f]\{40\}\)).*/\1/p' "$repository/windows/webkit-build.txt")
[ -n "$commit" ] || { echo "windows/webkit-build.txt names no commit" >&2; exit 1; }

xwin_version=0.7.0
xwin_sha256=f1bffe5319728fca9cde5bb03fcb6c88cdf44922bd003fca8b4b9ce5b6f259d2
# The library must come from the same LLVM as the installed clang. This checksum is for 23.1.7.
llvm_version=23.1.7
llvm_sha256=525654af41500b4ead89a02f1657d23fc1351ffb3950a936155fd19bf77c5322
# The commit of vcpkg that WebKit's vcpkg-configuration.json takes its ports from.
vcpkg_commit=7d5f3c6241729acbbb7774f54bf687429aaf6492

say() { printf '\n== %s\n' "$*"; }

# Downloads $1 to $2 and stops unless its SHA-256 is $3.
fetch() {
    curl -fL --proto '=https' -o "$2" "$1"
    echo "$3  $2" | sha256sum -c - >/dev/null || { echo "wrong checksum for $1" >&2; rm -f "$2"; exit 1; }
}

tools() {
    say "Checking tools"
    missing=
    for tool in clang-cl lld-link llvm-lib llvm-rc llvm-mt llvm-ranlib ninja cmake ruby gperf perl python3 git curl sha256sum zstd; do
        command -v "$tool" >/dev/null || missing="$missing $tool"
    done
    if [ -n "$missing" ]; then
        echo "missing:$missing" >&2
        echo "install with: sudo pacman -S --needed clang lld llvm ninja cmake ruby gperf ccache zstd" >&2
        exit 1
    fi
    installed=$(clang-cl --version | sed -n 's/.*clang version \([0-9.]*\).*/\1/p' | head -n 1)
    if [ "$installed" != "$llvm_version" ]; then
        echo "clang is $installed but this script's checksum is for LLVM $llvm_version." >&2
        echo "Set llvm_version and llvm_sha256 at the top of this script to the installed version." >&2
        exit 1
    fi
}

# UNVERIFIED: that Source, Tools and WebKitLibraries are all a build without tests needs. The
# top CMakeLists.txt adds PerformanceTests only if the folder exists, and LayoutTests only for tests.
get_source() {
    say "Getting WebKit $commit"
    mkdir -p "$source"
    cd "$source"
    if [ ! -d .git ]; then
        git init -q .
        git remote add origin https://github.com/WebKit/WebKit
        git config remote.origin.promisor true
        git config remote.origin.partialclonefilter blob:none
        git sparse-checkout init --cone
        git sparse-checkout set Source Tools WebKitLibraries
    fi
    if [ "$(git rev-parse -q --verify HEAD 2>/dev/null || true)" != "$commit" ]; then
        git fetch -q --depth 1 --filter=blob:none origin "$commit"
        git checkout -q -f FETCH_HEAD
    fi

    # WebKit's scripts name the tools as Debian's LLVM 20 packages do. Arch has no such names.
    # UNVERIFIED: that LLVM newer than 20 builds this commit. Warnings are not errors on Windows
    # (Source/cmake/WebKitCompilerFlags.cmake), but a newer clang can still reject code.
    sed -i -E 's/(clang-cl|lld-link|llvm-lib|llvm-rc|llvm-mt|llvm-ranlib)-20/\1/g' \
        WebKitLibraries/triplets/x64-windows-webkit.cmake \
        Tools/Scripts/webkitdirs.pm \
        Tools/Scripts/check-win-cross-build-deps \
        Source/cmake/OptionsMSVC.cmake

    # Our own changes to WebKit, in order. There are none yet.
    if [ -d "$repository/windows/webkit-patches" ]; then
        for patch in "$repository"/windows/webkit-patches/*.patch; do
            [ -e "$patch" ] || continue
            git apply --check "$patch" 2>/dev/null && git apply "$patch" || echo "skipped (applied already, or does not apply): $patch" >&2
        done
    fi
}

# Microsoft's C runtime and Windows SDK, through xwin, laid out as WebKit's
# Tools/Scripts/check-win-cross-build-deps does it.
sdk() {
    if [ -f "$libraries/sdk/include/um/windows.h" ] && [ -f "$libraries/crt/include/vcruntime.h" ]; then
        say "Windows SDK already there"
        return
    fi
    if [ -z "$accept" ]; then
        echo "The Windows SDK is not downloaded yet. Downloading it accepts Microsoft's licence:" >&2
        echo "  https://go.microsoft.com/fwlink/?LinkId=2086102" >&2
        echo "If the owner accepts it, run again with --accept-microsoft-licence." >&2
        exit 1
    fi
    say "Downloading xwin $xwin_version and, with it, the Windows SDK"
    mkdir -p "$libraries" "$root/downloads/xwin"
    archive=$root/downloads/xwin/xwin.tar.gz
    fetch "https://github.com/Jake-Shadle/xwin/releases/download/$xwin_version/xwin-$xwin_version-x86_64-unknown-linux-musl.tar.gz" "$archive" "$xwin_sha256"
    tar -xzf "$archive" -C "$root/downloads/xwin" --strip-components=1
    cp "$root/downloads/xwin/xwin" "$libraries/xwin"
    "$libraries/xwin" --accept-license --cache-dir "$libraries/.xwin" splat \
        --preserve-ms-arch-notation --include-debug-libs --output "$libraries"
    # WebKit's own check adds the differently-cased names Linux needs, when "build" runs it.
}

# clang's helper routines for Windows, which Arch's clang does not carry.
# UNVERIFIED: the path of the library inside LLVM's archive.
runtime() {
    library=clang_rt.builtins-x86_64.lib
    if [ -f "$libraries/$library" ]; then
        say "clang runtime already there"
        return
    fi
    say "Downloading the clang runtime library from LLVM $llvm_version (275 MB)"
    mkdir -p "$libraries" "$root/downloads/llvm"
    name=clang+llvm-$llvm_version-x86_64-pc-windows-msvc
    archive=$root/downloads/llvm/$name.tar.zst
    fetch "https://github.com/llvm/llvm-project/releases/download/llvmorg-$llvm_version/$name.tar.zst" "$archive" "$llvm_sha256"
    tar --zstd -xf "$archive" -C "$root/downloads/llvm" "$name/lib/clang/${llvm_version%%.*}/lib/windows/$library"
    cp "$root/downloads/llvm/$name/lib/clang/${llvm_version%%.*}/lib/windows/$library" "$libraries/$library"
    rm -f "$archive"
}

# UNVERIFIED: that this commit of vcpkg bootstraps and serves WebKit's manifest. WebKit's own
# script takes whatever vcpkg is newest; a fixed commit is used here so that builds repeat.
vcpkg() {
    if [ -x "$libraries/vcpkg/vcpkg" ]; then
        say "vcpkg already there"
    else
        say "Getting vcpkg"
        mkdir -p "$libraries/vcpkg"
        cd "$libraries/vcpkg"
        git init -q .
        git remote add origin https://github.com/microsoft/vcpkg
        git fetch -q origin "$vcpkg_commit"
        git checkout -q FETCH_HEAD
        ./bootstrap-vcpkg.sh -disableMetrics
    fi
    # vcpkg insists on PowerShell for a step that does nothing in a cross build. WebKit's check
    # writes the same stand-in, but only after everything else is in place.
    mkdir -p "$libraries/bin"
    printf '#!/bin/sh\ncase "$1" in\n  --version) echo "PowerShell 7.5.4";;\nesac\nexit 0\n' >"$libraries/bin/pwsh"
    chmod +x "$libraries/bin/pwsh"
}

# UNVERIFIED, all of it: the options, that --makeargs reaches ninja, the time and the memory.
build() {
    say "Building with $jobs jobs, at low priority. Expect hours."
    cd "$source"
    options="-DENABLE_CONTENT_EXTENSIONS=ON -DENABLE_API_TESTS=OFF -DENABLE_LAYOUT_TESTS=OFF"
    [ "${R3D_MEDIA_SOURCE:-0}" = 1 ] && options="$options -DENABLE_MEDIA_SOURCE=ON"
    if [ -n "${R3D_GSTREAMER:-}" ]; then
        # UNVERIFIED, every line of this block. Nobody has built WebKit for Windows with GStreamer
        # since 2014, and the patch these options rely on does not exist yet.
        for file in lib/pkgconfig/glib-2.0.pc lib/pkgconfig/gstreamer-1.0.pc lib/pkgconfig/gstreamer-video-1.0.pc; do
            [ -f "$R3D_GSTREAMER/$file" ] || { echo "R3D_GSTREAMER: no $file in $R3D_GSTREAMER" >&2; exit 1; }
        done
        ls "$repository"/windows/webkit-patches/*gstreamer*.patch >/dev/null 2>&1 || {
            echo "R3D_GSTREAMER needs a patch named *gstreamer*.patch in windows/webkit-patches/." >&2
            echo "docs/WINDOWS-WEBKIT.md, \"Video through GStreamer\", lists what it must change." >&2
            exit 1
        }
        command -v pkg-config >/dev/null || { echo "missing: pkg-config" >&2; exit 1; }
        # WebKit finds GLib and GStreamer through pkg-config (Source/cmake/FindGLib.cmake,
        # FindGStreamer.cmake). Only the Windows files may be seen, never this machine's own
        # GStreamer. UNVERIFIED: that the .pc files, written on Windows with a prefix of their
        # own, resolve here (--define-prefix), and that vcpkg's toolchain file lets CMake search
        # a folder outside its own tree.
        export PKG_CONFIG_LIBDIR="$R3D_GSTREAMER/lib/pkgconfig"
        export PKG_CONFIG_PATH=
        export PKG_CONFIG="pkg-config --define-prefix"
        # USE_GSTREAMER and USE_MEDIA_FOUNDATION become options only with the patch.
        # USE_GSTREAMER_GL stays off: it is the EGL and DMA-BUF path, which is Linux only.
        options="$options -DUSE_GSTREAMER=ON -DUSE_GSTREAMER_GL=OFF -DUSE_MEDIA_FOUNDATION=OFF -DENABLE_MEDIA_SOURCE=ON -DCMAKE_PREFIX_PATH=$R3D_GSTREAMER"
    fi
    set -- --win --release "--makeargs=-j$jobs" "--cmakeargs=$options"
    if [ "${R3D_DEBUG_INFO:-0}" != 1 ]; then
        # WebKit's toolchain file adds /Z7 (debug information in every object file) to release
        # builds. These are its release flags without it.
        set -- "$@" '--cmakeargs=-DCMAKE_C_FLAGS_RELEASE="/MD /O2 /Oi /Gy /DNDEBUG"' \
            '--cmakeargs=-DCMAKE_CXX_FLAGS_RELEASE="/MD /O2 /Oi /Gy /DNDEBUG"'
    fi
    export WEBKIT_OUTPUTDIR="$output"
    export VCPKG_DISABLE_METRICS=1
    # build-webkit runs check-win-cross-build-deps first. With everything above in place it asks
    # nothing. If something is missing it asks whether to download it, gets no answer here and
    # stops, which is intended: its download of the SDK would accept Microsoft's licence unasked.
    nice -n 19 ionice -c 3 perl Tools/Scripts/build-webkit "$@" </dev/null

    say "Built. What the installer needs (windows/package.ps1) should be in:"
    echo "  $output/Release/bin64/            WebKit2.dll, the three process programs, WebKit.resources"
    echo "  $output/Release/vcpkg_installed/x64-windows-webkit/bin/   the libraries they load"
    echo "Not built here: vcruntime140.dll, vcruntime140_1.dll and msvcp140.dll. Take them from"
    echo "the official build this repository already ships, or from Microsoft's redistributable."
    if [ -n "${R3D_GSTREAMER:-}" ]; then
        echo "Built with GStreamer: the installer must also carry GStreamer's DLLs from"
        echo "  $R3D_GSTREAMER/bin/ and its plugins from $R3D_GSTREAMER/lib/gstreamer-1.0/,"
        echo "and the browser must point GST_PLUGIN_SYSTEM_PATH_1_0 at the plugins before it"
        echo "starts WebKit. windows/package.ps1 does neither yet."
    fi
    # UNVERIFIED: both paths, and that nothing else has to be copied. Compare the list of files
    # with the official archive (windows/webkit-build.txt) before packaging.
}

case "$step" in
    tools) tools ;;
    source) get_source ;;
    sdk) sdk ;;
    runtime) runtime ;;
    vcpkg) vcpkg ;;
    build) tools; build ;;
    all) tools; get_source; sdk; runtime; vcpkg; build ;;
esac
