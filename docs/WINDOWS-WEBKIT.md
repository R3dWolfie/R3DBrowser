# Our own WebKit for Windows

Researched on 22 December 2026, before building anything. The owner has decided that R3DBrowser for
Windows ships its own build of WebKit's Windows port. This says what that build can and cannot give,
how to make it, and what it costs to keep.

Everything was read from WebKit's source at the commit the Windows version is pinned to,
330696@main (`a37536415be76536016ddacf4fd16a02b289367c`, `windows/webkit-build.txt`), and from
WebKit's bug tracker. Paths below are in WebKit at that commit:
`https://github.com/WebKit/WebKit/blob/a37536415be76536016ddacf4fd16a02b289367c/<path>`.
When it was written nothing had been built or run. Since then the build exists: section 3 says
how it is made, on GitHub's Windows machines, and what was measured, and section 2 what a test
showed. The rest is still from reading. Where a statement could not be settled from source, it
says so.

## Summary

| Question | Answer |
|---|---|
| YouTube video | **Not yet, and nearer than planned.** The Windows port has no Media Source code of its own. WebKit's GStreamer backend, which plays YouTube on Linux, now builds for Windows with a patch of ours of about 170 lines, and a plain video plays with it in a test on GitHub; its Media Source code compiles and is not yet tried. See "Video through GStreamer" and, in it, "What is built: a plain video plays". |
| Ad blocking, by switching content extensions on | **Very likely yes.** The code is shared with Linux and has its Windows pieces. The C functions are there. Nobody upstream builds it on Windows, so expect small fixes. |
| Building on GitHub's Windows machines | **This is how it is built.** Nothing to install and no licence to accept here. From nothing it takes about 1 hour 20 minutes; after a small change, 5 minutes, because the build tree is kept. Section 3. |
| Building on this Linux machine | Supported upstream since March 2026 (bug 282276) and faster, but it needs packages installed and Microsoft's licence for the Windows SDK accepted by the owner. Not used. |
| Sandbox | **Ours since December 2026**: pages run in an AppContainer. Nothing upstream, no bug open. Section 4. |
| Missing C functions | All four gaps are still missing. Two can be done with an injected bundle and no patch; cookies and URL schemes need small patches. |
| Keeping it current | Monthly, at the commit WebKit's own Windows builder last passed, plus an early rebuild when a WebKit security advisory names a bug used in attacks. A workflow does all of it, down to a pull request with a green check; a person is needed when a patch, the build or a test breaks. Section 6. |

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
- Web Audio is off in WebKit's own Windows build too (`ENABLE_WEB_AUDIO` in `OptionsWin.cmake`) and
  has no Windows backend. Sites that need it stay broken on every route except 2, which has since
  brought it: see "Web Audio" in 1a.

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
to drop frames. No worse than the Media Foundation player today.

Measured since, on YouTube on an i3-10110U with a video of 60 frames a second drawn at 1296x729,
without YouTube's blurred picture (`windows/src/youtube.js`): 16 to 23 frames a second are shown
at 720p and 10 to 13 at 1080p. The graphics card decodes. The time goes to the page process, 42 to
67 ms for each frame at 720p, and to the painter, 28 to 36 ms. In the page process it is copying:
each tile of 512 pixels asks for the whole frame again, and one tile took 9 ms, six 42 to 51.
WebKit counts frames that were never painted as shown, so YouTube does not lower the quality.
`0006-video-frame-copied-once.patch` lets the tiles of an update share one image. With it (run
51586336370) 34 to 36 frames a second are shown at 720p and 28 to 30 at 1080p, and the page
process spends 16 to 20 ms on a frame at 720p. Scrolling with the playing video in sight gains
little, 10 to 15 steps a second instead of 8 to 12: there the page's own painting takes the time.

**Faster, later.** GStreamer's Direct3D 11 decoders can leave the frame on the graphics card
(`memory:D3D11Memory`). A video layer for the Windows compositor, taking a shared Direct3D texture
the way `WCPlatformLayerGCGL` takes a WebGL one, would remove every copy. That is new code on both
sides of the process boundary, perhaps 500 to 1,000 lines. Do it only if the simple path proves
too slow on real PCs.

It did, and this is now how it works (`0007` to `0013`, December 2026):

1. The decoder's frame is converted to BGRA on the graphics card by GStreamer's `d3d11convert`, into
   textures that another process can open (`VideoTexturesGStreamer.cpp`).
2. WebKit's sink waits for the frame's time. The page's first update with the video names its layer
   to the compositor; every later frame goes there from the video's own thread, as the handle of its
   texture. The page's main thread has no part in it (`WCVideoLayer.h`, `RemoteWCLayerTreeHostProxy.cpp`).
3. The compositor in the GPU process opens each texture once and draws the page with it, once for each
   refresh of the screen. Two frames may wait; more are lost, or the video would stay behind its sound.
   Updates of the page join that drawing (`WCScene.cpp`).

Frames go through memory, with the page's updates, where that cannot work: without the two elements, or
when the compositor cannot open the textures three times in a row. `R3D_VIDEO_IN_MEMORY=1` and
`R3D_VIDEO_TEXTURES_FAIL=1` make either happen. A canvas gets a frame read back from the card.
`docs/VIDEO-SPEED-LOG.md` has what each step gained and how it was measured.

### GStreamer for Windows itself

**Version and source: 1.28, built by gvsbuild, not the official installer.**

| Source | Verdict |
|---|---|
| **gvsbuild** 2026.10.0, the release our GTK already comes from | **Use this.** It has recipes for GStreamer 1.28.8, the base, good and bad plugin sets, libvpx, opus and dav1d 1.5.4 (`gvsbuild/projects/gstreamer.py`, `dav1d.py`), each from the official tarball with a checksum. It builds them with Microsoft's compiler against the very GLib we ship. Its released GTK bundle contains no GStreamer (checked: no `gst*` library in it), so we run it ourselves on a GitHub Windows machine and keep the result as a release, as we do for WebKit. It has no recipe for an AV1 decoder plugin: GStreamer's `dav1ddec` is not in the bad set but in gst-plugins-rs, which the workflow builds with cargo after gvsbuild is done. |
| Official installer, `gstreamer-1.0-msvc-x86_64-1.28.10.exe` from gstreamer.freedesktop.org (532 MB, SHA-256 `7c43ad88…d3df11`) | Fallback. It is an Inno Setup program, so it cannot be unpacked on Linux without running it, and it brings its own `glib-2.0-0.dll` beside ours. One process can load only one library of that name; GStreamer would then run on our newer GLib, which should work and is not something to discover in the field. |
| vcpkg, where WebKit's other libraries come from | No. Its GStreamer port would build a third GLib. |

The build of WebKit (section 3) then needs only headers, `.lib` files and pkg-config files for
GLib (in the GTK bundle already) and GStreamer (from our gvsbuild run), unpacked on the machine
that builds. `Source/cmake/FindGStreamer.cmake` and `FindGLib.cmake` look through pkg-config,
which the GTK bundle brings as `pkg-config.exe`; that they find the unpacked files beside vcpkg's
toolchain file is not confirmed.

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

