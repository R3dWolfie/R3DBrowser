# Our own WebKit for Windows

Researched on 22 December 2026, before building anything. The owner has decided that R3DBrowser for
Windows ships its own build of WebKit's Windows port. This says what that build can and cannot give,
how to make it, and what it costs to keep.

Everything was read from WebKit's source at the commit the Windows version is pinned to,
330696@main (`a37536415be76536016ddacf4fd16a02b289367c`, `windows/webkit-build.txt`), and from
WebKit's bug tracker. Paths below are in WebKit at that commit:
`https://github.com/WebKit/WebKit/blob/a37536415be76536016ddacf4fd16a02b289367c/<path>`.
**Nothing was built or run.** This computer has no clang, lld, ninja, ruby or gperf. Where a
statement could not be settled from source, it says so.

## Summary

| Question | Answer |
|---|---|
| YouTube video, by switching Media Source on | **No.** The Windows port has no Media Source code at all. Switching it on does not even compile. It needs a new media backend: months of work, not a build option. |
| Ad blocking, by switching content extensions on | **Very likely yes.** The code is shared with Linux and has its Windows pieces. The C functions are there. Nobody upstream builds it on Windows, so expect small fixes. |
| Building on this Linux machine | **Yes, supported upstream** since March 2026 (bug 282276). Needs one `pacman` command and Microsoft's licence for the Windows SDK. Roughly 2 to 4 hours the first time. |
| Building on GitHub's Windows machines | Possible but poor: a cold build does not fit in 6 hours on 4 cores, so it needs several jobs and a compiler cache. Keep as a fallback. |
| Sandbox | Nothing upstream, no bug open. The way processes pass handles to each other must change first. A first useful step is about 1 to 2 months. |
| Missing C functions | All four gaps are still missing. Two can be done with an injected bundle and no patch; cookies and URL schemes need small patches. |
| Keeping it current | Monthly, at the commit WebKit's own Windows builder last passed, plus an early rebuild when a WebKit security advisory names a bug used in attacks. |

**The main finding is about video.** The decision to build our own WebKit was taken partly so that
YouTube plays. A build alone does not do that. It does give ad blocking, the missing C functions,
and a place to put a sandbox and, later, a video backend. The owner should read "Video" before any
CPU time is spent.

## 1. Video

### What is there

- The Windows port has one media player, `MediaPlayerPrivateMediaFoundation`
  (`Source/WebCore/platform/graphics/win/MediaPlayerPrivateMediaFoundation.cpp`, 3,016 lines). It
  is the only one registered on Windows (`Source/WebCore/platform/graphics/MediaPlayer.cpp`, the
  `USE(MEDIA_FOUNDATION)` branch; `Source/cmake/OptionsWin.cmake` sets `USE_MEDIA_FOUNDATION` to
  `ENABLE_VIDEO` and never mentions GStreamer).
- It plays a file by address. It hands the address to Windows (`MFCreateSourceResolver`, then
  `BeginCreateObjectFromURL`) and Windows fetches and plays it. So the download does not go through
  WebKit's own network code.
- It says it supports `video/mp4` plus whatever `MFGetSupportedMimeTypes` returns.
- It contains no Media Source code: neither the file nor its header mentions `MEDIA_SOURCE`,
  `MediaSourcePrivate` or `SourceBufferPrivate`, and no class for Windows derives from the last
  two anywhere in `Source/WebCore/platform`.

### What happens if Media Source is switched on

It does not compile. With `ENABLE(MEDIA_SOURCE)`, every player must implement
`load(const URL&, const LoadOptions&, MediaSourcePrivateClient&)`, which is pure virtual
(`Source/WebCore/platform/graphics/MediaPlayerPrivate.h`, line 67). The Media Foundation player
does not. A stub would make it compile and then every Media Source video would fail to load.

