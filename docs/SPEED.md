# Speed

How fast R3DBrowser is beside Firefox and Chromium, how that is measured, what R3DBrowser's own
features cost, and what is left to decide. Measured on 18 December 2026 with WebKitGTK 2.54.4,
Firefox 162 and Chromium 159 on a computer with 20 processor threads.

## Version 0.4.0

What browser.r3dwolfie.com shows, measured on 31 December 2026 with WebKitGTK 2.54.4, Firefox 162.0 and
Chromium 159.0.8154.58 on the computer below. The browsers took turns. R3DBrowser is the released file, as
installed. Middle value, with the lowest and highest; the best in each row is bold.

On the graphics card (`scripts/bench-speed.sh -g`), three runs, for Speedometer all runs of that night: 11 of
R3DBrowser and Firefox, 8 of Chromium. Chromium did not start within two minutes in one of its three runs of the
start test, so its two starts are of two runs.

| | R3DBrowser | Chromium | Firefox |
|---|---|---|---|
| Speedometer 3.1 | 24.3 (23.9 to 24.9) | 25.9 (25.1 to 27.3) | **27.6** (25.6 to 32.5) |
| JetStream 2.2 | 414 (412 to 416) | **440** (435 to 442) | 304 (303 to 307) |
| Cold start, ms | **306** (284 to 309) | 317 (314 to 319) | 644 (629 to 645) |
| Warm start, ms | **76** (68 to 84) | 119 (100 to 137) | 98 (97 to 112) |

Pages on the graphics card (`scripts/bench-speed.sh -g pages`), five runs, ms:

| | R3DBrowser | Chromium | Firefox |
|---|---|---|---|
| Wikipedia, first visit, first seen | **484** (463 to 511) | 504 (500 to 524) | 520 (508 to 547) |
| GitHub, first visit, first seen | 636 (588 to 1038) | **440** (436 to 880) | 560 (482 to 628) |
| ArchWiki, first visit, first seen | 594 (537 to 734) | **536** (524 to 624) | 575 (528 to 628) |
| Wikipedia, first visit, all of it | 1364 (1328 to 1405) | **676** (673 to 758) | 757 (737 to 778) |
| GitHub, first visit, all of it | 989 (894 to 1813) | **662** (649 to 2034) | 843 (801 to 1001) |
| ArchWiki, first visit, all of it | 840 (775 to 974) | **672** (618 to 788) | 802 (734 to 864) |
| Wikipedia again, first seen | **155** (145 to 157) | 172 (170 to 188) | 163 (154 to 169) |
| GitHub again, first seen | **85** (72 to 113) | 148 (144 to 158) | 208 (58 to 241) |
| ArchWiki again, first seen | 191 (158 to 202) | **86** (0 to 166) | 136 (132 to 140) |
| Wikipedia again, all of it | **163** (155 to 166) | 180 (171 to 185) | 184 (180 to 190) |
| GitHub again, all of it | 269 (232 to 279) | **173** (168 to 178) | 260 (216 to 290) |
| ArchWiki again, all of it | 221 (199 to 231) | 177 (168 to 183) | **148** (132 to 154) |

On a first visit WebKit has the last small pictures late, Wikipedia's most of all: it fetches those out of sight two at
a time while a script is still awaited. Without that (`ResourceLoadScheduling` off) all of the article is there after
980 ms and not 1320, but on a slow line a page is first seen after 1.85 s and not 0.9, so it stays.

Memory on the graphics card (`scripts/bench-memory.sh -g`), MB, with what the card borrows from the computer:

| | R3DBrowser | Chromium | Firefox |
|---|---|---|---|
| New tab, second start | **165** (134 to 171) | 510 (506 to 518) | 860 (843 to 868) |
| Wikipedia article | **363** (345 to 388) | 508 (508 to 517) | 849 (839 to 854) |
| GitHub repository | **458** (455 to 483) | 567 (557 to 578) | 948 (920 to 962) |
| YouTube | 781 (749 to 834) | **773** (771 to 773) | 1061 (1052 to 1087) |
| Claude sign-in | 838 (745 to 849) | **675** (660 to 677) | 1112 (1112 to 1155) |
| Five tabs of GitHub | **831** (807 to 857) | 856 (850 to 863) | 1313 (1308 to 1341) |
| Ten tabs of five sites | **596** (592 to 603) | 1087 (1087 to 1089) | 1712 (1707 to 1760) |
| ...70 seconds later | **560** (537 to 569) | 1040 (1036 to 1051) | 1700 (1690 to 1752) |

The memory of the card itself. A graphics card without its own takes this from the computer, too:

