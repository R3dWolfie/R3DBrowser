#!/usr/bin/env python3
"""Builds WebKit's Windows port, with our patches, on one of GitHub's Windows machines.

usage: python windows\\build-webkit.py tools | source ROOT | media ROOT | configure ROOT
                                      | build ROOT MINUTES | package ROOT FOLDER | keep ROOT

.github/workflows/webkit-build-windows.yml runs these in order, and docs/WINDOWS-WEBKIT.md says
why each thing is done. ROOT holds src\\ (WebKit at the commit windows/webkit-build.txt names) and
build\\ (everything made from it). build\\ is handed from job to job, so that a later job compiles
only what has changed, and so that a build which takes longer than a job may run still ends:
"build" stops ninja after MINUTES and exits with 75, "keep" readies the tree for the hand-over,
and the next job goes on from there. Nothing here is specific to GitHub except that it expects
its Windows machines: Visual Studio, LLVM, CMake, Ninja, Perl, Ruby and vcpkg installed, and
gperf in "ROOT\\gperf".
"""
import ctypes
import hashlib
import os
import re
import shutil
import signal
import subprocess
import sys
import threading
import time
import urllib.request
import zipfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
OUT_OF_TIME = 75

# What differs from WebKit's official build, besides content rule lists:
# - No debugging information, which our first patch makes possible.
# - No API and layout tests: programs that test WebKit, a large part of the build, shipped by no one.
# - Not the two Swift features: a second back-forward list, written in Swift, which the official
#   build uses in place of the C++ one. It needs a Swift toolchain to build and 30 MB of Swift
#   libraries beside WebKit. Off, WebKit uses the C++ one, as it does wherever Swift is missing.
OPTIONS = [
    "-DENABLE_CONTENT_EXTENSIONS=ON",
    "-DNO_DEBUG_INFORMATION=ON",
    "-DENABLE_API_TESTS=OFF",
    "-DENABLE_LAYOUT_TESTS=OFF",
    "-DENABLE_BACK_FORWARD_LIST_SWIFT=OFF",
    "-DENABLE_IPC_TESTING_SWIFT=OFF",
    # Video and sound through GStreamer and not Media Foundation, which 0003-gstreamer-on-windows.patch
    # makes possible, and with it Media Source. `media` gets the GLib and GStreamer to build against.
    "-DUSE_GSTREAMER=ON",
    "-DENABLE_MEDIA_SOURCE=ON",
    # The sounds of games and chat sites, which 0014-web-audio-on-windows.patch makes work.
    "-DENABLE_WEB_AUDIO=ON",
    # Cameras, microphones and recording, which 0057 and 0058 make work, and calls (WebRTC), for which 0071 does.
    # The browser decides which sites find them: docs/CALLS.md.
    "-DENABLE_MEDIA_STREAM=ON",
    "-DENABLE_WEB_RTC=ON",
    "-DENABLE_MEDIA_RECORDER=ON",
    # The viewer for PDFs, which 0018-pdf-viewer-on-windows.patch lets find its files.
    "-DENABLE_PDFJS=ON",
    # A page saved whole, with its pictures and style sheets, in one .mhtml file, and such files shown.
    # The code is WebKit's own for every system, which only WebKitGTK and WPE switch on.
    "-DENABLE_MHTML=ON",
    # Game controllers, and canvases drawn by workers: 0063 and 0065 write the code they need and switch them on.
    # CMake has kept the old answer in a tree that is continued, though, and only hears another one from here.
    "-DENABLE_GAMEPAD=ON",
    "-DENABLE_OFFSCREEN_CANVAS=ON",
    "-DENABLE_OFFSCREEN_CANVAS_IN_WORKERS=ON",
]
# The linker, alone, is of a newer LLVM than the compiler. GLib and GStreamer are loaded late
# (0004), and the code lld-link puts before a function loaded late lost floating point arguments
# at that function's first call until LLVM 21 (https://llvm.org/bz52599): a page process crashed
# at its first seek. This is LLVM's own installer of 21.1.8, of which only lld-link.exe is taken.
LINKER = (
    "https://github.com/llvm/llvm-project/releases/download/llvmorg-21.1.8/LLVM-21.1.8-win64.exe",
    "7a5386c26497db1691f320121e5b113364dd0274b98e55f15f4dbc00c0450113",
)
# Assembles parts of libvpx, which encodes and decodes the pictures of a call. Only runs here.
ASSEMBLER = (
    "https://www.nasm.us/pub/nasm/releasebuilds/2.16.03/win64/nasm-2.16.03-win64.zip",
    "3ee4782247bcb874378d02f7eab4e294a84d3d15f3f6ee2de2f47a46aa7226e6",
)
# How that code begins as lld-link wrote it before the fix, and since: `check_thunks` looks for both.
OLD_THUNK = bytes.fromhex("51 52 41 50 41 51 48 83 EC 48 66 0F 7F 04 24")
NEW_THUNK = bytes.fromhex("48 89 4C 24 08 48 89 54 24 10 4C 89 44 24 18 4C 89 4C 24 20 48 83 EC 68 66 0F 7F 44 24 20")
# What Tools/Scripts/build-webkit asks vcpkg for when no feature is switched off.
VCPKG_FEATURES = "web;jpeg-xl;lcms;skia;woff2"


