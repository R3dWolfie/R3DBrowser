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
| 1. One update for each screen refresh, three frames may wait (0010) | 6.83 % | 15.9 / 32.9 ms | page 127, GPU process 42 | yes |
| 1, the same build again | 7.97 % | 15.9 / 34.9 ms | page 126, GPU process 42 | |
| *From here on the screen is at 60 Hz* | | | | |
| 1, the same build at 60 Hz | 7.97 % | 16.7 / 34.3 ms | page 128, GPU process 39 | |
| 2. Frames stay on the graphics card (0011) | 3.47 % | 16.7 / 24.6 ms | page 27, GPU process 12 | yes |
| 3. Timers fire while a page is busy | 2.19 % | 16.7 / 24.5 ms | page 24, GPU process 12 | no |
| 3, the same build again | 4.25 % | 16.7 / 23.0 ms | page 25, GPU process 12 | |
| *The screen is at 65 Hz again* | | | | |
| 2 and 3, a canvas gets its picture again | 2.03 % | 15.5 / 30.4 ms | page 23, GPU process 10 | |
| 4. Frames go past the page's main thread (0012) | 0.08 % | 15.6 / 25.6 ms | page 21, GPU process 12 | corrected |
| 4, no frame stays behind the sound | 0.00 % | 15.8 / 24.2 ms | page 19, GPU process 10 | yes |
| 4, the same build again | 0.00 % | 15.6 / 24.0 ms | page 16, GPU process 8 | |
| 4, animations and scrolling keep their speed | 1.47 % | 15.8 / 23.6 ms | page 18, GPU process 9 | yes |
| 4, the same build again | 0.00 % | 15.8 / 23.7 ms | page 19, GPU process 8 | |
| 5. Two seconds of frames ready (0013) | 0.00 % | 15.8 / 23.6 ms | page 20, GPU process 9 | yes |
| 5, the same build again | 0.00 % | 15.8 / 23.8 ms | page 18, GPU process 9 | |
| 5, and again | 0.00 % | 15.8 / 23.7 ms | page 16, GPU process 8 | |
| *The screen is at 60 Hz* | | | | |
| 5, the same build at 60 Hz | 0.03 % | 16.7 / 18.5 ms | page 16, GPU process 10 | |
| 5, the same build again | 0.39 % | 16.7 / 18.6 ms | page 17, GPU process 9 | |

**After change 1**: 246 of 3600 frames lost. 147 late on the way to the sink and 29 skipped by the decoder,
as one thread converts and copies for 14.8 ms of each 16.7; 70 overwritten, all in one stretch of 1.28 s in
which no page update started.

The second run lost 287 of 3601: 171 late on the way to the sink, 10 skipped by the decoder and 106
overwritten, with one gap of 0.69 s.

**After change 2**: 125 of 3599 frames lost, all of them overwritten before the page took them; the decoder
skips none and none is late to the sink. The steps from the decoder to the page take about 0.5 ms for a
frame where they took 22.8 (the medians of the steps, added up). What is left is in the page's updates: 266
of them started more than 8 ms late, one 0.82 s late. In 149 of those the main thread ran other work while the update was
due, and 93 of the 99 frames that were overwritten in late updates fell in them. So the thread was not blocked:
the timer that starts the update did not go off. WebKit's main loop on Windows looks at its timers only
once its queue of messages is empty.

**Change 3, taken out again**: WebKit's main loop looked at its timers after every message. On a page made to
keep its queue full, an animation got 121 frames in two seconds instead of 47, but the video gained nothing
that can be told from chance: 2.19 and 4.25 % with it, 3.47 % without. The stalls stayed, 0.4 to 1.0 s long.
It is a fix for another problem and belongs in a change of its own.

**Change 2, corrected**: GitHub's test found that a page could no longer draw a video into a canvas: WebKit's
converter knew frames in memory only. It reads them back from the card now. When the compositor cannot open
the textures, the video goes through memory. A paused frame is the same picture on the card and with that
failure forced, to the last bit; against the way through memory it differs by 1.8 to 4.2 of 255 on average.