| | R3DBrowser | Chromium | Firefox |
|---|---|---|---|
| New tab, second start | **52** (52 to 52) | 77 (75 to 85) | 178 (178 to 178) |
| Wikipedia article | 285 (283 to 288) | **96** (87 to 96) | 196 (194 to 196) |
| GitHub repository | 176 (176 to 179) | **91** (91 to 95) | 228 (228 to 230) |
| YouTube | 207 (203 to 207) | **85** (83 to 91) | 216 (214 to 216) |
| Claude sign-in | 340 (254 to 340) | **101** (99 to 111) | 358 (356 to 374) |
| Five tabs of GitHub | 401 (397 to 401) | **156** (149 to 158) | 222 (222 to 224) |
| Ten tabs of five sites | 635 (630 to 638) | **158** (158 to 162) | 333 (331 to 335) |
| ...70 seconds later | 627 (622 to 630) | **152** (150 to 154) | 333 (331 to 335) |

Of the 285 MB of the Wikipedia article 127 are the dark page, which is a filter over all of it.

In software (`scripts/bench-memory.sh`) WebKit keeps what it has drawn in the memory of the page's process, Chromium
in one process for all pages, so this says more about computers without a graphics card, MB:

| | R3DBrowser | Chromium | Firefox |
|---|---|---|---|
| New tab, second start | **204** (179 to 207) | 513 (512 to 519) | 840 (777 to 874) |
| Wikipedia article | 607 (558 to 611) | **519** (518 to 525) | 871 (840 to 910) |
| GitHub repository | 647 (604 to 661) | **568** (552 to 575) | 936 (934 to 952) |
| YouTube | 994 (919 to 1001) | **759** (746 to 779) | 1082 (1051 to 1105) |
| Claude sign-in | 1205 (1171 to 1259) | **676** (674 to 677) | 1267 (1261 to 1278) |
| Five tabs of GitHub | 1237 (1203 to 1255) | **880** (872 to 890) | 1342 (1299 to 1363) |
| Ten tabs of five sites | **804** (786 to 812) | 1132 (1128 to 1143) | 1830 (1810 to 1862) |
| ...70 seconds later | **607** (605 to 607) | 1075 (1051 to 1084) | 1805 (1781 to 1867) |

On Windows 11 in a virtual machine on the same computer, with 6 of its 20 threads and no graphics card, three runs:

| | R3DBrowser | Firefox |
|---|---|---|
| Speedometer 3.1 | 22.7 (22.1 to 24.5) | **23.6** (22.8 to 23.7) |
| JetStream 2.2 | **383** (378 to 385) | 261 (257 to 263) |
| Cold start, ms | **564** (528 to 583) | 617 (609 to 619) |

There, a page left open that moves a little (Wikipedia has a dot that pulses) keeps two cores busy, where Edge takes
one hundredth of one: without a graphics card the whole window is drawn again for each step. That is to be fixed.

No other WebKit browser may run while memory is measured: it shares the libraries, and what is shared is split
between them. An R3DBrowser left open had made ours look about 10% smaller, here and in earlier figures.

The rest of this page is about 0.1 and 0.2.

## How It Is Measured

`scripts/bench-speed.sh` runs four tests in each browser, the browsers taking turns, three times
each, and prints the median with the lowest and highest.

| Test | What it is |
|---|---|
| `speedometer` | Speedometer 3.1, ten iterations: its score, and the ± it gives it |
| `jetstream` | JetStream 2.2: its score |
| `startup` | ms from starting the program to a small local page drawn, with no browser running (cold), and for a link opened in the browser that is running (warm). Median of five |
| `pages` | ms until `load` has ended on en.wikipedia.org/wiki/Rust, github.com/WebKit/WebKit and wiki.archlinux.org/title/Firefox: the first visit, and the median of the four after it |

- The benchmarks are the official ones, unchanged, from fixed commits that the script checks by
  SHA-256: WebKit/Speedometer `1386415b` (branch `release/3.1`) and WebKit/JetStream `332d8ee1`
  (branch `JetStream2.2`). A small server on this computer serves them.
- The page says when it is done: the server adds a few lines to the benchmark's first page that
  send the score back, the same lines for every browser. The local page of the start test
  reports its first paint the same way. Nothing reaches into a browser for these.
- Real pages cannot report, so their load time is read out: from Firefox through Marionette,
  from Chromium through chromedriver, from R3DBrowser through its test
  `browser::bench::real_pages_load`. All three are asked the same thing, the end of the load
  event as the page counts it.