def pinned():
    """The revision and the commit that windows/webkit-build.txt names."""
    for line in (HERE / "webkit-build.txt").read_text(encoding="utf-8").splitlines():
        words = line.split()
        if words[:1] == ["revision"]:
            return words[1].split("@")[0], words[2].strip("(),")
    sys.exit("webkit-build.txt names no revision")


def patches():
    return sorted((HERE / "webkit-patches").glob("*.patch"))


def run(*command, **options):
    print("+", *command, flush=True)
    subprocess.run([str(word) for word in command], check=True, **options)


def output(*command, **options):
    return subprocess.run(command, check=True, capture_output=True, text=True, **options).stdout.strip()


def clang():
    """LLVM's own clang-cl. Visual Studio brings an older one, which its environment puts first."""
    return Path(os.environ["ProgramFiles"], "LLVM", "bin", "clang-cl.exe")


def named(file, name):
    """The address and the checksum that follow `name` in one of the files that name our downloads."""
    lines = (HERE / file).read_text(encoding="utf-8").splitlines()
    at = next(index for index, line in enumerate(lines) if line.split()[:1] == [name])
    return lines[at].split()[1], lines[at + 1].split()[1]


def media(root):
    """GLib and GStreamer to compile and link against, in build\\media: headers, import libraries
    and pkg-config files, and pkg-config itself. GLib is the one in the GTK bundle the browser
    ships, GStreamer the one gstreamer-windows.yml built against it. Only these two are taken out
    of the bundle: it also has zlib, libpng, HarfBuzz and more, in other versions than the ones
    WebKit gets from vcpkg, and their headers must not get in WebKit's way."""
    downloads = [named("webkit-build.txt", "GTK"), named("gstreamer-build.txt", "address")]
    folder = root / "build" / "media"
    stamp = folder / "made-from.txt"
    wanted = (
        "include/glib-2.0/", "lib/glib-2.0/include/", "include/gstreamer-1.0/", "lib/gstreamer-1.0/include/",
        "bin/pkg-config.exe", "bin/pkgconf-",
    )
    made_from = "".join(f"{address} {checksum}\n" for address, checksum in downloads) + "".join(f"{start}\n" for start in wanted)
    if stamp.exists() and stamp.read_text(encoding="utf-8") == made_from:
        print("GLib and GStreamer are there already.")
        return
    if folder.exists():
        shutil.rmtree(folder)
    libraries = ("glib-2.0", "gobject-2.0", "gio-2.0", "gmodule-2.0", "gthread-2.0", "gmodule-no-export-2.0", "intl")
    for address, checksum in downloads:
        archive = root / "downloads" / address.rsplit("/", 1)[1]
        archive.parent.mkdir(parents=True, exist_ok=True)
        if not address.startswith("https://"):
            sys.exit(f"{address} is not an https address")
        print(f"Downloading {address}", flush=True)
        with urllib.request.urlopen(address) as response, open(archive, "wb") as file:
            shutil.copyfileobj(response, file)
        if hashlib.sha256(archive.read_bytes()).hexdigest() != checksum:
            sys.exit(f"{address} is not the file that is named with it")
        with zipfile.ZipFile(archive) as zip:
            for entry in zip.infolist():
                name = entry.filename
                stem = name.rsplit("/", 1)[-1].rsplit(".", 1)[0]
                ours = stem in libraries or stem.startswith(("gst", "gstreamer-"))
                if entry.is_dir() or name.endswith(".pdb") or not (
                    name.startswith(wanted)
                    or (name.startswith("lib/") and name.count("/") == 1 and name.endswith(".lib") and ours)
                    or (name.startswith("lib/pkgconfig/") and ours)
                ):
                    continue
                file = folder / name
                file.parent.mkdir(parents=True, exist_ok=True)
                content = zip.read(entry)
                if name.endswith(".pc"):
                    # They name the folder they were built in, and libraries that only matter to
                    # whoever links GLib or GStreamer statically, which are not here to be found.
                    lines = content.decode("utf-8").splitlines()
                    lines = [f"prefix={folder.as_posix()}" if line.startswith("prefix=") else line for line in lines]
                    content = "\n".join(line for line in lines if not line.startswith(("Requires.private:", "Libs.private:"))).encode() + b"\n"
                file.write_bytes(content)
                # As old as in the archive, so that nothing looks changed when this is made again.
                seconds = time.mktime(entry.date_time + (0, 0, -1))
                os.utime(file, (seconds, seconds))
        archive.unlink()
    for name in ("include/glib-2.0/glib.h", "lib/glib-2.0/include/glibconfig.h", "include/gstreamer-1.0/gst/gst.h", "lib/glib-2.0.lib",
                 "lib/gstreamer-1.0.lib", "lib/gstvideo-1.0.lib", "lib/pkgconfig/gstreamer-1.0.pc", "lib/pkgconfig/glib-2.0.pc", "bin/pkg-config.exe"):
        if not (folder / name).exists():
            sys.exit(f"the downloads had no {name}")
    stamp.write_text(made_from, encoding="utf-8")
    print(f"GLib and GStreamer are in {folder}: {sum(1 for file in folder.rglob('*') if file.is_file())} files")