### What is built: a plain video plays

23 December 2026. Steps 3 and 4 of the order below are done for a plain `<video>`: our WebKit is
built with GStreamer and without Media Foundation, and on GitHub's Windows machine a page plays a
two-second VP9 and Opus WebM to its end. `video_plays` in `windows/src/browser.rs` is the test:
`currentTime` goes from 0 to 2.01, `videoWidth` is right, `ended` fires, and the video drawn into
a canvas reads back as its own red and blue, so frames are decoded and painted. The page process
stays alive. With WebKit's own build the same test times out.

**What it took** is `windows/webkit-patches/0003-gstreamer-on-windows.patch`: about 170 added
lines in 22 files, and its first lines say what each part is for. Against the list above:

| Item | How it went |
|---|---|
| 1, GLib's helpers in WTF | As planned: four guards widened, three files compiled, GLib linked. `USE(GLIB)` stays off |
| 2, messages without a GLib main loop | 15 lines, and it works: a handler on the bus takes each message as it is posted and emits its signal from WebKit's own run loop, in order. The price: nothing can pop messages from such a bus, which one function does, for Web Audio and speech only. That function got its own answer with Web Audio, below |
| 3 to 6 | As planned, a few lines each |
| 7, the build | 30 lines of CMake. GLib and GStreamer are found through pkg-config, from a folder that holds only those two (`media` in `build-webkit.py`): the GTK bundle also has zlib, libpng and HarfBuzz, in other versions than WebKit's |
| 8, where the plugins are | `find_gstreamer` in `windows/src/main.rs` sets it before WebKit starts, with the list of plugins kept in the profile, and puts the program's folder on the path of the page processes, whose own folder is WebKit's |
| 9, what the compiler rejects | Guessed at 20 to 60 fixes; it was 5, and 3 of them in Media Source code that had never met Microsoft's compiler. The backend itself compiled almost as it is |

**Not foreseen**, each found by a run that failed:

- *DirectWrite* was linked only as one of Media Foundation's libraries, and the fonts need it.
- *No sound device.* GStreamer's sink for Windows fails when it opens its device, and the error
  ended the video too. With no device, the sound now goes to a sink that plays to nowhere, in
  time. GitHub's Windows machines are such computers, and so is a PC with nothing plugged in.
- *Elements we do not build.* WebKit asks playbin for deinterlacing and software colour balance.
  Our GStreamer has neither element, and playbin's "missing plugin" message ended every video.
  The patch asks only for what is installed. Still missing and only warned about: `subenc`,
  which turns subtitle tracks inside a file into WebVTT. Adding `deinterlace`, `videofilter` and
  `subenc` to `gstreamer-windows.yml` is the better cure.
- *The download buffer* keeps its file in `/var/tmp` and removes it while open. Off on Windows,
  so a video is buffered in memory.

