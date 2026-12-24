# Video on Windows: before and after

What each change did to a 1080p60 video, measured. The goal: YouTube's 1080p60 test clip plays for
60 seconds with under 1 % of its frames dropped and a p99 frame time under 16.7 ms.

**How it is measured.** `https://www.youtube.com/watch?v=aqz-KE-bpKQ` at 1080p, muted, in a visible
window of 1920x1040, for 60 seconds from second 25. A release build of the browser and of WebKit, on
an i3-10110U (2 cores) with Intel UHD Graphics and a screen of 1920x1080 at **65 Hz**. The times come
from `R3D_FRAME_TIMES` (`windows/webkit-patches/0009-frame-times.patch`).

- **Dropped**: frames of the video whose time came and that were never swapped to the screen. The page's
  own `droppedVideoFrames` says 0 all the time: it counts a frame as shown when it leaves the decoder's
  side.
- **Between frames**: from one new frame's swap to the next one's. At 65 Hz a 60 fps video cannot be
  even: 5 of 65 refreshes repeat a frame, so 7.7 % of the times are 30.8 ms and the rest 15.4 ms,
  however fast the browser is.

## Where the time goes at the start (patches 0001 to 0008)

| Step, ms for each frame | Average | p99 | Runs on |
|---|---|---|---|
| Demux | under 0.15 | | processor |
| Decode, and read back from the graphics card | 8.9 | 15.8 | graphics card, then processor |
| Colour conversion, NV12 to BGRx | 6.1 | 15.2 | processor |
| Copy out of GStreamer | 5.3 | 10.3 | processor |
| Copy into shared memory | 2.2 | 5.1 | processor |
| Page update and commit, main thread | 1.5 | 3.6 | processor |
| Upload | 3.2 | 6.9 | processor to graphics card |
| Composite | 0.8 | 3.0 | graphics card (4.7 when waited for) |
| Present | 2.0 | 11.3 | waits for the screen |

639 of 3599 frames were lost: 506 overwritten before the page took them, 116 late on the way to the
sink, 17 skipped by the decoder.

## Runs

| Change | Dropped | Between frames, median / p99 | Processor, one thread = 100 % | Kept |
|---|---|---|---|---|
| Start: 0001 to 0008 | 17.75 % | 17.1 / 43.1 ms | page 120, GPU process 37 | |