def training():
    """Whether this build is to count what it does, to make a profile for the others with."""
    return os.environ.get("WEBKIT_TRAINING") == "true"


def profile(root):
    """What such a build counted, as webkit-profile.txt names it, or nothing. The compiler goes by it:
    what runs often is made fast, and what hardly runs small. The file is named after its content, so
    that with another one everything is compiled again."""
    if training() or not (HERE / "webkit-profile.txt").exists():
        return None
    address, checksum = named("webkit-profile.txt", "profile")
    file = root / "build" / "profile" / f"{checksum[:16]}.profdata"
    if not file.exists():
        file.parent.mkdir(parents=True, exist_ok=True)
        if not address.startswith("https://"):
            sys.exit(f"{address} is not an https address")
        print(f"Downloading {address}", flush=True)
        with urllib.request.urlopen(address) as response:
            content = response.read()
        if hashlib.sha256(content).hexdigest() != checksum:
            sys.exit(f"{address} is not the file that is named with it")
        file.write_bytes(content)
    return file


def assembler(root):
    """nasm.exe of the NASM that ASSEMBLER names, in build\\nasm, where it is kept with the tree."""
    address, checksum = ASSEMBLER
    folder = root / "build" / "nasm"
    program, stamp = folder / "nasm.exe", folder / "made-from.txt"
    if program.exists() and stamp.exists() and stamp.read_text(encoding="utf-8") == f"{address} {checksum}\n":
        return program
    print(f"Downloading {address}", flush=True)
    with urllib.request.urlopen(address) as response:
        content = response.read()
    if hashlib.sha256(content).hexdigest() != checksum:
        sys.exit(f"{address} is not the file that is named with it")
    archive = root / "nasm.zip"
    archive.write_bytes(content)
    folder.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(archive) as files:
        name = next(name for name in files.namelist() if name.endswith("/nasm.exe"))
        program.write_bytes(files.read(name))
    archive.unlink()
    stamp.write_text(f"{address} {checksum}\n", encoding="utf-8")
    print(f"The assembler is {output(str(program), '-v')}")
    return program