**Measured there:** `MediaSource.isTypeSupported` says yes to VP9 and Opus in WebM, and no to AV1
and H.264 in MP4; `canPlayType` says "probably" for the WebM and nothing for H.264 with AAC.
H.264 is expected, with no graphics card. AV1 was not, and is yes since (see "Media Source
plays" below). GStreamer's libraries, its 24 plugins and the program that lists them are
14.7 MB before the installer compresses them, and the installer grew from 59.1 to 65.3 MB.

**What it weighs at rest: nothing, since it is loaded late.** With `0003` alone WebKit2.dll
named GStreamer's libraries and JavaScriptCore.dll GLib's, so the network process, the graphics
process and every page process loaded them at their start. Measured on GitHub's machine with one
plain page and no video, as the private working set, which is what a process alone costs
(`video_plays` prints it):

| | Without GStreamer (330696, runs 51297288659 and 51297310559) | GStreamer loaded at the start (run 51278417754) | Loaded late (run 51320763995) |
|---|---|---|---|
| Network process | 5.5 MB | 8.8 MB | 5.5 MB |
| Graphics process | 4.7 MB | 8.3 MB | 4.8 MB |
| Page process | 16.6 MB | 19.9 MB | 16.9 MB |
| First page of a new profile | 216 and 266 ms | 346, 802 and 914 ms | 354 and 362 ms |

About 10 MB, and probably a part of a second at the start, for something most processes never
use. `0004-gstreamer-loaded-late.patch` takes it away: the libraries are named to the linker as
loaded late (`/DELAYLOAD`), and Windows then loads them when a function of theirs is first
called, which is when a page first plays something. `video_plays` fails if any of WebKit's
processes has a library of GLib or GStreamer loaded before that, or if the network or graphics
process ever has one of GStreamer's. A page that has played keeps about 5 MB more: 21.5 MB five
seconds after the video's end. What the patch had to do:

- Windows loads a library late only if nothing but functions is taken from it. WebKit took 13
  variables from gstreamer-1.0-0.dll, all through macros of GStreamer's headers
  (`GST_TYPE_CAPS`, `GST_VALUE_HOLDS_CAPS()`, the level its logging macros look at). One header
  of the backend makes those names stand for functions that give the same values.
- JavaScriptCore.dll loaded GIO for two D-Bus helpers nothing on Windows uses. Left out there.
- **A bug of lld-link, found the hard way, and the linker that has it fixed.** A function of a
  library loaded late is looked up at its first call, by a piece of code the linker puts before
  it. The one lld-link wrote until LLVM 21 kept the call's floating point arguments exactly
  where Microsoft's `__delayLoadHelper2` saves its registers, so the second of them arrived as
  garbage, once, for each function (<https://llvm.org/bz52599>). The first `gst_element_seek()`
  of a page got a garbage rate and the page process crashed: every seek through Media Source.
  The compiler on GitHub's machine is LLVM 20, so the build links with lld-link of LLVM 21.1.8
  and checks what comes out (section 3, "The linker"). `media_source_plays` passes with that
  linker and nothing else done about it (run 51327260368).
- Where a page first needs GStreamer, WebKit has every function of the nine libraries looked
  up at once (`__HrLoadAllImportsForDll`). A missing library then shows as media that cannot
  play, not as a crash at some later call.

**What is shipped.** A page process loaded these plugins for the two tests: `app`,
`audioconvert`, `audiofx`, `audioresample`, `coreelements`, `matroska`, `opus`, `playback`,
`typefindfunctions`, `videoconvertscale`, `videoparsersbad`, `volume`, `vpx`, and `opusparse`
for Media Source. `package.ps1` ships those and what other sites need of the same kind:
`isomp4`, `audioparsers`, `dav1d`, `mediafoundation` (AAC), `d3d11` (H.264 on a graphics card),
`wasapi2` and `autodetect` (sound that is heard), `pbtypes`. It leaves out the two that only
make test pictures and test sound, which is all there was to leave: 22 of 24 plugins, 14.5 MB
before 14.7, and an installer of 65.4 MB as before. The build of GStreamer was already cut to
what WebKit needs. `package.ps1` then runs GStreamer's own tool from the staged folder, with
nothing else to find libraries in: every plugin has to load and every element WebKit asks for
has to be there, or no installer is made.

**Not shown by this:** sound that is heard, H.264 and AAC, seeking, anything on a real graphics
card, and whether the picture is smooth. The installed program was only started with
`--version`, which loads no WebKit. All of that needs a real PC.

**Media Source plays.** It is switched on in this build, and `media_source_plays` in
`windows/src/browser.rs` passed on GitHub at its first try, with nothing changed in WebKit for
it: the messages taken off the bus by our handler are enough for it. A page cuts a four-second
VP9 and Opus WebM where its clusters begin and appends what is before the first one and then
each of the five clusters by itself, as video sites do. It plays, jumps from the first second
to 2.5 seconds, where `seeked` fires and `currentTime` is 2.50, plays on to its end at 4.01, and
the canvas shows the video's red and blue before the jump and after it.

What YouTube asks `MediaSource.isTypeSupported` first, as answered there, on a machine without
a graphics card:

| Asked | Answer |
|---|---|
| `video/webm; codecs="vp09.00.51.08.01.01.01.01.00"` | yes |
| `audio/webm; codecs="opus"` | yes |
| `video/mp4; codecs="av01.0.08M.08"` | yes, since the change below |
| `audio/mp4; codecs="mp4a.40.2"` | yes: AAC is decoded by Windows (`mfaacdec`) |
| `video/mp4; codecs="avc1.640028"` | no: H.264 is the graphics card's, and there is none |

*AV1 in MP4 said no* although its decoder was there, because WebKit counts MP4 as a container it
can play only where something decodes H.264 or H.265
(`GStreamerRegistryScanner::initializeDecoders`). On Linux something always does. Our GStreamer
leaves both to the graphics card, so on a computer without one MP4 was unknown and AV1 in it
refused. The patch lets an AV1 decoder with an MP4 demuxer count too. A PC with a graphics card
never had the problem. Whether AV1 in MP4 then plays is not tested: no AV1 encoder is at hand
in GStreamer's build, only the small file `gstreamer-check.ps1` decodes.

Still open for YouTube, and not to be had from GitHub's machines: its own checks of the browser,
changes of quality in the middle of a video (appends in another size), jumps outside what is
buffered, long videos and what they do to memory, and H.264 on a real graphics card.

### Web Audio

Games, chat sites and players make their sounds with it. `0014-web-audio-on-windows.patch` and
`ENABLE_WEB_AUDIO` switch it on (December 2026). WebKit's GStreamer code for it is used as it is;
what Windows needed:

- **Starting and stopping.** WebKit waits for a message in the queue of the pipeline's bus. No
  message gets there without a GLib main loop (item 2 above), so the page would wait for ever. On
  Windows it asks for the pipeline's state instead, for five seconds at most.
- **The number of channels** comes from GStreamer's list of sound devices, which is waited for on
  the page's main thread: two seconds at most here.
- **Time to spare.** GStreamer's `wasapi2sink` keeps 20 ms of sound whatever buffer time it is given,
  and has handed most of them to Windows already. WebKit hands it 12 ms at a time, by a clock whose
  waits end up to 16 ms late, as Windows' timers tick every 15.6 ms. In a Windows 11 machine 3 to 5 %
  of a tone was missing, heard as crackling. So the latency is 70 ms, about what it is on Linux.
- **Two clocks.** The pipeline goes by the system's clock, the sound card by its own, and WebKit tells
  the sink not to correct the difference (`slave-method` `none`). The card got ahead by 40 ms at once,
  two seconds after it started, and from then on every piece came too late: the page went silent and
  stayed so. The sink corrects itself here (`skew`), from 10 ms on.

  GitHub's machines have no sound device and notice neither: listen on a real one.
- **The sound of a room** (`Composite.wav`), with which a `PannerNode` places a sound in space, is a
  file in `WebKit.resources\audio`. Other ports have it in their library.
- **Five more plugins**: `gio` (a sound file is read from memory), `interleave` (its channels are
  taken apart), and `wavparse`, `ogg` and `vorbis` for the files many games come with. They are in
  the second build of GStreamer (`gstreamer-build.txt`).

`web_audio_plays` in `windows/src/browser.rs` checks it with the page `windows/audio-test.html`:
WAV and Vorbis are decoded, a sound on the right is louder there, one is played with its clock at
the right speed, and stopping and starting again work.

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

1. **Nobody can debug it.** There is no Windows PC on this side. Every try is: push a patch,
   wait for GitHub to build and run it, read logs. A deadlock between GStreamer's threads and the main thread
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
3. Write the patch (items 1 to 7), compile, and fix what the compiler finds. Done.
4. Get the canvas test above passing on GitHub. Done for a plain video; Media Source is next.
5. Kodas tries YouTube.

## 2. Ad blocking

**It works**, as far as a test can show. Our build (section 3) has it switched on, and
`content_rules_block_a_request` in `windows/src/webkit.rs` passes on GitHub's Windows machine: a
page that loads a script loads it; a rule list that blocks the script is compiled under a new
name, found in the store again and added to the page's content controller; the same page then
loads without the script, and the server never sees the request.

The browser uses it (`windows/src/blocker.rs`): the lists of the Linux version, chosen, aged and
converted by the code both share (`core/src/filters.rs`), downloaded through Windows' own HTTP
client, compiled into the folder `filters` of the profile and looked up there at the next start.
All pages share one content controller, so lists go to work, and the switch in the menu takes
effect, in the pages that are open. It starts with WebKit, at the first web page. As on Linux,
pages wait the milliseconds it takes to find the lists compiled before, so a start's first
request is filtered; nothing waits for a download or for compiling, so a new profile's first
pages load unfiltered until its lists are compiled. `ads_are_blocked` in
`windows/src/browser.rs` goes through all of it with the real lists, a second start in a process
of its own included. Two things differ from Linux:

- Every update compiles under new names, and the lists before it are deleted at the next start
  (see "Replacing a list that is in use" below).
- The hiding rules for single sites are not applied. On Linux they are a style sheet added to the
  page; the C interface has user scripts only, and those run in the page's own world (section 5).
  The hiding rules for all sites are a rule list like the others and do work.

What follows was written before the build existed.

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
  (Settled since: two were needed, see section 3.)
- **Replacing a list that is in use.** The store deletes the old file and moves the new one into
  place (`APIContentRuleListStore.cpp`, around line 455). Windows refuses to delete or replace a
  file that is mapped. Give every compiled list a new name (for example, with a hash of its rules)
  and remove old names at the next start. That avoids the question. (Still not tried: the test
  takes a new name each time.)

## 3. Building

### On GitHub's Windows machines: how it is built

`.github/workflows/webkit-build-windows.yml` builds it, and `windows/build-webkit.py` holds the
steps. GitHub's Windows machines come with Visual Studio, the Windows SDK, LLVM, CMake, Ninja, Perl,
Ruby, Python and vcpkg under GitHub's own terms, so nothing is installed on the owner's computer
and nobody here accepts a licence. The first plan was to cross-compile on the owner's Linux
computer ("The other way" below); it was dropped because it needs both. The fear that went with
it, that a build would not fit the six hours a job may run, was wrong by a wide margin: without
tests and debugging information it takes a little over an hour.

It is a native build, done the way WebKit's own Windows builder does it
(`Tools/Scripts/build-webkit --win --release`, read in `Tools/Scripts/webkitdirs.pm`): the
environment of a Visual Studio command prompt, `clang-cl` from LLVM as the compiler, vcpkg for
the libraries (`vcpkg.json` and `vcpkg-configuration.json` in WebKit, which fix their versions),
CMake with `-DPORT=Win -DCMAKE_BUILD_TYPE=Release -DDEVELOPER_MODE=ON`, and Ninja. The script
calls CMake and Ninja itself, with the arguments `build-webkit` would give, because it has to
stop Ninja when a job's time is nearly up. It runs on the image `windows-2022`: Visual Studio
2022 and LLVM 20, as WebKit's builder has. On `windows-2025` the same LLVM stands beside Visual
Studio 2026, whose C++ library refuses any Clang older than 22.

**What differs from the official build**, all in `OPTIONS` at the top of the script:

| | Official | Ours | Why |
|---|---|---|---|
| Content rule lists (`ENABLE_CONTENT_EXTENSIONS`) | off | **on** | The ad blocker's engine. Section 2 |
| Video and sound (`USE_GSTREAMER`, `ENABLE_MEDIA_SOURCE`) | Media Foundation, no Media Source | **GStreamer, with Media Source** | Section 1a. `0003-gstreamer-on-windows.patch` makes it possible. WebKit then needs GLib's and our GStreamer's libraries beside the browser, which the archive does not carry |
| The linker | lld-link of the builder's LLVM 20 | lld-link of LLVM 21.1.8 | LLVM 20's loses arguments on the way to a function of a library that is loaded late, as GLib and GStreamer are. "The linker" below |
| Optimization (`LTO_MODE=thin`, `USE_PGO_PROFILE`) | file by file | **each library as a whole, and by a profile** | "The profile" below. `0029-optimized-as-a-whole.patch` and `0033-a-profile-on-windows.patch` make it possible |
| Debugging information | in every object file, and `.pdb` files | none (`NO_DEBUG_INFORMATION`, which `0001-no-debug-information.patch` adds) | It multiplies the size of the build tree, which has to fit in the cache, and we ship none of it |
| API and layout tests | built | not built | Programs that test WebKit. A large part of the build, used by no one here |
| The back-forward list written in Swift (`ENABLE_BACK_FORWARD_LIST_SWIFT`, `ENABLE_IPC_TESTING_SWIFT`) | on | off | It needs a Swift toolchain on the machine and 30 MB of Swift libraries beside WebKit. Off, WebKit uses its C++ one, as it does wherever Swift is missing |
| Microsoft's C++ runtime in the archive | from the builder's compiler | from the redistributable folder of the Visual Studio that compiled ours | Code needs a runtime at least as new as the compiler's headers. The official archive's is older than this compiler |

**The linker** is not the machine's. The compiler stays clang-cl of LLVM 20, which WebKit's own
builder uses, but `build-webkit.py` links with `lld-link.exe` of LLVM 21.1.8, because the one of
LLVM 20 writes faulty code before every function of a library that is loaded late
(<https://llvm.org/bz52599>, and section 1a, "What it weighs at rest"), and GLib and GStreamer
are loaded late. It is taken with 7-Zip out of LLVM's own installer,
<https://github.com/llvm/llvm-project/releases/download/llvmorg-21.1.8/LLVM-21.1.8-win64.exe>
(374 MB, SHA-256 `7a5386c2…0c0450113`, checked; nothing of the installer is run), and kept with
the build tree in `build\linker`. Before packing, the script looks through every library and
program it made: none may contain the code the old lld-link put there, and WebKit2.dll must
contain the new one. `source.txt` in the archive names the linker beside the compiler. When the
machine's LLVM is 21 or later, this can go.

**The profile.** Firefox and the browsers made from Chromium are compiled twice: the first build counts how
often each piece of it runs while it is used, and the second makes the frequent pieces fast and the rest small.
WebKit's own Windows build does neither that nor optimization across files. Ours does both since December 2026.
What was counted is a file that `windows/webkit-profile.txt` names, kept among this repository's releases. It goes
on being right when WebKit changes: a function that is not as it was when it was counted is compiled as without a
profile. So it is made anew now and then, once a year or after large changes, and not every month:

1. Run `webkit-build-windows.yml` by hand on a branch, with "training" ticked. It builds WebKit with counters, in a
   kept tree of its own. The tests after it may fail, as such a WebKit is slow. The artifact `webkit-maps` has the
   `llvm-profdata.exe` that fits.
2. Put that WebKit into an installed browser (or install the artifact `unsigned-windows`) on a Windows machine that
   nobody uses meanwhile, and run `windows/train.ps1` there. It runs Speedometer and JetStream, opens ten well-known
   sites and scrolls in them, and has WebKit's processes end so that they write their counts down.
3. Publish the file as a pre-release, put its address and checksum into `windows/webkit-profile.txt`, and build as usual.

One tool is downloaded: **gperf**, which WebKit needs and the machine lacks. It is GnuWin32's
3.0.1, the one WebKit's instructions for Windows name, from
<https://downloads.sourceforge.net/project/gnuwin32/gperf/3.0.1/gperf-3.0.1-bin.zip> (SHA-256
`413d9f55…962dcc`, checked on every run). It is GPL software. It runs on GitHub's machine to write
lookup tables and none of it is shipped.

**The kept tree.** The workflow keeps `build\` whole in GitHub's cache: object files, generated
sources, vcpkg's installed libraries. The next run restores it and compiles only what a changed
file reaches. That makes a compiler cache and vcpkg's own binary cache unnecessary. Three things
make it work, all in the script:

- *Source times.* Ninja rebuilds whatever is older than its source, and every job checks WebKit
  out afresh, which would make every file new. So `build\source-times.txt` keeps the content
  and the time of every source file as first seen, and a file whose content is the same gets
  its old time back. A file changed by a new patch or a new commit keeps its new time and is
  rebuilt, with all that includes it.
- *Links.* The build reaches WebKit's headers through 4,500 links. The archive the cache makes
  brings a link back as something Windows can neither open nor remove. So the links are taken
  out before the tree is kept, listed in `build\links.txt` with their age, and made again, as
  old as they were: Ninja on Windows looks at the age of the link, not of what it points to.
- *Its name* holds the versions of clang, Visual Studio's compiler, the Windows SDK, CMake, Ninja
  and vcpkg. When GitHub updates one of them the tree is not continued, because its files would
  look up to date and not be. A build from nothing follows.

A repository gets 10 GB of cache for everything, and an entry cannot be replaced, so each job
removes the trees kept before it once its own is saved: 0.87 GB, and twice that for a moment.
GitHub drops an entry that nothing has read for seven days, so the monthly build is nearly always
from nothing. A cache also belongs to its branch: a run on master goes on only from a tree that
a run on master kept, never from one a branch made, while a branch without a tree of its own
starts from master's. To throw the tree away on purpose, raise `STATE` at the top of the
workflow.

A newer commit of WebKit can be built on the tree of an older one, and the renewal does so when
master's tree is still there. The source times see to it that whatever changed is compiled
again. One thing they cannot see: a file that the older commit put into `bin\` and the newer
one no longer makes would stay there and be packed. Compare the archive's list of files with
that of WebKit's own build of the same commit (the line `from` in `webkit-build.txt`) when in
doubt, and raise `STATE` if it has more. Tried on 23 December 2026, from 330696 to 331434@main,
738 commits on: 4,436 of 77,573 source files had changed, the build took 1 hour 16 minutes, hardly
less than from nothing, and the archive held exactly the files of WebKit's own build of that
commit, the one new file among them, plus `source.txt`.

**In parts.** Should a build ever take longer than a job may run, it still ends. The `build`
job runs up to three times, one after the other. Each part builds until `BUDGET` minutes after
its start (285), then asks Ninja to stop as Ctrl+C would, which stops the compilers and removes
what they left half made, and keeps the tree; the next part goes on from there. The part that
finishes packs the result, and the parts after it find that done and end in a minute. If three
are not enough, the third fails with the tree kept: run the workflow again and it goes on. This
was tried with parts of 40 and 50 minutes.

**Measured**, on 22 and 23 December 2026, at 330696@main, on GitHub's standard Windows machines
(4 cores, 16 GB):

| | |
|---|---|
| From nothing | About 1 hour 20 minutes of one job: 2 minutes to fetch WebKit, 12 for vcpkg's libraries and CMake, a little over an hour for Ninja (8,760 steps). Measured in two parts cut short at 50 minutes, to try the hand-over: 51 and 33 minutes |
| After a change to two files of WebKit, from the kept tree | 4 minutes 40 seconds, linking and packing included |
| With nothing changed, from the kept tree | 3 minutes: 20 seconds to restore the tree, 2 minutes to fetch WebKit, the rest to see that nothing is to do and pack. The whole run, tests and installer included: 7 minutes |
| The whole run, with the three `build` parts, the Windows version's tests and its installer | 12 minutes after that change |
| Kept tree in the cache | 0.87 GB; 1.7 GB for the moment two exist |
| The archive | 70.1 MB, 207 MB unpacked. Its files are all dated 1980, so the same build gives the same archive: two runs at one commit that reused the kept tree both gave SHA-256 `b915a43e…8d9a29b5`. A build from nothing does not: Microsoft's linker stamps each DLL with the time it was made, so the first build on master (published as `webkit-own-330696`, SHA-256 `54822d97…e2bd96ae`) has the same files at the same sizes with other bytes. The checksum names one build, not the source. The installer made with it is 59.1 MB; with the official build, 61.4 MB |

What the compiler had to be told, in `0002-content-rule-lists-on-windows.patch`: one ambiguous
constructor call, and one function that every port defines and Windows did not. Section 2's
"expect small fixes" held.

### Running it

- **To try a change** (a patch, an option, a newer commit): push it to the branch
  `win/webkit-build`. The workflow builds, then calls `windows.yml` with the result, which builds
  the Windows version with it, runs its tests (`real_pages`, and `content_rules_block_a_request`,
  which compiles a rule list and sees a request blocked), builds the installer and installs it.
  The archive stays with the run for a week as the artifact `webkit-own`, the installer for three
  days as `unsigned-windows`. Nothing is published.
- **To publish** what master's `webkit-build.txt` names, after a patch or an option changed:
  Actions > "WebKit for Windows, our build" > Run workflow, on master. The same, and when the
  tests passed the archive is kept as a pre-release named `webkit-own-<revision>` (a second build
  of one revision gets `-2`, since a release here cannot be changed). Then the job `Propose` puts
  the two lines `address` and `sha256` into `windows/webkit-build.txt` on a branch
  `webkit/<revision>` (`webkit/<revision>-2`), starts `windows.yml` there and opens a pull
  request. Once that is merged, `fetch.ps1` and `package.ps1` use the build. The archive has the
  layout of WebKit's own, everything under `bin\`, and a `source.txt` that names the commit, the
  patches with their checksums, the options and the compiler.
- **A newer commit of WebKit** is the monthly workflow's work, which calls this one: section 6.
- **When a part fails**, its log shows what failed and nothing else; everything Ninja and vcpkg
  said is in the artifact `logs-part-<n>`. Ninja is told to build all it still can after a
  failure, so one run shows every error, and the tree is kept, so the fix, once pushed, compiles
  only what was missing.

### Our patches

`windows/webkit-patches/*.patch`, applied with `git apply` in the order of their names, so number
them. Text above the first `diff --git` line is ignored and says what the patch is for. To write
one: check WebKit out at the pinned commit (the first lines of `source` in the script show a way
that takes two minutes and 2 GB), apply the patches before it, change the files, and save
`git diff`. A patch that no longer applies after the pin moves fails the build in its first
minutes.

Video through GStreamer is `0003`. For it the step `media` of the script downloads the GTK bundle
and our GStreamer, as `webkit-build.txt` and `gstreamer-build.txt` name them, and puts the headers,
import libraries and pkg-config files of GLib and GStreamer, and nothing else of the bundle, into
`build\media`, which is kept with the tree. When either download changes, WebKit is built again
against it. The script notices changed options and configures again.

Scripts in a world of their own are `0016`: three functions that take the name of a world, beside
those that only know the page's. `windows/src/webkit.rs` uses them for `src/page.js` and
`src/fill.js`, and WebKit without this patch does not start with the browser.

What made it slower than on Linux is mended by `0025` and `0030`. Page timers were up to a sixtieth of a second
late, as Windows counts in such steps: they wait on a precise clock of their own now. And the page was painted once for
every tile of 512 x 512 that had changed: tiles are as wide as the page now, and a small layer is a single one. `0031`
has the ad blocker remember what its rules say about an address.

A crash that WebKit wants, when one of its checks fails, names that check since `0032`: the address in a crash report
is then in the function that gave up, with the code `0xc0000420`. The artifact `webkit-maps` of the run that built the
engine turns the address into the function's name.

To try YouTube in a virtual machine, set its clock to the time zone its internet address is in. With
another, YouTube's check for robots fails and videos end after about 45 seconds with "Something went wrong";
the Linux version does the same when started with `TZ=UTC`.

A page that closes no longer stops the drawing of the others with `0021`. No test on GitHub sees that, as
pictures taken there do not show the page: play a video, open and close another tab some thirty times, and
look whether the picture still moves. Without the patch it stood still after one to three.

PDFs are `0018`. WebKit brings PDF.js and shows a PDF with it on Linux; the option `ENABLE_PDFJS` builds
that for Windows too, and the patch finds its files, which `build-webkit.py` puts into
`WebKit.resources/pdfjs`. Printing is `0019`: WebKit lays a page out for paper everywhere, but for Windows it
had no way to draw the sheets. The browser asks for them one by one, as images of up to 300 dots per inch
(`windows/src/print.rs`), so text in a PDF made by a printer, as "Microsoft Print to PDF", cannot be selected: our own window for
printing (`widgets/src/print.rs`) leaves that one out and offers to save a PDF instead.

Save as PDF makes the file in another way, `0067`: the page's process has Skia draw the printed pages into a PDF, as it
does for WebKitGTK, and hands the file over in one piece (`windows/src/pdf.rs`). Skia's code for PDFs was in the build
all along. `0068` has HarfBuzz take the glyphs that are used out of each font: without it whole fonts go into the file,
and those that share a file (`.ttc`: Cambria, Yu Gothic, Microsoft YaHei) cannot be read by the programs that show it.
`harfbuzz-subset.dll` came with vcpkg's HarfBuzz before, and nothing used it. GTK has loaded its own library of that name
before WebKit is loaded into the browser's process; both have to have the five functions Skia calls. `0069` makes links
in the PDF, which WebKitGTK's have not got. A message that carries shared memory or other bytes has to be
listed in `Scripts/webkit/opaque_ipc_types.tracking.in`, or WebKit's build ends while it writes the code for its messages.

Certificates are `0017`. curl gives LibreSSL the roots that are in Windows' store, and a new Windows
has some two dozen; the rest of those it trusts come from Microsoft when Windows itself checks a chain.
What LibreSSL refuses for want of a root is therefore shown to Windows (`CertificateTrustWin.cpp`). No
test on GitHub covers it, since it takes the internet and a store with a root missing: remove one, such as
"Starfield Services Root Certificate Authority - G2" and "Amazon Root CA 1", and open a site that needs it.

Full screen for pages is `0005`. The C interface has callbacks for it, called "for testing", and
the Windows port alone ignored them; the patch has it keep them, as the GTK port does, and has them
called when WebKit ends full screen by itself too. `windows/src/webkit.rs` switches the setting on.
With a WebKit without this patch a page is offered full screen and then refused it.

### What the port never had

Four patches add what other ports of WebKit have, or mend what is broken in this one:

- `0046`: the clipboard goes by the browser's process. With it pages take pictures and files from the clipboard, get
  formatted text cleaned, and give a picture both as PNG and as a bitmap.
- `0047`: drag and drop. Each view is a drop target, and a page can start a drag (`WebViewDrag.cpp`). Windows runs a message
  loop of its own meanwhile, so the browser keeps GLib's going with a timer (`WKViewSetDragCallback`). Of files a page
  learns the names while they are held over it and the paths when they are dropped, and a drag that a page starts
  never holds files. GTK's own `DropTarget` finds no text on Windows, so `windows/src/drops.rs` reads it for the tabs and
  the address bar.
- `0048`: WebM films with `loop` go round. GStreamer refuses the kind of seek that repeats a film without a gap when the
  file comes over the network bit by bit, and WebKit waited for ever.
- `0049`: docked developer tools stay within the page's part of the window, and go and come with its tab.
- `0050`: the browser learns with which button and which keys a link was clicked, so that the middle button and Ctrl open a
  tab behind.
- `0051`: the screen stays on while a film plays (`SetThreadExecutionState`).
- `0052`: what sites have kept can be removed for the last hour or day.
- `0053`: the browser shows calendars, colours and suggestions for the fields of a page. The fields themselves, and other
  things WebKitGTK has on and the Windows port off, are switched on in `windows/src/webkit.rs` (`ON`).
- `0054`: a timer that is started again just as it goes off no longer holds up those behind it. Found by reading; it has
  not been seen to happen.
- `0055`: a page does not count as loading any more when the user chose to stay on it.
- `0056`: a page could stand still for good after its tab was left and shown again on a busy computer, and clicks were
  lost with it, as the mouse waits for the page's next picture. The fault was in our own `0008`: a page that takes every
  second update was left out once and never served again. 0.3.0 has it.
- `0060`: the browser can end what a page records (`WKPageStopMediaCapture`), for the button behind the lock. With an
  engine without it there is only the icon that says so.
- `0061`: sites can show notices from their service worker (`ENABLE_NOTIFICATION_EVENT`), which GTK has on. All else that
  notices and the location take was there, but for the two ends outside of WebKit: `windows/src/notices.rs` shows
  the notices and `windows/src/location.rs` asks Windows for the place.
- `0063`: game controllers through XInput, read by the browser's process, on a thread of its own, and only while the page
  in front uses them (`GamepadProviderWin`). Sites know them by the name other browsers on Windows give. With no
  controller at hand, `cargo test -- --ignored pages_find_controllers` tells only that the functions are there;
  `a_controller_in_your_hand` is for somebody who has one.
- `0064`: whole folders for fields with `webkitdirectory`, and dropped ones. A page's process sees no files, so the network
  process lists them for it, and only what the user gave the page. `windows/src/requests.rs` offers folders then.
- `0065`: `OffscreenCanvas`, in workers too. Such a canvas is painted with the page, and gets its pictures through the
  page's main thread one at a time. WebGL is there on the page and not in workers, as in WebKitGTK.
- `0066`: the controllers of the PlayStation 4 and 5, through Raw Input, without rumble.
- `0074`: the Pro Controller of the Switch, the same way. By cable it sends nothing until it is greeted, so it is written to once.
  Written from what others found out and from Linux's driver, and not tried with a real one: somebody who has it should open
  a page such as hardwaretester.com/gamepad, by cable and by Bluetooth.
- `0072`: a picture of the page is drawn only where it differs from the one before, and not at all where nothing does. The
  compositor drew the whole window for each update, which took two cores where there is no graphics card. Each layer notes
  where it will be and a number made from all it is drawn with (`TextureMapperLayer::drawn`), and `WCScene` compares the
  notes. Layers in space, reflections, backdrops and blurs still have everything drawn, and so has one picture a second.
  `R3D_WHOLE_PICTURES=1` switches it off. `R3D_CHECK_PICTURES=FILE` has the engine compare each picture with a whole one,
  which the test `pictures_drawn_in_part_are_whole` reads: set it and visit a few sites after a change to this.
- `0075`: the clock that WebKit's timers run on was the time of day, held still where that went back. A computer whose time is
  set right after it started could have timers that stand still for hours. It is the performance counter now, as in GStreamer.
- `0076`: a `<video>` that shows a canvas' stream is seen (its pictures stayed in ordinary memory), and
  `requestVideoFrameCallback()` calls back.

- `0062`: WebKit's own timers (`RunLoop::Timer`) go off in the browser's process. They are looked at in `RunLoop::run()`, and
  GTK's loop runs in its place, so none ever had: what WebKit does there after a time (ending processes it keeps for
  later, telling that a page does not answer, taking back the right to a camera) did not happen.
- `0070`: arguments of a call are made from right to left on Windows. Where one takes a variable away that another one before
  it still uses, that one finds it empty here, and only here. `readEntries()` crashed by it.

### Cameras, microphones and recording

`0057` and `0058`, with the options `ENABLE_MEDIA_STREAM` and `ENABLE_MEDIA_RECORDER`. Screens and windows are `0073`, and calls
`0071`: `docs/CALLS.md`.

**Who opens the devices.** A page's process is in an AppContainer without capabilities, and Windows gives such a process
neither a camera nor a microphone. Giving the container the capabilities `webcam` and `microphone` would let every page's
process reach them once it was taken over, without the question. So the graphics process opens them, as on the Mac, and
hands on what comes out (`GPUProcess/win/RemoteMediaCaptureProxy.cpp`, `WebProcess/GPU/win/RemoteMediaCapture.cpp`):

- The browser asks the graphics process which devices there are. A page's process is not told of any, nor what they
  are called, until the person has said yes. On Linux it is the page's process that looks.
- After a yes the browser tells the graphics process so, for that page's process and for camera and microphone apart
  (`updateCaptureAccess`, which is WebKit's own), and it opens nothing for others.
- That ends when none of the process's pages say any more that they capture, five seconds later. What still
  runs then is stopped. So whatever records also shows in its tab.
- What a page wants (size, rate, format) goes out of the sandbox as numbers and one name, not as text in GStreamer's language.
- A camera's JPEG pictures are decoded in the page's process, and there is where everything else happens, by the code
  that Linux uses. Its pipeline starts with an element of ours, `webkitremotecapturesrc`, in place of the camera's.
- A screen or a window goes the same way. The browser asks with small pictures of them (`windows/src/screens.rs`) and names the
  one that was chosen to the graphics process, which gives a page's process no other (`AllowCaptureOfDisplay`).
- Pictures go over in shared memory, sound in the message itself. A page that is busy gets fewer pictures: four may be
  on their way at most.

What the devices can record is found by GStreamer's `mediafoundation` and `wasapi2`. Left out of the list are what a
loudspeaker plays, which `wasapi2` offers as a microphone, and the second entry of a camera that DirectShow knows, too.

**Recording** gives WebM with VP8 or VP9 and Opus. Windows has an encoder for H.264, but WebKit does not know how to drive
it, so `isTypeSupported()` says no to it. A page that names no format gets WebM, where Linux would try MP4.

**Recording the screen** is left out: on Linux it goes through the desktop's portal. Pages do not find `getDisplayMedia`.

GStreamer needs `videorate`, `encoding`, `transcode`, `jpeg` and `jpegformat` for it, which build 3 has.

### Checking a patch without Windows

LLVM's compiler for Linux with the headers of [llvm-mingw](https://github.com/mstorsjo/llvm-mingw) can check single files, which
takes seconds and needs nothing of Microsoft's. CMake configures the Windows port with it, given libraries that are
empty files. The target `x86_64-unknown-windows-itanium` with `-fms-extensions`, and `__MINGW32__` defined for the headers,
says what `clang-cl` says of exported classes, too ("cannot be applied to member of 'dllexport' class"). Two things it
finds that otherwise end a build after an hour: a variable taken out of one of GStreamer's libraries, which then cannot
be loaded late (look for `dllimport` globals in the output of `-emit-llvm`), and a function that is used and in no file.

### The other way: cross-compiled on Linux

Not used. Upstream supports it since March 2026 (bug 282276, 309008@main), with `clang-cl` and
`lld-link` and no Microsoft compiler, and it would be several times faster on the owner's
20-thread computer than on GitHub's four cores. But it needs `sudo pacman -S clang lld llvm ninja
cmake ruby gperf zstd`, and it downloads Microsoft's Windows SDK and C runtime through xwin,
which means accepting Microsoft's licence for the Visual Studio Build Tools
(<https://go.microsoft.com/fwlink/?LinkId=2086102>): both are the owner's to do, and the build is
meant to run without him. Two more things were never settled: WebKit's scripts name the tools as
Debian's LLVM 20 packages do, and whether Arch's newer LLVM compiles this WebKit.
`scripts/build-webkit-windows.sh` is that route, written from source and **never run**. It can go
if nobody takes it up.

## 4. Sandbox

### Since December 2026

Pages run in an AppContainer, on Windows 10 and 11. That is steps 1 and 3 below, and it took days, not years: by
then our build had video play from bytes that WebKit fetches, and drew in the graphics process.

- `0026` turns handle passing around. The browser copies handles into a page's process and out of it. The page's
  process has no right to open any other.
- `0027` starts the page's process in the container the browser names (`WKPageSandboxSetAppContainer`), and names pipes as
  containers need it. What a page's process asked Windows for by itself and may not have now, the browser answers:
  the time of a file the user has chosen and, since `0046`, the clipboard. That was found late, by hand: nothing could be
  copied from a page or pasted into one, and no test had ever tried. `pages_copy_and_paste` does now.
- `windows/src/webkit/sandbox.rs` makes the container, `R3DBrowser.Page`, one for all pages of the user, and lets it read the
  program's own folder. That takes a seventh of a second once per installation. The uninstaller deletes it.
- In it a page's process can read and write no files of the user, reach no network, and not open the browser's
  process; what it starts is in the container too. The test `pages_run_in_a_sandbox` takes the rights of a page's
  process and tries to read a file, to write one and to open the browser, and looks that it has no right to the network.
- If the container cannot be made, pages run without it as before, and the browser says so on its error output.

Not in it: the network and the graphics process. All sites share the one container, so it keeps the computer apart
from pages, not one site from another; those have processes of their own, but no more than that.

What follows is how it was before, and how the way there looked.

### Before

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
All four are missing at this commit. Our patches have closed all but the snapshots since: the last one
came with `0016` (December 2026), which saved passwords needed, the first two with `0024`, for
extensions, which also has scripts, style sheets and message handlers by page and world, what a page
loads, and headers of a request. `0045` lets the browser accept one certificate for one site, and no other
(`WKWebsiteDataStoreAcceptCertificateForHost`): each data store has its own, so an exception made in an ordinary window
does not count in a private one. What extensions still miss is under "On Windows" in
`docs/EXTENSIONS.md`. An injected bundle is a DLL of ours that WebKit loads into each page process; the
browser does not have one yet.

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

- **How often.** Monthly, by itself. Sooner when an advisory says a bug is being used in
  attacks: check that the fix is in WebKit's main branch, and run the workflow by hand that week
  (Actions > WebKit for Windows > Run workflow, on master).
- **Which commit.** The newest that WebKit's own Windows builder built successfully and
  uploaded, which `windows/renew-webkit.sh newest` asks its build server for. Never the newest
  commit blindly; main is where new bugs arrive too. WebKit's build of it stays on its server
  for about two weeks (the line `from` in `webkit-build.txt`), as something to compare ours with.
- **Each time**, with nobody involved, `.github/workflows/webkit-windows.yml` on the 3rd of the
  month:
  1. *Look for a newer commit.* Nothing newer, or a branch `webkit/<revision>` that proposes it
     already: the run ends there.
  2. *Build.* It calls `webkit-build-windows.yml` with the revision, which builds ours at that
     commit with our patches (section 3), on master's kept tree if GitHub still has it and from
     nothing if not. `webkit-build.txt` is moved to the commit only inside each job
     (`renew-webkit.sh pin`).
  3. *Test.* `windows.yml` with that archive: the Windows version's own tests, `real_pages`,
     `content_rules_block_a_request`, `ads_are_blocked`, the installer built, installed, started
     and removed.
  4. *Publish*, only if all of that passed, as the pre-release `webkit-own-<revision>`: the very
     archive that was tested.
  5. *Propose.* `webkit-build.txt` and the installer's `THIRD-PARTY.txt` with the new revision,
     address and checksum, on a branch `webkit/<revision>`; `windows.yml` started on it; a pull
     request opened. That check downloads the pre-release as every later build will and runs
     the tests of step 3 again, so it is green by itself.

  What is left for a person: look at the pull request, have the build tried on a real PC
  (GitHub's machines cannot see whether a page is painted), and merge. About two hours of
  GitHub's time and a few minutes of somebody's.
- **When it fails**, the run opens an issue, "Windows: the renewal of WebKit failed", or adds a
  comment to the one still open. It names the commit and the steps that failed, and nothing is
  published. What to do depends on the step:
  - *Ask WebKit's build server.* Its builder or storage did not answer. Run the workflow again.
  - *Get WebKit and apply our patches.* A patch no longer fits. *Configure* or *Build*: it no
    longer compiles. *Test*: the Windows version fails with the new WebKit, most often because
    the C interface moved under `windows/src/webkit.rs`. For all three:
    1. On a branch named `win/webkit-build`, run the command the issue gives,
       `windows/renew-webkit.sh pin <revision> <commit> "<date>"`, and commit the result. That
       moves the revision and leaves the address and checksum of the build before.
    2. Fix, and push. Every push there builds on the branch's kept tree and runs all the tests,
       and publishes nothing. Repeat until it is green.
    3. Merge the branch into master, then run "WebKit for Windows, our build" by hand on
       master. It builds, tests, publishes `webkit-own-<revision>` and opens the pull request
       with the address and checksum. Between the two merges master names a revision and the
       build of another: do not release from there.
  - *Publish* or *Propose.* The build is good. If only the pull request could not be opened,
    the issue has the link that opens it. Otherwise run the workflow again; it builds on the
    kept tree in minutes.
  - Waiting is an answer too, when the fault looks like WebKit's: next month's run takes a newer
    commit. Not for long: every month skipped is a month of fixes Windows users lack.
- **Who can publish.** A run of these workflows on master, and nothing else they do: on any
  other branch the name `webkit-own` is never used, and the commit to build cannot be typed in,
  only found by `renew-webkit.sh newest` or read from `webkit-build.txt`. A master run goes on
  only from a kept tree that a master run made. That is all a workflow can promise. Whoever has
  write access to the repository can make a release by hand, or push a branch with a workflow
  of their own, and no file here can stop that. What decides which WebKit is shipped is
  `webkit-build.txt` on master, with its checksum, and master changes only through a pull
  request the owner approves. So the check that counts is the owner's, before merging: that the
  pull request's run is one of master (`docs/RELEASING.md`).
- **To try a change to these workflows**, run "WebKit for Windows" by hand on the branch with
  the change. That is a rehearsal: every step, under the names `webkit-trial-<revision>-<run>`
  and `webkit-trial/<revision>-<run>`, with no pull request, and with the text of the issue in
  the run's summary and no issue. Delete what it leaves.
- **What breaks between commits:**
  - The C interface. It is not stable: callback tables gain and lose slots
    (`windows/src/webkit.rs` must match the headers slot by slot). Diff
    `Source/WebKit/UIProcess/API/C` between the two commits every time.
  - Our patches, when the code under them moves. Small additive patches break least; a sandbox or
    a media backend will need attention almost every month until it is upstream.
  - The build recipe: the versions in `vcpkg-configuration.json` (a change there rebuilds every
    library), and the LLVM version WebKit expects.
  - GitHub's machines. The build runs on the image `windows-2022` because it has Visual Studio
    2022 beside LLVM 20, as WebKit's own builder has. `windows-2025` has the same LLVM beside
    Visual Studio 2026, whose C++ library refuses any Clang older than 22. When `windows-2022`
    goes, the build needs an image whose LLVM and Visual Studio fit each other and WebKit.
  - Options nobody upstream builds on Windows, content extensions first. A change that breaks
    them on Windows will not be noticed upstream. Offering our fixes upstream, and asking for the
    option to be on by default for Windows, is the lasting cure.
- **The cost, plainly:** minutes in a month where nothing breaks, half a day to two days in one
  where something does, for as long as there is a Windows version. More while large patches are
  ours alone.

## What the owner has to do

1. **Decide about video.** Our own build does not make YouTube play by itself. Recommended:
   - build now for ad blocking, the C functions and the sandbox; and
   - make video the next project, through GStreamer ("Video through GStreamer": 6 to 10 weeks,
     about 10 MB more in the installer), not through a new Media Foundation backend (3 to 6 months).
   Route 3's one-hour test on a Windows PC is still worth doing first: it costs nothing.
2. **Nothing for the build.** It runs on GitHub's machines (section 3): no tools to install, no
   licence of Microsoft's to accept, no computer to leave on.
3. **Merge the monthly pull request**, "Windows: WebKit <revision>@main", after a look at it and
   a try on a real PC (section 6). It is opened by itself (Settings > Actions > General > "Allow
   GitHub Actions to create and approve pull requests" is on), and as for every pull request into
   master only the owner's approval counts (`.github/CODEOWNERS`). When an issue says the
   renewal failed, somebody has to fix it. To publish a build outside the monthly round, after a
   change to our patches: Actions > "WebKit for Windows, our build" > Run workflow, on master.
4. **Know what the archive carries of Microsoft's:** the C++ runtime (`vcruntime140.dll`,
   `msvcp140.dll` and their relatives), as the official archive does, now taken from the
   redistributable folder of the Visual Studio on GitHub's machine. Microsoft allows these files
   to be shipped with a program; the installer already ships three of them.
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