Besides a mock for tests, Media Source backends exist for two families only: Apple's
(`platform/graphics/avfoundation`) and
GStreamer's (`platform/graphics/gstreamer/mse`, about 5,600 lines). A search of WebKit's bug
tracker and commit log found no bug, patch or branch for Media Source on Windows. The Media
Foundation player itself was last touched in December 2024 (`d53d3e61ec`), and before that in 2022.
The pinned commit is five days old; nothing newer changes this.

### Routes to YouTube, smallest first

None is small. Sizes are estimates from reading code, not from doing it.

1. **A Media Source backend on Media Foundation.** New classes for Windows beside the existing
   player: one for the source, one for each buffer, and playback that takes samples from WebKit
   and not from an address. WebKit's shared code (`SourceBufferPrivate.cpp`) keeps the buffered
   samples, so the Windows code must split the bytes a page appends into samples (fragmented MP4 and
   WebM), then feed them to Windows' decoders and renderers. For scale: GStreamer's equivalent is
   5,600 lines and leans on GStreamer for the splitting. Expect 6,000 to 10,000 lines of C++ and
   **three to six months** for someone who has to learn both Media Foundation and WebKit's media
   code. It could be offered upstream, which would end the cost of carrying it. Whether Windows'
   own Media Source interfaces (`IMFMediaEngine` with `IMFMediaSourceExtension`, which old Edge
   used) could shorten this was not settled: they want the raw bytes and do their own buffering,
   which does not fit WebKit's shared code.
2. **GStreamer on Windows.** WebKit's Linux backend, which has Media Source, Web Audio and its own
   decoders, so it would not depend on what Windows has installed. The Windows port dropped
   GStreamer in 2014 (bugs 132358 and 135766). The backend uses GLib throughout (25 of the 61 files
   in `platform/graphics/gstreamer` include it directly) and the Windows port is not a GLib port.
   Our browser already ships GLib with GTK, which helps a little. Size unknown; at least weeks of
   build and porting work with no upstream support, and tens of megabytes more in the installer.
   GStreamer is LGPL, as WebKit is, which is outside the licences the project otherwise allows:
   the owner's decision.
3. **No Media Source: have YouTube play a plain file.** Nothing in WebKit to change. Whether
   YouTube still offers a plain MP4 to a desktop browser without Media Source cannot be settled
   from source. The preview showed its videos do not play (docs/PLATFORMS.md), and the reason was
   not recorded. Worth one hour with the developer tools on a Windows PC before choosing between 1
   and 2, because it tells us whether simple video works at all in this player.

### Codecs and what the user's PC needs

This follows from the player using Windows' decoders, and from Microsoft's documentation, not from
a test.

- **H.264 and AAC**: part of Windows. These are enough for YouTube at up to 1080p, if a Media
  Source backend exists.
- **VP9, AV1, Opus, WebM**: come from Store packages (VP9 Video Extensions, AV1 Video Extension,
  Web Media Extensions). Most Windows 10 and 11 installs have them; some do not, and Windows
  Server and stripped installs never do. A backend can simply not offer what is not installed, and
  YouTube then serves H.264.
- **Windows "N" editions** have no Media Foundation until the user installs Microsoft's Media
  Feature Pack. WebKit loads `mf.dll` late for that reason (bug 213330) and, without it, registers
  no player at all (`isAvailable()` in the player). So on N editions there is **no video or audio
  of any kind**, today and after route 1. Only route 2 would work there.
- Web Audio is off on Windows too (`ENABLE_WEB_AUDIO` in `OptionsWin.cmake`) and has no Windows
  backend. Sites that need it stay broken on every route except 2.

## 2. Ad blocking

It should work. This is the strongest reason to make our own build now.

- `ENABLE_CONTENT_EXTENSIONS` is off by default and switched on only by the Apple, GTK and WPE
  ports (`Source/cmake/WebKitFeatures.cmake`, `OptionsGTK.cmake`, `OptionsWPE.cmake`). Windows
  leaves it off, which is why the official build blocks nothing.