def linker(root):
    """lld-link of the LLVM that LINKER names, in build\\linker, where it is kept with the tree."""
    address, checksum = LINKER
    folder = root / "build" / "linker"
    program, stamp = folder / "lld-link.exe", folder / "made-from.txt"
    if program.exists() and stamp.exists() and stamp.read_text(encoding="utf-8") == f"{address} {checksum}\n":
        return program
    if folder.exists():
        shutil.rmtree(folder)
    installer = root / "downloads" / address.rsplit("/", 1)[1]
    installer.parent.mkdir(parents=True, exist_ok=True)
    print(f"Downloading {address}", flush=True)
    with urllib.request.urlopen(address) as response, open(installer, "wb") as file:
        shutil.copyfileobj(response, file)
    found = hashlib.sha256()
    with open(installer, "rb") as file:
        while piece := file.read(1 << 20):
            found.update(piece)
    if found.hexdigest() != checksum:
        sys.exit(f"{address} is not the file that is named with it")
    # The installer is an archive to 7-Zip, which these machines have. Nothing of it is run.
    run("7z", "e", "-y", f"-o{folder}", installer, "bin/lld-link.exe", stdout=subprocess.DEVNULL)
    installer.unlink()
    if not program.exists():
        sys.exit("the installer had no bin/lld-link.exe")
    stamp.write_text(f"{address} {checksum}\n", encoding="utf-8")
    print(f"The linker is {output(str(program), '--version')}, {program.stat().st_size / 2**20:.0f} MB")
    return program


def use_linker(build, program):
    """CMake notes the linker it found beside the compiler when a tree is first configured, and
    goes by its notes from then on, whatever CMAKE_LINKER says. In a tree that is continued the
    notes are corrected. Says whether that was needed: then CMake has to run again."""
    corrected = False
    for notes in build.glob("CMakeFiles/*/CMake*Compiler.cmake"):
        text = notes.read_text(encoding="utf-8")
        with_ours = re.sub(r'set\(CMAKE_LINKER "[^"]*"\)', lambda found: f'set(CMAKE_LINKER "{program.as_posix()}")', text)
        if with_ours != text:
            notes.write_text(with_ours, encoding="utf-8")
            corrected = True
    return corrected


def check_thunks(built):
    """Fails if a library or program was linked by an lld-link that loses arguments on the way
    to a function loaded late, and if WebKit2.dll, which has such functions, lacks the code of
    one that does not."""
    old = [file.name for file in sorted(built.rglob("*")) if file.suffix in (".dll", ".exe") and OLD_THUNK in file.read_bytes()]
    if old:
        sys.exit(f"linked by an lld-link before LLVM 21, whose code before a function loaded late loses arguments: {', '.join(old)}")
    if NEW_THUNK not in (built / "WebKit2.dll").read_bytes():
        sys.exit("WebKit2.dll has no code of the kind LLVM 21's lld-link puts before a function loaded late")
    return "No library or program has the code lld-link put before a function loaded late until LLVM 21; WebKit2.dll has the one it puts there since."


def environment():
    """The environment of a Visual Studio command prompt, as WebKit's instructions ask for."""
    vswhere = Path(os.environ["ProgramFiles(x86)"], "Microsoft Visual Studio", "Installer", "vswhere.exe")
    studio = output(str(vswhere), "-latest", "-products", "*", "-property", "installationPath")
    # One string, so that Python leaves its quotes alone.
    lines = subprocess.run(
        f'call "{studio}\\VC\\Auxiliary\\Build\\vcvars64.bat" >nul && set', shell=True, check=True, capture_output=True, text=True
    ).stdout
    # In capitals, as Windows does not care and "Path" is spelt in more than one way.
    env = {name.upper(): value for name, value in (line.split("=", 1) for line in lines.splitlines() if "=" in line)}
    env["VCPKG_ROOT"] = os.environ["VCPKG_INSTALLATION_ROOT"]
    env["VCPKG_DISABLE_METRICS"] = "1"
    env["WK_USE_CCACHE"] = "NO"
    return env