- Every browser runs in `scripts/headless.sh`: a virtual display, no graphics card, a home and a
  profile of its own that has been started once before, so that no first start is measured and
  R3DBrowser has its ad filters. R3DBrowser runs as it is installed, with everything on: ad
  blocker, cookie pop-ups, fingerprinting protection, dark pages.

### What the Numbers Leave Out

Without a graphics card every browser draws in software, and they do not do that alike. Firefox
and Chromium then put their pictures together on the processor. WebKitGTK keeps using OpenGL,
which Mesa then works out on the processor too (llvmpipe), and that is slow: during five
iterations of Speedometer, before the changes below, R3DBrowser's page process used 101 seconds
of processor time in 28 seconds.
Speedometer times each step in two parts, the script's work and the drawing after it, and the
difference is all in the second:

| Speedometer, sum over all steps | R3DBrowser | Firefox | Chromium |
|---|---|---|---|
| Script and layout ("sync"), ms | 785 | 670 | 659 |
| Until drawn ("async"), ms | 679 | 217 | 413 |

So read the table below like this:

- **All numbers are lower than on a real desktop**, for every browser.
- **JetStream and the "sync" row** hardly depend on drawing, and carry over. The starts and
  page loads depend on it a little.
- **The Speedometer score** is held down for R3DBrowser by drawing in software more than for the
  other two. On a computer with a graphics card it will stand closer to them than here. How
  close can only be measured there: open browserbench.org/Speedometer3.1 in both browsers.
- WebKit's own test browser (MiniBrowser), which has no features at all, scored 22 to 23 on an
  evening when R3DBrowser with dark pages off scored 20. That is what WebKitGTK can do in this
  setting; what R3DBrowser adds to every page (ad blocker, cookie watch, protection) is the rest.

## Results

Median of three runs, with the lowest and highest. Higher is better for the two scores, lower
for the times.

| | R3DBrowser | Firefox 162 | Chromium 159 |
|---|---|---|---|
| Speedometer 3.1 | **18.1** (17.6 to 18.3) | 28.4 (27.6 to 28.9) | 24.1 (22.9 to 24.2) |
| ...the ± Speedometer gives its score | 1.3 | 1.5 | 1.1 |
| JetStream 2.2 | **332** (325 to 341) | 285 (280 to 290) | 399 (393 to 405) |
| Cold start, ms | **327** (325 to 329) | 559 (552 to 562) | 251 (247 to 267) |
| Warm start, ms | **65** (64 to 66) | 60 (60 to 61) | 66 (66 to 67) |
| Wikipedia, first visit, ms | **1161** (1146 to 1278) | 742 (721 to 838) | 761 (669 to 828) |
| Wikipedia, again, ms | **196** (192 to 200) | 180 (134 to 190) | 165 (153 to 203) |
| GitHub, first visit, ms | **1626** (1001 to 2624) | 2276 (1135 to 3373) | 661 (637 to 974) |
| GitHub, again, ms | **239** (229 to 337) | 259 (252 to 260) | 189 (185 to 197) |
| ArchWiki, first visit, ms | **872** (852 to 873) | 841 (772 to 956) | 694 (685 to 756) |
| ArchWiki, again, ms | **178** (170 to 189) | 136 (122 to 138) | 157 (153 to 167) |

First visits go over the network and vary with it, GitHub's most of all.

Dark pages are on in R3DBrowser as it comes, because its theme is dark, and Speedometer's page is
a light one that it turns around. Firefox and Chromium show the page as it is. With dark pages
off, which is the like-for-like comparison of the engines, R3DBrowser scores 18.6.

The longest that R3DBrowser's own main loop was held up while the three pages loaded was
20 ms: nothing it does at a page load takes a frame's time. (Its window is drawn without
OpenGL for that test. With it, software drawing alone holds a frame for up to 240 ms, which is
the test's doing, not the browser's.) Everyday actions, from `browser::bench::everyday_actions_are_fast`
in a debug build: switching tabs 10 to 23 ms, a new tab 18 to 20 ms, a keystroke in the address
bar 15 to 18 ms, with 3 to 200 tabs open.

## On the Graphics Card

Measured on 22 December 2026 with `scripts/bench-speed.sh -g`: R3DBrowser 0.2.0 (as installed,
with dark pages and everything else on) and Firefox 162, each drawing with an AMD Radeon RX 7900
XTX in a KWin of its own on a 1920x1080 screen that is not there, an Intel i7-12700K, the desktop
locked and idle. Median of three runs, with the lowest and highest.

