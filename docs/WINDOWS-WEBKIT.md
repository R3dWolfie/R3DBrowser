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
| YouTube video | **Not from a build option, but within reach.** The Windows port has no Media Source code; switching it on does not compile. WebKit's GStreamer backend, which plays YouTube on Linux, can be brought to Windows with a patch of a few hundred lines and about 10 MB of GStreamer libraries: 6 to 10 weeks. A new Media Foundation backend would be 3 to 6 months. See "Video through GStreamer". |
| Ad blocking, by switching content extensions on | **Very likely yes.** The code is shared with Linux and has its Windows pieces. The C functions are there. Nobody upstream builds it on Windows, so expect small fixes. |
| Building on this Linux machine | **Yes, supported upstream** since March 2026 (bug 282276). Needs one `pacman` command and Microsoft's licence for the Windows SDK. Roughly 2 to 4 hours the first time. |
| Building on GitHub's Windows machines | Possible but poor: a cold build does not fit in 6 hours on 4 cores, so it needs several jobs and a compiler cache. Keep as a fallback. |
| Sandbox | Nothing upstream, no bug open. The way processes pass handles to each other must change first. A first useful step is about 1 to 2 months. |
| Missing C functions | All four gaps are still missing. Two can be done with an injected bundle and no patch; cookies and URL schemes need small patches. |
| Keeping it current | Monthly, at the commit WebKit's own Windows builder last passed, plus an early rebuild when a WebKit security advisory names a bug used in attacks. |

**The main finding is about video.** The decision to build our own WebKit was taken partly so that
YouTube plays. A build alone does not do that. It does give ad blocking, the missing C functions,
and a place to put a sandbox and a video backend. A second look found that the video backend can be
WebKit's own GStreamer one, patched lightly, and not a new one written by us: section 1 lists the
routes, and "Video through GStreamer" after it is the plan.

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

Sizes are estimates from reading code, not from doing it.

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
   GStreamer in 2014 (bugs 132358 and 135766). The first pass put this at "size unknown". Looked at
   properly it is the smallest route by far, and the recommended one: see "Video through
   GStreamer" below. GStreamer is LGPL, as WebKit and GTK are, which is outside the licences the
   project otherwise allows: the owner's decision.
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

## 1a. Video through GStreamer

A second look at route 2 above, on 22 December 2026, again from source and without building. It
changes the answer: **GStreamer is the shorter road to YouTube, by a wide margin.** The first pass
counted "needs GLib throughout" against it. That costs us little, because R3DBrowser for Windows
already ships GLib 2.90.1 with GTK (the gvsbuild bundle in `windows/webkit-build.txt` has
`glib-2.0-0.dll`, its headers, `glib-2.0.lib` and its pkg-config files), and because the backend
needs GLib as a library only, not as the port's event loop or file layer.

### What switching it on would hit

The backend is `Source/WebCore/platform/graphics/gstreamer`, `platform/gstreamer` and
`platform/audio/gstreamer`: 148 files, 39,685 lines, of which `mse/` (Media Source) is 5,600. The
list of files to compile is `Source/WebCore/platform/SourcesGStreamer.txt` (98 files) and the
build rules are `Source/WebCore/platform/GStreamer.cmake`. Nothing in those folders mentions
Windows, Direct3D or WASAPI: nobody compiles this code for Windows today.

**Already portable.** Every file is wrapped in `ENABLE(...) && USE(GSTREAMER)`, so camera capture
(`MEDIA_STREAM`, about 16 files, where PipeWire and the desktop portal live), WebRTC (9 files),
protected video (`ENCRYPTED_MEDIA`, Thunder) and speech (Flite, the one `dlopen`) compile to
nothing when those features are off, as they are on Windows. In what is left:

- All Linux graphics code is behind two switches that we would leave off. `USE(GSTREAMER_GL)`
  covers EGL images, `gst/gl`, libepoxy and the GL video sink (`GLVideoSinkGStreamer.cpp`,
  `PlatformDisplayGStreamer.cpp`, and 16 files with guarded blocks). `USE(GBM)` covers DMA-BUF,
  DRM formats and every file descriptor (`VideoFrameGStreamer.cpp` lines 76 to 142 and 1026 to
  1173, `GStreamerCommon.cpp` line 103). `USE_GSTREAMER_GL` is an ordinary option
  (`Source/cmake/GStreamerDefinitions.cmake`).