**Change 4, first version**: 3 of 3610 frames lost, but after a stall the video stayed up to 0.19 s behind its
sound. Every frame of the stall was drawn after the next, and at 65 Hz the screen makes up for one frame in
0.2 s; at 60 Hz it never would. **Corrected**: the compositor takes in everything that has come before it
draws, and two frames may wait. From the video's clock to the end of the swap a frame takes 4 ms at the median
and 17 to 21 at p99, 45 at most, where it took 39 and 53 with change 2.

**Change 4, animations and scrolling**: drawing for every frame of a video made everything else on the page
wait. A box moved by a script beside the video got 41.5 pictures a second, where it got 61.8 with change 2,
and YouTube scrolled at 17 steps a second instead of 27. The thread that draws was held in each swap, 11 ms at
the median, until the one before was on the screen, and the page's updates stood behind it. It now draws a
moment after the refresh, when that is over, and the page does not wait for the drawing: a swap takes 0.3 ms,
the box gets 61.9 pictures and YouTube scrolls at 23 steps, with every frame of the video shown beside both.
(With change 2, scrolling lost half of the video's frames.)

**Change 5**: the run with 53 lost frames had one stall of 0.78 s. No new frame came from the source for
0.56 s: the page's main thread puts them there, and it was busy. It was so at the same places of every run,
about 31, 42 and 53 seconds in, for 0.5 to 1 s each. Its stack, taken 25 times a second, shows what with: taking
in the next piece of the video from the network process, in many small parts with a piece of shared memory for
each. The source kept 0.1 to 0.2 s of frames ready and the decoder 0.35. The source now keeps 1.5 to 2 s,
still compressed. On a page kept busy for 1.5 s a video lost 15 to 17 of 37 frames and now loses none.
Changing the quality while the video plays costs no more than before: 6.1 s of standing still in 8 changes, and
10.7 before. A paused frame is the same picture as with change 4, to the last bit.

## Where the time goes now

| Step, ms for each frame | Average | p99 | Runs on |
|---|---|---|---|
| Demux | under 0.15 | | processor |
| Decode | 0.46 | 1.53 | graphics card |
| Colour conversion, NV12 to BGRA | 0.20 | 0.77 | graphics card |
| Copies and upload | none | | |
| Hand the texture to the compositor | 0.04 | 0.18 | processor |
| Composite | 1.13 | 3.01 | graphics card |
| Present | 1.12 | 12.24 | waits for the screen when one before it still does |

For what runs on the graphics card this is the time to give it the work. Before a frame is handed on, its
thread waits until the card has drawn it: 0.03 ms at p99. All the work for one frame, from the decoder to the
composite: 1.7 ms at the median, 4.4 to 4.9 at p99, 14.3 at most (1.9, 4.8 and 23.5 at 60 Hz). A frame is on the
screen 2.6 ms from its time in the video at the median, 9.4 at p99.

**On the screen.** The time between two swaps cannot have a p99 under 16.7 ms: that is its average at 60
frames a second. What counts is for how many refreshes a frame stays. At 60 Hz it was one for all 3597 frames of
the first run and for 99.75 % of the second, so the p99 on the screen is one refresh, 16.67 ms. The second run lost
14 frames, 12 of them between 41.5 and 41.9 seconds in, when the next piece of the video comes and the source
was silent for up to 91 ms. At 65 Hz 91.7 % of the frames stayed for one refresh, 8.3 % for two and at most three
frames for longer; a browser without any fault would have 91.7 and 8.3 there.

## Left open

- **A page that stopped answering, once.** With change 4 a page did not answer any more right after a jump at
  the start of a run. It did not come back in thousands of jumps, pauses, changes of quality and fresh starts,
  with that build and the ones after it. A place where the video's thread could wait for a drawing that never
  comes was taken out, but nothing proves that this was the cause.
- **An error of the sound output, twice in 7,600 jumps**, that ends the video with "Failed to write to
  device". The cause is in GStreamer 1.28.8 and its newest code: `gst_wasapi2_rbuf_process_write` in
  `gstwasapi2rbuf.cpp` asks for as much room as its last piece took, not for what is left, when a jump empties
  its queue halfway. It came with change 5 and without it.
- **Network data keeps the page's main thread busy.** Each piece of a video still costs it 0.5 to 1 s, about every
  11 s. The video no longer waits for that, but the rest of the page does.