| | R3DBrowser 0.2.0 | Firefox 162 |
|---|---|---|
| Speedometer 3.1 | **24.7** (24.5 to 24.9) | 27.4 (26.8 to 27.5) |
| ...the ± Speedometer gives its score | 1.5 | 1.8 |
| JetStream 2.2 | **401** (400 to 405) | 307 (299 to 308) |
| Cold start, ms | **291** (280 to 293) | 645 (625 to 652) |
| Warm start, ms | **74** (74 to 83) | 107 (101 to 119) |

On the card R3DBrowser comes to 90% of Firefox in Speedometer, against 64% in software: most of
the gap in software was the drawing, as What the Numbers Leave Out says. It is 30% ahead in JetStream and
starts in under half the time. 0.2.0 also no longer has pages clean up as if on 512 MB, which is
worth about 11% of JetStream (see Left for the Owner).

## What Changed, and What It Gained

| | Before | After |
|---|---|---|
| Speedometer 3.1, as installed | 12.5 (12.4 to 12.7) | 18.1 (17.6 to 18.3) |
| Speedometer 3.1, dark pages off | 17.6 (17.5 to 17.7) | 18.6 (18.6 to 18.7) |
| ...its script and layout time, sum, ms | 890 | 785 |
| ...its time until drawn, sum, ms | 1157 | 679 |
| JetStream 2.2 | 336 (335 to 351) | 332 (325 to 341) |
| Cold start, ms | 397 (392 to 426) | 327 (325 to 329) |
| Warm start, ms | 80 (80 to 98) | 65 (64 to 66) |
| Wikipedia, GitHub, ArchWiki again, ms | 320, 227, 197 | 196, 239, 178 |
| A page with eight light frames, dark pages on, MB | 788 | 411 |

1. **Dark pages turn a frame while the picture is put together** (`src/dark.css`). A light page
   is turned dark with a filter on its root, and each of its frames does the same for itself.
   WebKit applied a frame's filter while painting, in a picture of the frame's own, again for
   every change. `will-change: filter` hands it to the compositor, which is where the top page's
   filter was done all along. Speedometer runs in a frame, and nearly all of its gain, from 12.5
   to 18.1, is this. A start is shorter for it too, 381 → 329 ms cold and 80 → 63 ms warm, as
   the page of that test is a light one. A page with eight light frames took 622 MB in its page process before and 246
   after (218 with dark pages off). Two things look different: a frame without a background of
   its own, whose text stayed dark on the dark page, is readable now, and the line around a
   frame takes the page's colours instead of being turned back.
2. **The watch for cookie pop-ups rests while a page is busy** (`src/consent.js`). It had a
   `MutationObserver` on every frame for its first ten seconds, and WebKit makes a record of
   every change for one, read or not. Speedometer's jQuery test, which redraws its list for each
   item, took 245 ms instead of 176; all of Speedometer's script time was 8.6% longer, the score
   4.5% lower. Now a page that is still changing is read whole every half second, with no
   observer, and is followed change by change only once it has as many elements as half a second
   before, and only while it makes fewer than a hundred changes between two looks. The cost in
   Speedometer is gone (14.19 with the watch, 14.16 without it). The test `consent::tests::a_busy_page_is_not_held_up_by_the_watch`
   took 248 ms watched against 131 ms alone before, 106 against 120 after.
3. **The ad filters are read while the window is built** (`src/blocker.rs`). They are 48 MB and
   no tab loads before they are there. Reading began after the window was up and went list by
   list; now it begins with the browser. Measured alone: cold start 390 → 374 ms.

Memory did not rise. `scripts/bench-memory.sh`, before and after, twice each, in MB:

| Scenario | Before | After |
|---|---|---|
| base | 250, 243 | 247, 250 |
| page | 460, 461 | 460, 465 |
| text | 530, 534 | 529, 521 |
| code | 601, 571 | 591, 609 |
| app | 1389, 1420 | 1381, 1375 |

(These were taken before the change to dark pages, which lowers memory where a page has frames
and changes nothing elsewhere.)

## What Each Feature Costs

Speedometer 3.1 with one thing switched off at a time, on an earlier evening, when everything
ran 8% faster than for the table above: compare within this table only. The browser before the
changes scored 13.55 then (13.49 to 13.62 over nine runs), so anything under 1% is noise.

| Switched off | Score | Gain |
|---|---|---|
| Dark pages | 20.1 | 48% (now 3%) |
| Ad blocker, all of it | 14.42 | 6.4% |
| ...only its rules that hide page elements everywhere | 14.21 | 4.8% |
| ...only its rules for requests | 13.70 | 1.1% |
| Cookie pop-ups | 14.16 | 4.5% (now 0) |
| Fingerprinting protection | 13.60 | none |
| Passwords, autofill and passkeys (`page.js`, `passkeys.js`, `feed.js`) | 13.45 | none |
| Spelling | 13.50 | none |
| Developer tools | 13.48 | none |