- A search of the three folders for POSIX calls (`mmap`, `fcntl`, `ioctl`, `pthread_*`, `fork`,
  `memfd_create`, `g_unix_*`, fixed paths) finds two things outside those switches:
  `/proc/self/cmdline` in `GStreamerCommon.cpp` line 438, which returns nothing on Windows and is
  harmless, and plain `getenv`.
- The page's bytes reach GStreamer through WebKit's own loader (`WebKitWebSourceGStreamer.cpp`),
  not through a socket of GStreamer's, and Media Source bytes come from the page's script. So,
  unlike the Media Foundation player, nothing bypasses WebKit's network code.
- WPE for Android already runs this backend on a system that is not desktop Linux
  (`OS(ANDROID)` in `GStreamerCommon.cpp`; bug 309062, March 2026).

**What has to change.** Found by reading; a compiler will find more.

| # | Where | What | Size |
|---|---|---|---|
| 1 | `Source/WTF/wtf/glib/GRefPtr.h`, `GUniquePtr.h`, `GThreadSafeWeakPtr.h`, `RunLoopSourcePriority.h`, `GRefPtr.cpp` | Wrapped in `#if USE(GLIB)`, which is defined for GTK and WPE only (`Source/WTF/wtf/PlatformUse.h` line 69). Defining `USE_GLIB` for Windows is **not** the way: it switches about 230 places in WTF, WebCore and WebKit to GLib's event loop, files, sockets and settings. Widen these five guards to "GLib or GStreamer" and compile `GRefPtr.cpp`, `GMallocString.cpp` and `GSpanExtras.cpp` into the Windows WTF (`Source/WTF/wtf/PlatformWin.cmake`), linked to GLib. The other helpers the backend uses (`WTFGType.h`, `GMallocString.h`, `GSpanExtras.h`, `GLibExtras.h`) have no guard. | 5 guards, 10 lines of CMake |
| 2 | `GStreamerCommon.cpp` line 1140, `connectSimpleBusMessageCallback` | **The one real design problem.** GStreamer's messages (errors, end of stream, state changes, buffering) are delivered by `gst_bus_add_signal_watch_full`, which needs a GLib main loop running on the main thread. A Windows page process runs a Win32 message loop (`Source/WTF/wtf/win/RunLoopWin.cpp`). Without a change no message ever arrives and nothing plays. Every user goes through this one function, so: where the event loop is not GLib's, install a synchronous bus handler that forwards each message to `RunLoop::mainSingleton().dispatch`. | 40 to 80 lines, in one place |
| 3 | `GStreamerVideoFrameConverter.cpp` line 196 | `RunLoop::Timer::setPriority` exists only with GLib's loop (`Source/WTF/wtf/RunLoop.h` line 187). `MediaPlayerPrivateGStreamer.cpp` line 198 already guards its own call. | 1 guard |
| 4 | `MediaPlayerPrivateGStreamer.h` line 194 and `.cpp` line 3994 | Says it draws through the compositor (`supportsAcceleratedRendering` returns true; `m_canRenderingBeAccelerated` follows the page's compositing setting, always on with Windows' compositor). But the only code that hands frames to a compositor is inside `USE(COORDINATED_GRAPHICS)`, which Windows does not have. Left alone: sound, no picture. Both must be false on Windows, see "How frames reach the screen". | 2 small changes |
| 5 | `Source/WebKit/WebProcess/GPU/graphics/RemoteGraphicsContextProxy.cpp` lines 644 to 667 | `drawVideoFrame` does something on Apple systems only; elsewhere its body is empty. Windows draws pages in the GPU process (`defaultUseGPUProcessForDOMRenderingEnabled`, `Source/WebKit/Shared/WebPreferencesDefaultValues.cpp` line 330), and GStreamer's `paint` calls exactly this function. Left alone: sound, no picture, a second time. Fall back to the base class, which copies the frame to an image and draws that. | 5 lines |
| 6 | `GStreamer.cmake` line 5 | Links `GLib::GioUnix`, which does not exist on Windows. Nothing in the three folders uses it. | 1 condition |
| 7 | `Source/cmake/OptionsWin.cmake`, `Source/WebCore/PlatformWin.cmake` | `USE_MEDIA_FOUNDATION` is fixed to `ENABLE_VIDEO`, and the Windows options never include `GStreamerDefinitions`, `GStreamerDependencies` or `GStreamerChecks`, so `-DUSE_GSTREAMER=ON` on the command line does nothing today. Add the option, find GLib and GStreamer, include `platform/GStreamer.cmake`, leave out the two Media Foundation files and libraries, add the `coordinated` folder to the include path (`MediaPlayer.cpp` line 78 includes a header from it for every GStreamer build). | 40 to 80 lines |
| 8 | New, in the Windows page process's start-up or in our browser | Tell GStreamer where its plugins and its cache file are (`GST_PLUGIN_SYSTEM_PATH_1_0`, `GST_REGISTRY_1_0`). Our browser can set both in the environment before it starts WebKit; child processes inherit them. | 20 lines of Rust, no patch |
| 9 | Anywhere in the 39,685 lines | Whatever clang's Windows mode rejects in code only ever compiled for Linux: names that collide with macros from `windows.h` in files compiled together, `ssize_t`, GNU-only constructs. Unknown until the first compile. | Guess: 20 to 60 small fixes |