def building(root):
    """The environment CMake and Ninja run in: with gperf, and with pkg-config looking in `media`."""
    env = environment()
    env["PATH"] = f"{root / 'gperf' / 'bin'};{env['PATH']}"
    env["PKG_CONFIG_PATH"] = (root / "build" / "media" / "lib" / "pkgconfig").as_posix()
    if training():
        # What counts is a library of the compiler's, which every object asks the linker for.
        found = list((clang().parent.parent / "lib" / "clang").glob("*/lib/windows/clang_rt.profile-x86_64.lib"))
        if len(found) != 1:
            sys.exit(f"the compiler comes with {len(found)} libraries that count")
        env["LIB"] = f"{env['LIB']};{found[0].parent}"
    return env


def tools():
    """What compiles. A build tree made by other versions is not continued."""
    env = environment()
    return "\n".join([
        output(str(clang()), "--version").splitlines()[0],
        f"MSVC {env['VCTOOLSVERSION']}, Windows SDK {env['WINDOWSSDKVERSION'].strip(chr(92))}",
        f"{output('cmake', '--version').splitlines()[0]}, ninja {output('ninja', '--version')}",
        # The folder belongs to whoever made the machine, which git would refuse to read.
        f"vcpkg {output('git', '-c', 'safe.directory=*', '-C', env['VCPKG_ROOT'], 'rev-parse', 'HEAD')}",
        *(["counting what it does"] if training() else []),
    ])


def links(folder):
    """Every link in the build tree, with what it points to."""
    found, folders = [], [folder]
    while folders:
        with os.scandir(folders.pop()) as entries:
            for entry in entries:
                if entry.is_symlink():
                    found.append((entry.path, os.readlink(entry.path)))
                elif entry.is_dir():
                    folders.append(entry.path)
    return found


def keep(root):
    """Takes the links out of the build tree before it is handed on, and lists them. The build
    reaches WebKit's headers through thousands of links, and the archive that carries the tree to
    the next job brings a link back as something that cannot even be removed. `source` makes them
    again, as old as they were: ninja looks at the age of the link, not of what it points to."""
    listed = links(root / "build")
    lines = [f"{path}\n{target}\n{int(os.lstat(path).st_mtime)}\n" for path, target in listed]
    (root / "build" / "links.txt").write_text("".join(lines), encoding="utf-8")
    for path, _ in listed:
        os.unlink(path)
    print(f"Took {len(listed)} links out of the build tree")


def restore_links(root):
    listed = root / "build" / "links.txt"
    if not listed.exists():
        return
    windows = ctypes.windll.kernel32
    windows.CreateFileW.restype = ctypes.c_void_p
    lines = listed.read_text(encoding="utf-8").splitlines()
    for path, target, seconds in zip(lines[::3], lines[1::3], lines[2::3]):
        # A link written "\\?\D:\..." is read back that way, and only made again without it.
        target = target.removeprefix("\\\\?\\")
        os.symlink(target, path, target_is_directory=Path(path).parent.joinpath(target).is_dir())
        # Python cannot set the time of a link itself on Windows. Opened for writing attributes,
        # as a link and not as what it points to, also when that is a folder.
        link = windows.CreateFileW(path, 0x100, 7, None, 3, 0x02000000 | 0x00200000, None)
        time = ctypes.c_ulonglong((int(seconds) + 11644473600) * 10_000_000)  # Counted from 1601.
        if link in (None, ctypes.c_void_p(-1).value) or not windows.SetFileTime(ctypes.c_void_p(link), None, None, ctypes.byref(time)):
            sys.exit(f"could not set the time of the link {path}")
        windows.CloseHandle(ctypes.c_void_p(link))
    listed.unlink()
    print(f"Made {len(lines) // 3} links in the build tree again")


