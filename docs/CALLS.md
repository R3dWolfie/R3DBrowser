# Calls in Web Pages

WebRTC is what web pages make calls with. The setting is under Settings > Privacy and has three choices: off
completely, only on call sites, everywhere. On Windows, where calls work, it is "only on call sites". On Linux
it is off.

## Who finds it

A page with WebRTC learns this computer's addresses without asking. Seen on 29 December 2026 with Arch's
WebKitGTK 2.54.6: those of the home network, of ZeroTier and of a VPN, in an ordinary page. So "only on call
sites" gives it to the sites in `core/src/calls.rs`, those the user allows under the lock, and those that may
use the camera or microphone. Everyone else finds nothing: `src/calls.rs` and `windows/src/calls.rs` switch it
off in WebKit for the tab, and a script holds behind that. A script alone would not do: WebKit runs none in an
empty frame that a page has just made.

A page that has it is told made-up names (`….local`) in place of the addresses at home, until it may use the
camera or microphone. Then it gets the addresses, as in other browsers: without them two computers in one
network would not find each other.

## On Windows

Our own build of WebKit has libwebrtc, which is Google's and which Safari uses as well (patch `0071`, see
`docs/WINDOWS-WEBKIT.md`). WebKit's port for Windows had never been built with it, and much was missing between
the two. What was tried, on 31 December 2026 in a Windows without a graphics card:

- Two ends in one page hear and see each other, with VP8 and VP9 for the picture and Opus, G.722 and G.711 for
  the sound: `a_call_carries_picture_and_sound` compares the far end's sound with a pure tone.
- Two people in a room of LiveKit, which R3DVoice runs on: 640x360 at 28 pictures a second, none lost.
- The microphone's sound has the others' voices, noise and changes in loudness taken out, if the page wants
  `echoCancellation`, which is so unless it says otherwise.
- H.264 is received and not sent. AV1 is neither.

## Why it is off on Linux

Tested on 29 December 2026 with R3DVoice 0.15.11 and LiveKit 1.14.1 on the same computer, two users in our
browser, and WebKit's made-up microphone. Both reached the room and saw each other, and no call came about:

1. WebKitGTK 2.54.6 offers every line of a call with a password of its own and without `BUNDLE`, unless the
   page asks for `bundlePolicy: 'max-bundle'`. LiveKit takes the first password for all of them, and the
   checks fail (`IntegrityFailed`). [WebKit bug 303260](https://bugs.webkit.org/show_bug.cgi?id=303260) is
   the same with Xbox. Set in the constructor and in `setConfiguration`, the checks succeed.
2. Then no path is ever chosen (`nominated: false`), with many networks and with one. With
   `WEBKIT_GST_DISABLE_WEBRTC_NETWORK_SANDBOX=1`, which takes the older ICE library, no check is sent at all.

Two ends in one page do connect, which is what the test `calls_are_found_where_they_are_allowed` shows.

WebKit has removed this code ([bug 318669](https://bugs.webkit.org/show_bug.cgi?id=318669)) and goes on with
libwebrtc, expected in WebKitGTK 2.56 in March 2027. Try again with that, and make "only on call sites" the
default if calls connect. Until then the browser offers to open such sites in another one
(`core/src/elsewhere.rs`).