**Honest size:** 300 to 700 changed lines across 15 to 30 files, almost all guards and build
rules, plus item 2, which is the only new logic. Against that, route 1 is 6,000 to 10,000 new
lines. Not settled from source: how much item 9 hides, and whether anything inside GStreamer
itself quietly expects a GLib main loop on the main thread (none of the elements we need is known to).

### How frames reach the screen

**What Windows draws with at this commit** (`Source/cmake/OptionsWin.cmake`): Skia for painting
(`USE_SKIA` on; Cairo only if Skia is switched off), TextureMapper with the Windows compositor
(`USE_GRAPHICS_LAYER_WC`) for layers, and ANGLE, which turns OpenGL ES into Direct3D 11, in a GPU
process that is on by default. Page content is painted in the GPU process too. Layers reach it as
tiles (`Source/WebKit/WebProcess/WebPage/wc`). That compositor has a direct path for WebGL only
(`WCPlatformLayerGCGL.h`); it has none for video.

**The simple path exists and is what Windows does today.** The Media Foundation player does not
draw through the compositor either: it reads each frame back from Direct3D 9 into memory, swaps
bytes one pixel at a time, and paints it as an image (`MediaPlayerPrivateMediaFoundation.cpp`,
lines 2814 to 2875). GStreamer's equivalent is already written:

1. With no GL, the player uses WebKit's own sink, `webkitVideoSinkNew()`
   (`MediaPlayerPrivateGStreamer.cpp` line 4725, `VideoSinkGStreamer.cpp`), which asks GStreamer
   for plain BGRA frames in ordinary memory. GStreamer converts whatever the decoder produced.
2. Each frame wakes the main thread (`m_drawTimer`, line 4340), which repaints the video box.
3. `paint` (line 4491) wraps the frame and draws it; `ImageGStreamerSkia.cpp` turns it into a
   Skia image.

This is the path WebKitGTK takes when compositing is off, and the one it always takes to draw a
video into a canvas. With items 4 and 5 above it is reused whole. How much the no-compositing
branch is still exercised upstream cannot be settled from source; `paint` itself is used daily.

**Cost.** A 1080p frame is 8 MB. It is converted to BGRA on the processor, copied into an image,
drawn into tiles and uploaded as a texture: three or four passes over 8 MB, 30 times a second.
Expect 1080p at 30 frames to be fine on a desktop processor, and 1080p at 60 or anything larger
to drop frames. No worse than the Media Foundation player today. Measured: nothing.

**Faster, later.** GStreamer's Direct3D 11 decoders can leave the frame on the graphics card
(`memory:D3D11Memory`). A video layer for the Windows compositor, taking a shared Direct3D texture
the way `WCPlatformLayerGCGL` takes a WebGL one, would remove every copy. That is new code on both
sides of the process boundary, perhaps 500 to 1,000 lines. Do it only if the simple path proves
too slow on real PCs.

### GStreamer for Windows itself

**Version and source: 1.28, built by gvsbuild, not the official installer.**