Fingerprinting protection, which its author measured at 0.35 ms for each document, and the
scripts for passwords and passkeys, which run in the top frame only, cost nothing that
Speedometer can see, alone or together.

## The Start, Step by Step

A cold start with a page, in ms after the program is started (software drawing):

| At | What |
|---|---|
| 0 to 30 | The program is loaded with its libraries |
| 30 to 90 | GTK and libadwaita start |
| 90 to 115 | R3DBrowser's own start: settings, database, session, the window's widgets. 18 ms of it is libadwaita reading its style sheet |
| 115 to 135 | The window is shown |
| 135 to 195 | The first frame is drawn (32 ms); the filters, read since 92 ms, are taken in after it; extensions are looked up |
| 195 to 290 | The page's process starts: sandbox, libraries, WebKit and OpenGL |
| 290 to 315 | The page loads |

R3DBrowser's own code is about 10 ms of this. The rest is the libraries starting, the first
frame, and above all the page's process, which nothing waits for in vain: it is asked for as
soon as the filters are in.

## Checked and Left As It Is

- **The release build** (`Cargo.toml`): full link-time optimisation, one codegen unit, `panic =
  "abort"`, stripped, optimisation level 3. Nothing to gain.
- **WebKit's settings**: the cache model is WebKit's default, "web browser", the fastest; the
  page cache, 2D canvas acceleration and hardware acceleration are on. Of the 539 features WebKit
  lists, none that is switched off by default is both standard and faster.
- **Memory limits for page processes** (`web_context` in `src/app.rs`): no difference in
  Speedometer with or without them.
- **Compiling scripts later** (`JSC_thresholdForJITAfterWarmUp` in `src/footprint.rs`): no
  difference in Speedometer, 0.7% (367 against 365) in JetStream.

## Left for the Owner

Each of these trades speed for memory, or speed for a feature. None is changed.

1. **Dark pages.** After the change they cost Speedometer 3% here (18.1 against 18.6), on a
   page that runs in a frame; before it, 29% (12.5 against 17.6). On a real graphics card a
   filter is cheap, but this was not measured there. If the numbers on the site are to be the engine's, measure with dark pages
   off; if they are to be the product's, with them on, and say so.
2. **`JSC_forceRAMSize`**, which made pages clean up their memory as if the computer had
   512 MB. Without it Speedometer is 3.5% faster (14.04 against 13.56) and JetStream 11% faster
   (405 against 365); the page process running Speedometer peaks at about 1460 MB instead of
   1280. Ordinary pages (`text`, `code`, `app` of `bench-memory.sh`) take the same either way.
   **Decided on 22 December 2026: removed**, for the speed.
3. **Rules that hide page elements on every site**, 13,900 selectors from the filter lists.
   WebKit matches every element of every page against them, which costs Speedometer 4 to 5%.
   Without them the blank boxes where ads were stay visible on some sites. uBlock Origin looks
   up only the selectors a page can match; doing that here is a feature of its own.
4. **The page cache is emptied 15 seconds after a page is left** (`SPARE_PAGE`). Going back
   takes 100 to 160 ms within that time and 700 to 770 ms after it, for a Wikipedia article. Kept
   longer, it holds the memory of another tab.
5. **Tabs of one site share a process**, four to each (`TABS_PER_PROCESS`). They also share its
   one main thread: a tab that loads in the background holds up the one in front on the same
   site. Not measured; a benchmark in one tab cannot show it.
6. **Starting the page's process ahead.** WebKit starts it at the first load, which waits for the
   ad filters. Started as the window is built, through a spare view that the first tab is made a
   relative of, a cold start was 25 ms shorter (6%). It costs a process started for nothing when
   the first tab turns out to be in a container or blank, and was not built.

## Running It

    cargo build --release
    scripts/bench-speed.sh                            # all four tests, all three browsers
    scripts/bench-speed.sh -b target/release/R3DBrowser -b old/R3DBrowser speedometer
    scripts/bench-speed.sh -b target/release/R3DBrowser -s '{"dark_pages":"Off"}' -v speedometer
    scripts/bench-speed.sh -g speedometer jetstream startup   # on the graphics card

The second line compares two builds; the third switches a feature off through `settings.json`
and lists the time of each of Speedometer's tests and steps. A full run takes about an hour.
