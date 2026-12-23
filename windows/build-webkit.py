#!/usr/bin/env python3
"""Builds WebKit's Windows port, with our patches, on one of GitHub's Windows machines.

usage: python windows\\build-webkit.py tools | source ROOT | configure ROOT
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
import shutil
import signal
import subprocess
import sys
import threading
import time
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
    # Video through GStreamer goes here, once its patch is in webkit-patches/ and the workflow
    # hands this script the GLib and GStreamer that gstreamer-windows.yml builds:
    # -DUSE_GSTREAMER=ON -DUSE_GSTREAMER_GL=OFF -DUSE_MEDIA_FOUNDATION=OFF -DENABLE_MEDIA_SOURCE=ON
    # and -DCMAKE_PREFIX_PATH=<that folder>. "Video through GStreamer" in the document has the rest.
]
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


def tools():
    """What compiles. A build tree made by other versions is not continued."""
    env = environment()
    return "\n".join([
        output(str(clang()), "--version").splitlines()[0],
        f"MSVC {env['VCTOOLSVERSION']}, Windows SDK {env['WINDOWSSDKVERSION'].strip(chr(92))}",
        f"{output('cmake', '--version').splitlines()[0]}, ninja {output('ninja', '--version')}",
        # The folder belongs to whoever made the machine, which git would refuse to read.
        f"vcpkg {output('git', '-c', 'safe.directory=*', '-C', env['VCPKG_ROOT'], 'rev-parse', 'HEAD')}",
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
    env = environment()
    env["PATH"] = f"{root / 'gperf' / 'bin'};{env['PATH']}"
    compiler = clang().as_posix()
    options = [
        "-DPORT=Win", "-DCMAKE_BUILD_TYPE=Release", "-DDEVELOPER_MODE=ON",
        f"-DCMAKE_C_COMPILER={compiler}", f"-DCMAKE_CXX_COMPILER={compiler}",
        f"-DCMAKE_TOOLCHAIN_FILE={Path(env['VCPKG_ROOT'], 'scripts', 'buildsystems', 'vcpkg.cmake').as_posix()}",
        "-DVCPKG_TARGET_TRIPLET=x64-windows-webkit", f"-DVCPKG_MANIFEST_FEATURES={VCPKG_FEATURES}",
        # vcpkg builds the libraries on its own drive, which on these machines is nearly full.
        f"-DVCPKG_INSTALL_OPTIONS=--x-buildtrees-root={(root / 'vcpkg').as_posix()}",
        *OPTIONS,
    ]
    # Ninja runs CMake again by itself when a CMake file has changed, but not when these have.
    asked = build / "configured-with.txt"
    if (build / "build.ninja").exists() and asked.exists() and asked.read_text(encoding="utf-8") == "\n".join(options):
        print("Configured already, with the same options.")
        return
    run("cmake", "-S", root / "src", "-B", build, "-G", "Ninja", *options, env=env)
    asked.write_text("\n".join(options), encoding="utf-8")


def build(root, minutes):
    """Runs ninja for at most so many minutes. Exits with 75 when there is more to build."""
    folder = root / "build"
    env = environment()
    env["PATH"] = f"{root / 'gperf' / 'bin'};{env['PATH']}"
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
        + f"Options: {' '.join(OPTIONS)}\nLibraries from vcpkg: {VCPKG_FEATURES}, at the versions vcpkg-configuration.json of that commit names.\n"
        f"Built with:\n{tools()}\nMicrosoft's C++ runtime: {runtime}\n"
    )
    folder.mkdir(parents=True, exist_ok=True)
    archive = folder / f"webkit-own-win-x86_64-{revision}.zip"
    # Every file dated 1980, so that the same files give the same archive and the same checksum.
    files = [("source.txt", about.encode())]
    files += [(Path("bin", file.relative_to(built)).as_posix(), file.read_bytes()) for file in sorted(built.rglob("*"))
              if file.is_file() and file.suffix not in (".ilk", ".pdb", ".lib", ".exp")]
    files += [(f"bin/{file.name}", file.read_bytes()) for file in sorted(runtime.glob("*.dll"))]
    with zipfile.ZipFile(archive, "w") as zip:
        for name, content in files:
            zip.writestr(zipfile.ZipInfo(name), content, zipfile.ZIP_DEFLATED, 9)
    print(about)
    print(f"{archive.name}: {archive.stat().st_size / 2**20:.1f} MB, sha256 {hashlib.sha256(archive.read_bytes()).hexdigest()}")


if __name__ == "__main__":
    step, arguments = sys.argv[1] if len(sys.argv) > 1 else "", sys.argv[2:]
    if step == "tools" and not arguments:
        print(tools())
    elif step in ("source", "configure", "keep") and len(arguments) == 1:
        {"source": source, "configure": configure, "keep": keep}[step](Path(arguments[0]))
    elif step == "build" and len(arguments) == 2:
        build(Path(arguments[0]), int(arguments[1]))
    elif step == "package" and len(arguments) == 2:
        package(Path(arguments[0]), Path(arguments[1]))
    else:
        sys.exit(__doc__)