| Source | Verdict |
|---|---|
| **gvsbuild** 2026.10.0, the release our GTK already comes from | **Use this.** It has recipes for GStreamer 1.28.8, the base, good and bad plugin sets, libvpx, opus and dav1d 1.5.4 (`gvsbuild/projects/gstreamer.py`, `dav1d.py`), each from the official tarball with a checksum. It builds them with Microsoft's compiler against the very GLib we ship. Its released GTK bundle contains no GStreamer (checked: no `gst*` library in it), so we run it ourselves on a GitHub Windows machine and keep the result as a release, as we do for WebKit. It has no recipe for an AV1 decoder plugin: GStreamer's `dav1ddec` is not in the bad set but in gst-plugins-rs, which the workflow builds with cargo after gvsbuild is done. |
| Official installer, `gstreamer-1.0-msvc-x86_64-1.28.10.exe` from gstreamer.freedesktop.org (532 MB, SHA-256 `7c43ad88…d3df11`) | Fallback. It is an Inno Setup program, so it cannot be unpacked on Linux without running it, and it brings its own `glib-2.0-0.dll` beside ours. One process can load only one library of that name; GStreamer would then run on our newer GLib, which should work and is not something to discover in the field. |
| vcpkg, where WebKit's other libraries come from | No. Its GStreamer port would build a third GLib, and cross-compiling GStreamer's build system from Linux is one more unknown. |

The Linux cross-build of WebKit then needs only headers, `.lib` files and pkg-config files for
GLib (in the GTK bundle already) and GStreamer (from our gvsbuild run). It runs nothing from them.
`Source/cmake/FindGStreamer.cmake` and `FindGLib.cmake` look through pkg-config; pointing them at
unpacked Windows files in a cross-build is not confirmed.

**What YouTube needs, and the least to ship.** From the elements WebKit asks for by name
(`mse/AppendPipeline.cpp`, `MediaPlayerPrivateGStreamer.cpp`, `GStreamerCommon.cpp`) and the
decoders and parsers it looks up by format (`GStreamerRegistryScanner.cpp`). The exact list is
settled only by running it: GStreamer says which element is missing when one is.

| Need | Plugin (set) | Licence of what we would ship |
|---|---|---|
| Plumbing: `appsrc`, `appsink`, `queue`, `identity`, `capsfilter`, `typefind`, `playbin`, `decodebin`, `parsebin`, `concat`, `clocksync` | `coreelements`, `app`, `playback`, `typefindfunctions` (core, base) | LGPL-2.1+ |
| Sound: `audioconvert`, `audioresample`, `volume`, `scaletempo`, `autoaudiosink` | `audioconvert`, `audioresample`, `volume` (base), `audiofx`, `autodetect` (good) | LGPL-2.1+ |
| Sound output | `wasapi2` (bad) | LGPL-2.1+ |
| Picture conversion: `videoconvert`, `videoscale` | `videoconvertscale` (base) | LGPL-2.1+ |
| WebM and Matroska: `matroskademux` | `matroska` (good) | LGPL-2.1+ |
| MP4: `qtdemux` | `isomp4` (good) | LGPL-2.1+ |
| Parsers: `vp9parse`, `av1parse`, `h264parse`; `opusparse`; `aacparse` | `videoparsersbad`, `opusparse` (bad), `audioparsers` (good) | LGPL-2.1+ |
| **VP9** (and VP8) | `vpx` (good) with libvpx | LGPL-2.1+; libvpx BSD-3 |
| **AV1** | `dav1d` (gst-plugins-rs, in Rust) with dav1d | MIT or Apache-2.0; dav1d BSD-2 |
| **Opus** | `opus` (base) with libopus | LGPL-2.1+; libopus BSD-3 |
| **H.264** | `d3d11` (bad): `d3d11h264dec`, also `d3d11vp9dec`, `d3d11av1dec` | LGPL-2.1+. The decoding is done by the graphics card's driver |
| **AAC** (and MP3) | `mediafoundation` (bad): `mfaacdec`, `mfmp3dec` | LGPL-2.1+. The decoding is done by Windows |

About 20 plugins and 15 libraries, and ORC (BSD). YouTube itself needs only VP9 or AV1 with Opus;
it offers them to any browser that says it supports them through Media Source, and those three
decoders are ours and free of patent fees. H.264 and AAC are for the rest of the web.

**Can Windows' own decoders cover H.264 and AAC, so that we ship no patent-encumbered decoder?**

- **AAC: yes.** `mfaacdec` uses Windows' decoder (GStreamer's documentation of the
  `mediafoundation` plugin lists it, with `mfmp3dec`). Not on "N" editions without the Media
  Feature Pack.