def source(root):
    """WebKit at the pinned commit, with our patches, looking as old as it did to the last job."""
    revision, commit = pinned()
    src = root / "src"
    src.mkdir(parents=True)
    git = ["git", "-C", src, "-c", "core.autocrlf=false", "-c", "core.longpaths=true", "-c", "advice.detachedHead=false"]
    run("git", "init", "-q", src)
    run(*git, "remote", "add", "origin", "https://github.com/WebKit/WebKit")
    run(*git, "config", "remote.origin.promisor", "true")
    run(*git, "config", "remote.origin.partialclonefilter", "blob:none")
    # Only the files of this one commit, and none of the tests: a few minutes instead of an hour.
    run(*git, "sparse-checkout", "set", "--cone", "Source", "Tools", "WebKitLibraries")
    run(*git, "fetch", "-q", "--depth", "1", "--filter=blob:none", "origin", commit)
    run(*git, "checkout", "-q", "FETCH_HEAD")
    for patch in patches():
        run(*git, "apply", "--index", patch)

    # Ninja builds again whatever is older than the file it is made from, and a fresh checkout
    # makes every file new. So each file is given the time at which its content was first seen,
    # kept in a list beside the build: a file that has not changed looks untouched, and one that a
    # new patch or a new commit changed is newer than everything made from it. Whole seconds,
    # because that is all an archive of the build keeps.
    listed = root / "build" / "source-times.txt"
    seen = {}
    if listed.exists():
        for line in listed.read_text(encoding="utf-8").splitlines():
            content, seconds, path = line.split(" ", 2)
            seen[path] = (content, int(seconds))
    lines, changed = [], 0
    for line in output(*map(str, git), "-c", "core.quotepath=false", "ls-files", "-s", encoding="utf-8").splitlines():
        content, path = line.split()[1], line.split("\t", 1)[1]
        file = src / path
        if not file.exists():
            continue  # One of the tests, which are listed but not checked out.
        was, seconds = seen.get(path, ("", 0))
        if was != content:
            seconds = int(file.stat().st_mtime)
            changed += 1
        os.utime(file, (seconds, seconds))
        lines.append(f"{content} {seconds} {path}")
    listed.parent.mkdir(exist_ok=True)
    listed.write_text("\n".join(lines) + "\n", encoding="utf-8")
    print(f"WebKit {revision}@main with {len(patches())} patches: {len(lines)} files, {changed} new or changed")
    restore_links(root)


def configure(root):
    """As Tools/Scripts/build-webkit --win --release does it, which also only does it once."""
    build = root / "build"
    env = building(root)
    compiler = clang().as_posix()
    link = linker(root)
    options = [
        "-DPORT=Win", "-DCMAKE_BUILD_TYPE=Release", "-DDEVELOPER_MODE=ON",
        f"-DCMAKE_C_COMPILER={compiler}", f"-DCMAKE_CXX_COMPILER={compiler}",
        f"-DCMAKE_LINKER={link.as_posix()}",
        f"-DCMAKE_ASM_NASM_COMPILER={assembler(root).as_posix()}",
        # Libraries of what the compiler hands on for the linker to optimize need its own archiver.
        f"-DCMAKE_AR={clang().with_name('llvm-lib.exe').as_posix()}",
        f"-DCMAKE_TOOLCHAIN_FILE={Path(env['VCPKG_ROOT'], 'scripts', 'buildsystems', 'vcpkg.cmake').as_posix()}",
        "-DVCPKG_TARGET_TRIPLET=x64-windows-webkit", f"-DVCPKG_MANIFEST_FEATURES={VCPKG_FEATURES}",
        # vcpkg builds the libraries on its own drive, which on these machines is nearly full.
        f"-DVCPKG_INSTALL_OPTIONS=--x-buildtrees-root={(root / 'vcpkg').as_posix()}",
        # GLib and GStreamer are found through pkg-config, and nothing else is: WebKit asks it for
        # vcpkg's libraries too, has always got no answer on these machines, and finds them itself.
        f"-DPKG_CONFIG_EXECUTABLE={(build / 'media' / 'bin' / 'pkg-config.exe').as_posix()}",
        "-DPKG_CONFIG_USE_CMAKE_PREFIX_PATH=OFF",
        *OPTIONS,
    ]
    if training():
        options.append("-DENABLE_LLVM_PROFILE_GENERATION=ON")
    else:
        # Each library is optimized as a whole while it is linked, not file by file: 7 % in Speedometer 3.1.
        options.append("-DLTO_MODE=thin")
        if counted := profile(root):
            options += ["-DUSE_PGO_PROFILE=ON", f"-DPGO_PROFILE_PATH={counted.as_posix()}"]
    # Ninja runs CMake again by itself when a CMake file has changed, but not when these have.
    asked = build / "configured-with.txt"
    corrected = use_linker(build, link)
    if not corrected and (build / "build.ninja").exists() and asked.exists() and asked.read_text(encoding="utf-8") == "\n".join(options):
        print("Configured already, with the same options.")
        return
    run("cmake", "-S", root / "src", "-B", build, "-G", "Ninja", *options, env=env)
    asked.write_text("\n".join(options), encoding="utf-8")


