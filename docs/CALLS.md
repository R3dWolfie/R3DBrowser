# Calls in Web Pages

WebRTC is what web pages make calls with. The setting is under Settings > Privacy and has three choices: off
completely, only on call sites, everywhere. It is off.

## Who finds it

A page with WebRTC learns this computer's addresses without asking. Seen on 29 December 2026 with Arch's
WebKitGTK 2.54.6: those of the home network, of ZeroTier and of a VPN, in an ordinary page. So "only on call
sites" gives it to the sites in `core/src/calls.rs`, those the user allows under the lock, and those that may
use the camera or microphone. Everyone else finds nothing: `src/calls.rs` switches it off in WebKit for the
tab, and a script holds behind that. A script alone would not do: WebKit runs none in an empty frame that a
page has just made.

## Why it is off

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