- **H.264: yes where there is a graphics card, no where there is none.** The `mediafoundation`
  plugin has H.264 *encoders* only. The decoders are `d3d11h264dec` and the newer `d3d12h264dec`,
  which hand the work to the graphics driver. Every graphics card of the last fifteen years does
  H.264. A PC or virtual machine with no graphics card (GitHub's Windows machines among them) gets
  no H.264; YouTube still plays there, in VP9. That is the price of shipping no H.264 decoder of
  our own. The alternatives ship one: OpenH264 (BSD, with Cisco's patent arrangement covering only
  Cisco's own binary) or FFmpeg (LGPL, patents the user's problem). Not recommended.
- Parsers and demuxers (`h264parse`, `aacparse`, `qtdemux`) read the format and decode nothing.
  They are generally treated as outside the patent pools. This is not legal advice.

**Leave out:** the "ugly" set and `gst-libav` entirely, `faad` and `x264` (GPL), `fdkaac`,
`openh264`, and everything for cameras, WebRTC, streaming servers and discs. Build with only the
wanted plugins enabled, so that nothing GPL can slip in: every plugin and library in the table is
LGPL-2.1-or-later or BSD.

**What LGPL means for an MPL-2.0 program.** Nothing new in kind: GTK, GLib, libadwaita and WebKit
are LGPL and are shipped already. For GStreamer as separate DLLs:

- ship the LGPL's text and say in the About page and the installer that GStreamer is used;
- publish the exact source we built from: versions, the build recipe, any patch. A pinned
  gvsbuild recipe in this repository and links to the official tarballs do that;
- keep the DLLs replaceable. Loading them from files beside the program, as now, is enough. Never
  link GStreamer statically into `WebKit2.dll`, and never refuse to start because a DLL changed;
- our own code stays MPL-2.0. The MPL permits a larger work that combines it with LGPL libraries
  (its section 3.3).

It is outside "MIT, BSD, Apache-2.0 or MPL-2.0 only", like GTK. The owner's decision, as before.

**Installer size.** Measured on the build below: its 64 libraries are 19.6 MB on disk, and that
is with helper libraries no plugin of ours uses, which the installer can leave out. Expect 8 to
12 MB more in the compressed installer. The official installer is 532 MB with everything in it;
shipping only the table is what keeps this small.

**What is built** (22 December 2026). `.github/workflows/gstreamer-windows.yml` builds GStreamer
1.28.8 on GitHub's `windows-2022` machine, the image and compiler gvsbuild's GTK bundle comes
from, in about 14 minutes from nothing. It unpacks that bundle where gvsbuild builds, runs
gvsbuild 2026.10.0 at its release commit for orc, Opus, dav1d, libvpx and the core, base, good and
bad sets without building any of GTK again, then builds `dav1ddec` from gst-plugins-rs 0.15.3
with cargo. Each set gets `auto_features=disabled` and the plugins of the table by name, so 24
plugins come out and no other. Whatever is new in the folder afterwards goes into one zip of
17 MB: libraries, plugins, tools, headers, import libraries and pkg-config files, to unpack over
the bundle. `windows/gstreamer-build.txt` names every source with its checksum.

Nothing GPL, checked four ways: only named plugins are built, and the bad set says
"(A)GPL license allowed: false" in its build summary; the run fails if a crate in `dav1ddec` is
not under MIT, Apache-2.0, BSD or the like, if a new library has a name such as x264 or libav, or
if any plugin `gst-inspect-1.0` finds reports a licence other than LGPL, MIT, BSD or MPL.

`windows/gstreamer-check.ps1` then tries the zip in an empty folder with a fresh copy of the
bundle. On GitHub's machine: all the elements above are found, by GStreamer itself from where its
library is; a VP9 and Opus WebM made in the run decodes to its 50 pictures and two seconds of
sound, also through `decodebin`; a small AV1 file (`windows/gstreamer-test-av1.mp4`, made once
with ffmpeg, since no AV1 encoder is built) decodes to its 25 pictures. As expected there is no
`d3d11h264dec` without a graphics card, so H.264 is untested. Not expected: Windows' AAC decoder
and encoder are there and `mfaacdec` decodes, and `autoaudiosink` plays there.
The script runs on any Windows PC, which is how H.264 gets tried: unpack bundle and zip into
one folder and run `windows\gstreamer-check.ps1 -Root <folder>`.

To renew it, when GStreamer has security fixes: wait for a gvsbuild release whose recipes name
the newer GStreamer, and move `windows/webkit-build.txt` to that release's GTK bundle first if
its GLib is newer. Then put the release, its commit and the versions into
`windows/gstreamer-build.txt`, make `windows/gstreamer-requirements.txt` again as its first lines
say, push to `win/gstreamer` to see it build, and after merging run the workflow by hand on
master. That keeps the zip as the pre-release `gstreamer-<version>`; put its address and checksum
into `gstreamer-build.txt`. WebKit must then be built again against it.

### Upstream

- **Nobody.** WebKit's bug tracker has five bugs for GStreamer on Windows, all from November 2013
  to January 2014 (124180, 124867, 125946, 125958, 127376), when the WinCairo port briefly had it
  before bugs 132358 and 135766 took it out. Searches for GStreamer with Windows, MSVC or "Win" in
  bugs filed since 2019 find nothing relevant, and neither does a web search of the WebKit lists
  and Igalia's blogs since 2023. No WPE port for Windows exists. The source agrees: no line of the
  backend mentions Windows.
- **The nearest relative** is WPE for Android, which Igalia keeps building with this backend
  (bug 309062). It shows the backend is not welded to desktop Linux. It uses GLib's event loop,
  so it never met item 2.
- **Would upstream take patches?** Not settled, and we have asked no one. In their favour: items
  1 to 6 are small, change nothing for GTK and WPE, and items 4 and 5 fix real gaps. A comment in
  `RemoteGraphicsContextProxy.cpp` (line 232) shows upstream expects GStreamer ports to move media
  into the GPU process one day, so cleanups in that direction are welcome in principle. Against:
  the Windows port's maintainers chose Media Foundation in 2014 to avoid shipping GStreamer, and
  WebKit takes a new configuration only with a builder that keeps it compiling; we have none to
  offer. Plan on carrying the patch ourselves, and offer the portability fixes one at a time.

### The sandbox later

GStreamer runs **in the page process**. `ensureGStreamerInitialized` asserts it
(`GStreamerCommon.cpp`, `RELEASE_ASSERT(isInWebProcess() || !isInAuxiliaryProcess())`), and media
in the GPU process is switched off for every GStreamer build
(`UseGPUProcessForMediaEnabled` in `Source/WTF/Scripts/Preferences/UnifiedWebPreferences.yaml`:
true only with `!USE(GSTREAMER)`). So decoders run on bytes from the web inside the process that
section 4 wants to lock down. That is where a decoder bug should land, but it shapes the sandbox:

- **Better than Media Foundation in one way.** The page process no longer fetches video itself:
  bytes come through WebKit's network process. The "Video" obstacle in section 4 goes away, and
  the page process can lose the network.
- **The page process must keep** the sound device (WASAPI), a Direct3D 11 device for H.264, read
  access to the plugin DLLs, and somewhere to keep GStreamer's plugin cache. Low integrity with a
  job object (step 2 of section 4) allows the first three; whether GStreamer's `wasapi2` and
  `d3d11` plugins work at low integrity is **not confirmed**. The cache should be written once by
  the browser, which is not sandboxed, and only read by page processes
  (`GST_REGISTRY_UPDATE=no`). Not confirmed either.
- **AppContainer (step 3)** allows sound and Direct3D for store apps, so it is not ruled out, but
  every plugin's file and device access would have to be found and allowed. Upstream's own answer
  is to move media to the GPU process; that is their unstarted project, not ours.
- On Linux the same code runs inside WebKitGTK's sandbox, which lets the page process reach the
  sound server and the graphics card. The shape is the same.

### Estimate and recommendation

| | GStreamer (route 2) | New Media Foundation backend (route 1) |
|---|---|---|
| New code of ours in WebKit | 300 to 700 lines, mostly guards and build rules | 6,000 to 10,000 lines |
| To a first video frame | 2 to 4 weeks | 2 to 3 months |
| To YouTube playing well (seeking, quality changes, full screen, sound in step) | **6 to 10 weeks** | **3 to 6 months** |
| Who maintains the hard part | Igalia, upstream, for Linux | We do, alone |
| VP9, AV1, Opus | Ours, on every PC | Only where the Store extensions are installed |
| H.264, AAC | Graphics driver and Windows; none without a graphics card | Windows |
| "N" editions | YouTube plays | Nothing plays |
| Web Audio | Comes with it (`ENABLE_WEB_AUDIO`, a later switch) | Still missing |
| Installer | 8 to 12 MB more | Nothing more |
| Monthly cost | Rebuild GStreamer when it has security fixes; a small patch to re-apply | A large patch to re-apply |
| Licence | LGPL libraries beside the program | Nothing new |

**Biggest risks**

1. **Nobody can debug it.** There is no Windows PC on this side. Every try is: build WebKit here,
   upload, run on GitHub, read logs. A deadlock between GStreamer's threads and the main thread
   (the paint path waits on the main thread on purpose, `triggerRepaint`) is the likeliest bug and
   the hardest to find that way. This risk is the same or worse for route 1.
2. **Item 2**, messages without a GLib loop. Small, but everything depends on it and it changes
   on which thread, and when, messages arrive.
3. **Item 9**, the unknown compile errors.
4. **Speed** of the copy path on weak PCs.
5. **Two builds to keep in step**: GStreamer must be built against the GLib we ship, and WebKit
   against that GStreamer.

**What GitHub's Windows machines can test** (no graphics card, and probably no sound device): that
it builds and starts; that a page's `MediaSource.isTypeSupported` says yes for VP9, AV1 and Opus;
that a small WebM file appended through Media Source plays (`currentTime` advances, `videoWidth`
is right, it ends); and that frames are really decoded and painted, by drawing the video into a
canvas and reading pixels back. Not confirmed: that playback runs at all with no sound device
(`autoaudiosink` should fall back to a silent sink).

**What needs a real Windows PC (Kodas):** H.264 and AAC, which need a graphics card and real
Windows; whether the picture is smooth and in step with the sound; full screen; and YouTube
itself, which tends to refuse visitors from GitHub's addresses.

**Recommendation: GStreamer.** It is a tenth of the code, a third of the time, plays the formats
YouTube prefers on every PC without anything from the Store, brings Web Audio, and leaves the hard
part with the people who already maintain it. The Media Foundation route's one real advantage, a
smaller installer and no new libraries, does not outweigh months of work on code only we would
own. Do it in this order, stopping if a step fails:

1. Build our own WebKit as planned in section 3, without video changes, and ship ad blocking.
2. Build GStreamer with gvsbuild on GitHub (a new workflow), with only the plugins above. Done:
   see "What is built" above.
3. Write the patch (items 1 to 7), compile, and fix what the compiler finds.
4. Get the canvas test above passing on GitHub.
5. Kodas tries YouTube.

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
- Not `-DENABLE_MEDIA_SOURCE=ON`, until a backend exists (section 1; with GStreamer, section 1a).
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
that could not be checked is marked in it. With `R3D_GSTREAMER` set to a folder of GLib and GStreamer
for Windows it asks for the GStreamer backend; that stops at once until the patch described in
"Video through GStreamer" exists.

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

1. **Decide about video.** Our own build does not make YouTube play by itself. Recommended:
   - build now for ad blocking, the C functions and the sandbox; and
   - make video the next project, through GStreamer ("Video through GStreamer": 6 to 10 weeks,
     about 10 MB more in the installer), not through a new Media Foundation backend (3 to 6 months).
   Route 3's one-hour test on a Windows PC is still worth doing first: it costs nothing.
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
5. **Say whether shipping GStreamer is acceptable.** Its licence is LGPL, like GTK, GLib and
   WebKit, which are shipped already. It means: we publish what we built it from, name it in the
   About page, and keep its DLLs as separate files. We would ship free decoders only (VP9, AV1,
   Opus) and leave H.264 and AAC to Windows and the graphics driver, so no patent-encumbered
   decoder is ours. A PC without a graphics card then plays YouTube but not H.264 video elsewhere.
   Saying yes also means a new GitHub workflow that builds GStreamer, and a release to keep it in.
6. **Ask Kodas** to try each build on his PC, as agreed. GitHub's machines cannot show whether
   pages and video look right, and for video they cannot test H.264, sound or YouTube at all.
   Video work will need him often: nobody else here has a Windows PC to find a bug on.
7. Nothing else needs an account, a payment or a key.