- The engine has nothing specific to a system in it (`Source/WebCore/contentextensions`; the only
  platform check is for Apple's internal SDK). Its WebKit side is in the list of files every port
  compiles (`Source/WebKit/Sources.txt`: `APIContentRuleListStore.cpp`,
  `WebCompiledContentRuleList.cpp`, `NetworkContentRuleListManager.cpp`,
  `WKUserContentExtensionStoreRef.cpp`).
- The store writes a compiled list to a file, maps it into memory and shares it with page
  processes. Each of those has a Windows implementation: `Source/WTF/wtf/win/FileHandleWin.cpp` and
  `MappedFileDataWin.cpp`, `Source/WebKit/NetworkProcess/cache/NetworkCacheDataCurl.cpp`
  (`tryCreateSharedMemory`, the Windows half), `Source/WebCore/platform/win/SharedMemoryWin.cpp`.
- The C functions are present and call the real thing when the feature is on:
  `WKUserContentExtensionStoreCreate`, `...Compile`, `...Lookup`, `...Remove`
  (`Source/WebKit/UIProcess/API/C/WKUserContentExtensionStoreRef.h`),
  `WKUserContentControllerAddUserContentFilter` and `...RemoveAllUserContentFilters`
  (`WKUserContentControllerRef.h`), and `WKPageConfigurationSetUserContentController`. There is no
  C function to remove one filter; remove all and add the rest again.
- The JSON is the format `convert` in `src/blocker.rs` already writes, so the filter code is shared
  with Linux.

Not confirmed, because no WebKit builder compiles this on Windows and no bug mentions it:

- That it compiles with clang for Windows without touching anything. Expect at most small fixes.
- **Replacing a list that is in use.** The store deletes the old file and moves the new one into
  place (`APIContentRuleListStore.cpp`, around line 455). Windows refuses to delete or replace a
  file that is mapped. Give every compiled list a new name (for example, with a hash of its rules)
  and remove old names at the next start. That avoids the question.

## 3. Building

### On this machine, cross-compiled (recommended)

Upstream supports this: bug 282276, landed as 309008@main on 10 March 2026. The compiler is
`clang-cl` and the linker `lld-link`, both from LLVM; no Microsoft compiler is involved.
`Tools/Scripts/build-webkit --win --release` on Linux does the following
(`Tools/Scripts/build-webkit`, `Tools/Scripts/webkitdirs.pm`,
`Tools/Scripts/check-win-cross-build-deps`, `Source/cmake/OptionsMSVC.cmake`,
`WebKitLibraries/triplets/x64-windows-webkit.cmake`, `WebKitLibraries/toolchains/windows-cross.cmake`):

1. Checks for the tools, and offers to download what is missing into `WebKitLibraries/windows/`.
2. **Windows SDK and Microsoft's C runtime: through xwin** 0.7.0
   (<https://github.com/Jake-Shadle/xwin>, MIT or Apache-2.0), which downloads them from
   Microsoft's servers. WebKit's script passes `--accept-license` for you without showing the
   licence. That licence is Microsoft's, for the Visual Studio Build Tools
   (<https://go.microsoft.com/fwlink/?LinkId=2086102>). Accepting it is the owner's decision; our
   script refuses to download until told to.
3. One library of clang's for Windows (`clang_rt.builtins-x86_64.lib`), taken out of LLVM's Windows
   release (Apache-2.0 with the LLVM exception).
4. **vcpkg** (MIT) builds the libraries WebKit needs, for Windows, with the same compiler: ICU,
   curl with HTTP/3, LibreSSL, libxml2, libxslt, SQLite, libjpeg-turbo, libpng, libwebp, HarfBuzz,
   brotli, woff2, libjxl, lcms, zlib (`vcpkg.json`, `vcpkg-configuration.json`). These are the
   libraries already inside the official build we ship.
5. Configures with CMake and builds with ninja.

**Arch packages:** `clang lld llvm ninja cmake ruby gperf ccache zstd`. cmake, perl, python and git
are here already. ccache is optional and makes the monthly rebuild much cheaper; WebKit uses it by
itself when it is installed (`Source/cmake/WebKitCCache.cmake`).

**The one known snag on Arch.** WebKit's scripts name the tools as Debian's LLVM 20 packages do:
`clang-cl-20`, `lld-link-20`, `/usr/bin/llvm-lib-20` and so on, in three files. Arch has LLVM
23.1.7 under plain names. Our script rewrites those names in its own copy of the source; no links
in `/usr/bin` are needed. Whether LLVM 23 compiles a WebKit that upstream builds with LLVM 20 is
**not confirmed**. Warnings are not errors on Windows (`Source/cmake/WebKitCompilerFlags.cmake`,
line 166), which helps, but a newer compiler can still reject code. If it does, the fallback is
LLVM 20 from LLVM's own Linux release in a folder of its own, not a system package.

**CMake options** (given through `--cmakeargs`):

- `-DENABLE_CONTENT_EXTENSIONS=ON`
- `-DENABLE_API_TESTS=OFF -DENABLE_LAYOUT_TESTS=OFF`: both are on by default on Windows and are
  large.
- Not `-DENABLE_MEDIA_SOURCE=ON`, until a backend exists (section 1).
- Release flags without `/Z7`. WebKit's toolchain file puts debug information into every object
  file of a release build, which multiplies disk and memory. We do not ship debug files.

`build-webkit` itself adds `-DPORT=Win`, the vcpkg toolchain file, the triplet, the SDK paths and
`-DDEVELOPER_MODE=ON`.

**Estimates**, from the size of the Linux build and not measured:

| | First build | Monthly rebuild with ccache |
|---|---|---|
| Time, 8 jobs at low priority | 2 to 4 hours, plus 20 to 40 minutes for vcpkg's libraries | 30 to 90 minutes, depending on how much of WebKit changed |
| Memory | up to 2 GB a job, and 6 to 10 GB for the final link: 16 GB free is comfortable with 8 jobs | the same |
| Disk | 25 to 40 GB without debug information (source 3 GB, SDK 1 to 2 GB, vcpkg 5 GB, build 15 to 30 GB), more than double with it | plus the cache, 10 to 20 GB |

This machine has 20 threads, 31 GB of memory and 330 GB free. All 20 threads would be faster but
can exhaust memory while the owner is using the computer; 8 is the safe default.

**Does it run Windows programs during the build?** It must not, on this machine. Upstream's support
exists precisely so that it does not, and the scripts contain no call to Wine. Not confirmed for
every library vcpkg builds; if one tries to run a tool it has just built, that step fails and is
visible.

**What the build does not produce:** `vcruntime140.dll`, `vcruntime140_1.dll` and `msvcp140.dll`,
which the installer copies beside WebKit (`windows/package.ps1`). xwin fetches what is needed to
link, not the files to ship. Keep taking them from the official build or from Microsoft's
redistributable.

### On GitHub's Windows machines

Possible, not recommended.

- A native build needs Visual Studio's SDK (on the runner), LLVM, ninja, Perl, Python, Ruby, gperf
  and vcpkg with `VCPKG_ROOT` set (`Tools/Scripts/build-webkit`, line 281;
  <https://docs.webkit.org/Ports/WindowsPort.html>, which still describes the older way of getting
  libraries).
- **Time.** No figure for 4 cores was found. From the estimate above (20 to 30 hours of one core),
  a cold build is 5 to 8 hours on 4 cores: at or over the 6-hour limit. It would have to stop
  itself before the limit, save the compiler cache, and continue in a second and third job.
- **Cache.** A repository gets 10 GB of cache. A full WebKit compiler cache is about that size
  compressed, so it fits barely and pushes everything else out.
- **Disk.** Tight on a standard runner unless debug information is dropped.
- Its one advantage: the runner already has Microsoft's SDK installed, so the owner downloads
  and accepts nothing.

### Recommendation

**Cross-compile here.** It is the route upstream wrote and keeps working; it is several times
faster; an incremental rebuild is cheap; and failures can be looked at directly. GitHub then only
tests the result: the build is uploaded to a release, as the official one is today, and
`windows.yml` downloads it. Keep the GitHub build in mind only if this machine cannot be used.

`scripts/build-webkit-windows.sh` runs the recommended build. **It has not been run**; every step
that could not be checked is marked in it.

## 4. Sandbox

### Today

`Source/WebKit/UIProcess/Launcher/win/ProcessLauncherWin.cpp` starts page, network and graphics
processes with a plain `CreateProcess`, with the user's full rights, and lets the child inherit
every inheritable handle. There is no job object, no restricted token, no integrity level and no
AppContainer anywhere in the Windows port; a search of the Windows folders for those words finds
nothing. A search of WebKit's bug tracker for a Windows sandbox finds no bug, open or closed.

### What is in the way

**How handles travel between processes.** Shared memory, and so every picture and every compiled
filter list, is passed as a handle. The receiver fetches it: it opens the *sending* process with
`PROCESS_DUP_HANDLE` and copies the handle out (`Source/WTF/wtf/win/Win32Handle.cpp`,
`createFromIPCData`). So a page process must be able to open the browser's main process with a
right that amounts to full control of it. Any real sandbox takes exactly that away, and then
nothing can be sent to a page process. This must be turned around first: the more trusted side
copies the handle into the less trusted one.

**Video.** The media player runs inside the page process and lets Windows fetch the video from the
network itself (section 1). A sandboxed page process should have no network access. Video has to
move to another process, or get its bytes from WebKit, before the page process can lose the network.

### Steps, in order

1. **Turn handle passing around**, in `Win32Handle.cpp` and `Source/WebKit/Platform/IPC/win/ConnectionWin.cpp`.
   A few hundred lines in code every message depends on. Weeks, mostly testing.
2. **Start page processes with less**: a restricted token at low integrity, a job object (no child
   processes, no clipboard or desktop access), and an explicit list of handles to inherit. A few
   hundred lines in `ProcessLauncherWin.cpp`. This stops a broken page process from writing to the
   user's files and from tampering with other programs. It can still *read* the user's files.
3. **AppContainer**, which also blocks reading files and the network. Needs everything a page
   process opens by itself to be found and either allowed or moved: fonts, the ICU data, the
   injected bundle, caches, video. Open-ended; this is where Chromium and Firefox spent years, and
   Firefox uses Chromium's sandbox code rather than its own.

Steps 1 and 2 together are roughly **1,000 to 2,500 lines and one to two months**, and are worth
offering upstream. Whether the graphics process design on Windows (`USE_GRAPHICS_LAYER_WC`, drawing
in the GPU process) already keeps the page process away from the graphics card's driver was not
checked; it decides how strict step 2 can be.

## 5. Gaps in the C interface

Checked in `Source/WebKit/UIProcess/API/C` and `Source/WebKit/WebProcess/InjectedBundle/API/c`.
All four are still missing at this commit. An injected bundle is a DLL of ours that WebKit loads
into each page process; the browser does not have one yet.

| Gap | In the C interface | With an injected bundle | With a patch |
|---|---|---|---|
| Reading and adding single cookies | No. `WKHTTPCookieStoreRef.h` has only "delete all" and the accept policy. `WKCookieManager.h` is deprecated and works by host name. | No: cookies live in the network process. | **Needed.** The C++ underneath exists on every port (`API::HTTPCookieStore`: `cookies`, `setCookies`, `deleteCookie`). About 200 lines of C wrapper and a cookie type. |
| Custom URL schemes | No. Only functions that mark a scheme as secure, local and so on (`WKContextPrivate.h`). | No. | **Needed.** `WebURLSchemeHandler` and `WebURLSchemeTask` exist in `Source/WebKit/UIProcess` and are what the GTK interface uses. About 200 to 300 lines of C wrapper. |
| Page snapshots | No, apart from one for tests. | **Yes.** `WKBundlePageCreateSnapshotWithOptions` and three relatives return an image in the page process; images can be sent in a message to the browser (`Source/WebKit/Shared/UserData.cpp`). | Not needed. A direct function would be neater. |
| User scripts in their own script world | No. `WKUserScriptCreateWithSource` always uses the page's world, and `WKUserContentControllerAddScriptMessageHandler` and `WKPageEvaluateJavaScriptInMainFrame` are fixed to it too. | **Yes.** `WKBundleScriptWorldCreateWorld`, `WKBundlePageAddUserScriptInWorld` and `WKBundleFrameGetJavaScriptContextForWorld`. | Optional: a world parameter on the three functions is about 100 lines and avoids going through the bundle for every message. |

Since we build WebKit anyway, patch all four in the C interface. The patches are small, add
functions without changing any, and so rarely conflict when WebKit moves. A bundle is still worth
having for snapshots and for `WKBundlePageSetResourceLoadClient`, which sees every request.
Keep patches as files in `windows/webkit-patches/`, which the build script applies in order.

## 6. Keeping it current

There are no releases of the Windows port and no security advisories for it. WebKitGTK's advisories
(<https://webkitgtk.org/security.html>) are the nearest thing: they name each fixed bug, and the
same fix is in WebKit's main branch, usually weeks earlier.

- **How often.** Monthly, as `windows/renew-webkit.sh` already proposes. Sooner when an advisory
  says a bug is being used in attacks: check that the fix is in the commit we would move to, and
  rebuild that week.
- **Which commit.** One that WebKit's own Windows builder built and tested successfully, which is
  what `renew-webkit.sh` already finds. Keep that script: it picks the commit, and its download is
  the reference to compare our build's files against. Never take the newest commit blindly; main
  is where new bugs arrive too.
- **Each time:** move the pin, apply our patches, build, run `windows.yml` against the new build,
  and ask for a test on a real PC before a release. An incremental build with ccache should be
  under two hours. Allow half a day when something breaks.
- **What breaks between commits:**
  - The C interface. It is not stable: callback tables gain and lose slots
    (`windows/src/webkit.rs` must match the headers slot by slot). Diff
    `Source/WebKit/UIProcess/API/C` between the two commits every time.
  - Our patches, when the code under them moves. Small additive patches break least; a sandbox or
    a media backend will need attention almost every month until it is upstream.
  - The build recipe: the tool names, the versions in `vcpkg-configuration.json` (a change there
    rebuilds every library), the xwin version, and the LLVM version WebKit expects.
  - Options nobody upstream builds on Windows, content extensions first. A change that breaks
    them on Windows will not be noticed upstream. Offering our fixes upstream, and asking for the
    option to be on by default for Windows, is the lasting cure.
- **The cost, plainly:** half a day to two days a month for as long as there is a Windows version,
  more while large patches are ours alone.

## What the owner has to do

1. **Decide about video first.** Our own build does not make YouTube play. Choose:
   - build now for ad blocking, the C functions and the sandbox, and treat video as a separate
     project of several months (recommended, with route 3's one-hour test first); or
   - hold the build until a video route is chosen.
2. **Install the tools**, once:

       sudo pacman -S --needed clang lld llvm ninja cmake ruby gperf ccache zstd

3. **Read Microsoft's licence for the Windows SDK and C runtime, and accept it or not:**
   <https://go.microsoft.com/fwlink/?LinkId=2086102>. It is the licence of the Visual Studio Build
   Tools. Whether its terms cover this use is for the owner to judge. If accepted, the build is
   started with:

       scripts/build-webkit-windows.sh --accept-microsoft-licence

   Without that flag the script stops before downloading anything of Microsoft's.
4. **Leave the computer on** for the first build: 2 to 4 hours at low priority, and 25 to 40 GB
   under `~/.cache/r3dbrowser-webkit-build`.
5. **Say whether GStreamer's licence (LGPL) is acceptable**, if route 2 for video is to be looked
   at. WebKit itself is LGPL already.
6. **Ask Kodas** to try each build on his PC, as agreed. GitHub's machines cannot show whether
   pages and video look right.
7. Nothing else needs an account, a payment or a key.