def build(root, minutes):
    """Runs ninja for at most so many minutes. Exits with 75 when there is more to build."""
    folder = root / "build"
    env = building(root)
    # Ninja can only be asked to stop through a console, and a job may have none.
    ctypes.windll.kernel32.AllocConsole()
    jobs = (os.cpu_count() or 4) + 1
    # "-k 0": after a failure ninja builds all it still can, so that one run shows every error.
    ninja = subprocess.Popen(
        ["ninja", "-C", str(folder), "-j", str(jobs), "-k", "0"], env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        encoding="utf-8", errors="replace", creationflags=subprocess.CREATE_NEW_PROCESS_GROUP,
    )

    def show():
        # Everything goes to a file. The job's log gets a line of progress now and then, and all
        # that follows a failure, so that the failure can be found in it.
        failed, count = False, 0
        with open(root / "ninja.log", "a", encoding="utf-8") as log:
            for line in ninja.stdout:
                log.write(line)
                if line.startswith("["):
                    failed, count = False, count + 1
                    if count % 250 == 1:
                        print(line.rstrip()[:200], flush=True)
                elif failed or line.startswith(("FAILED:", "ninja:", "CMake", "--")):
                    failed = failed or line.startswith("FAILED:")
                    print(line.rstrip(), flush=True)

    reader = threading.Thread(target=show)
    reader.start()
    try:
        code = ninja.wait(timeout=minutes * 60)
    except subprocess.TimeoutExpired:
        print(f"== {minutes} minutes are over: asking ninja to stop. The next job goes on from here.", flush=True)
        stopped = time.time()
        try:
            # As Ctrl+C would: ninja stops its compilers and removes what they left half made.
            ninja.send_signal(signal.CTRL_BREAK_EVENT)
            ninja.wait(timeout=300)
        except (OSError, subprocess.TimeoutExpired):
            print("== ninja did not stop: ending it, and removing what was being written.", flush=True)
            subprocess.run(["taskkill", "/T", "/F", "/PID", str(ninja.pid)])
            ninja.wait()
            for file in folder.rglob("*"):
                if file.suffix in (".obj", ".lib", ".dll", ".exe", ".res", ".pch") and file.stat().st_mtime > stopped - 600:
                    file.unlink()
        time.sleep(10)  # What ninja stopped may take a moment to let go of its files.
        code = OUT_OF_TIME
    reader.join()
    sys.exit(code)


def package(root, folder):
    """The same layout as the archive WebKit's own build server makes: everything under bin\\."""
    revision, commit = pinned()
    built = root / "build" / "bin"
    for name in ("WebKit2.dll", "WebKitWebProcess.exe", "WebKitNetworkProcess.exe", "WebKitGPUProcess.exe", "libEGL.dll", "libGLESv2.dll"):
        if not (built / name).exists():
            sys.exit(f"the build made no {name}")
    checked = check_thunks(built)
    env = environment()
    # Microsoft's C++ runtime, from the redistributable folder of the Visual Studio that compiled
    # this: code built with one version of its headers needs a runtime at least as new. The
    # official archive carries the same files, from its own compiler.
    runtime = sorted(Path(env["VCTOOLSREDISTDIR"], "x64").glob("Microsoft.VC*.CRT"))[-1]
    about = (
        f"WebKit {revision}@main for Windows, built for R3DBrowser.\n"
        f"Source: https://github.com/WebKit/WebKit/tree/{commit}\n"
        f"Patches, from windows/webkit-patches/ of https://github.com/R3dWolfie/R3DBrowser, in this order:\n"
        + "".join(f"  {patch.name}  sha256 {hashlib.sha256(patch.read_bytes()).hexdigest()}\n" for patch in patches())
        + f"Options: {' '.join(OPTIONS)}{'' if training() else ' -DLTO_MODE=thin'}\nLibraries from vcpkg: {VCPKG_FEATURES}, at the versions vcpkg-configuration.json of that commit names.\n"
        f"GLib, from {' sha256 '.join(named('webkit-build.txt', 'GTK'))}\n"
        f"GStreamer, from {' sha256 '.join(named('gstreamer-build.txt', 'address'))}\n"
        "Neither is in this archive: it needs their libraries beside it, of these very builds.\n"
        + (f"Compiled by a profile, from {' sha256 '.join(named('webkit-profile.txt', 'profile'))}\n" if profile(root) else "") +
        f"Built with:\n{tools()}\nMicrosoft's C++ runtime: {runtime}\n"
        f"Linked with: {output(str(linker(root)), '--version')}, from {' sha256 '.join(LINKER)}\n{checked}\n"
    )
    folder.mkdir(parents=True, exist_ok=True)
    archive = folder / f"webkit-own-win-x86_64-{revision}.zip"
    # Every file dated 1980, so that the same files give the same archive and the same checksum.
    files = [("source.txt", about.encode())]
    files += [(Path("bin", file.relative_to(built)).as_posix(), file.read_bytes()) for file in sorted(built.rglob("*"))
              if file.is_file() and file.suffix not in (".ilk", ".pdb", ".lib", ".exp")]
    files += [(f"bin/{file.name}", file.read_bytes()) for file in sorted(runtime.glob("*.dll"))]
    # PDF.js, as WebKit's source has it, and what WebKit adds to it.
    sources = root / "src" / "Source"
    for start, place in ((sources / "ThirdParty/pdfjs", ""), (sources / "WebCore/Modules/pdfjs-extras", "extras")):
        wanted = [file for file in sorted(start.rglob("*")) if file.is_file() and file.suffix not in (".cmake", ".webkit")]
        files += [(Path("bin/WebKit.resources/pdfjs", place, file.relative_to(start)).as_posix(), file.read_bytes()) for file in wanted]
    with zipfile.ZipFile(archive, "w") as zip:
        for name, content in files:
            zip.writestr(zipfile.ZipInfo(name), content, zipfile.ZIP_DEFLATED, 9)
    print(about)
    print(f"{archive.name}: {archive.stat().st_size / 2**20:.1f} MB, sha256 {hashlib.sha256(archive.read_bytes()).hexdigest()}")


if __name__ == "__main__":
    step, arguments = sys.argv[1] if len(sys.argv) > 1 else "", sys.argv[2:]
    if step == "tools" and not arguments:
        print(tools())
    elif step in ("source", "media", "configure", "keep") and len(arguments) == 1:
        {"source": source, "media": media, "configure": configure, "keep": keep}[step](Path(arguments[0]))
    elif step == "build" and len(arguments) == 2:
        build(Path(arguments[0]), int(arguments[1]))
    elif step == "package" and len(arguments) == 2:
        package(Path(arguments[0]), Path(arguments[1]))
    else:
        sys.exit(__doc__)
