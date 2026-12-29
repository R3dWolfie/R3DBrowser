# R3DBrowser on macOS and Windows

Researched on 17 December 2026: what it would take, what it would cost, and what the owner has to
decide. Where a fact could not be confirmed it says so. Since then an early Windows preview has been
built, in `windows/`, on our own build of WebKit, which runs pages in a sandbox
([WINDOWS-WEBKIT.md](WINDOWS-WEBKIT.md), section 4). Each release carries its installer, built on GitHub
(docs/RELEASING.md), and after 0.2.0 it updates itself. Nothing for macOS is built.

## Summary

| | Engine | Verdict |
|---|---|---|
| Linux | WebKitGTK 6.0 | Shipping. |
| macOS | System WebKit (`WKWebView`) with a native shell | Worth doing. Same engine family, same ad-blocker format, and real extensions through `WKWebExtension`. Needs a new interface and US$99 a year. |
| Windows | None that is both safe and not Chromium | Do not ship yet. Spend one week finding out whether the WebKit Windows port can carry it, then decide. |

## macOS

### Engine and shell

GTK is not the way. Homebrew's `webkitgtk` is Linux-only, MacPorts carries a build that is not an
upstream-supported target, and WebKit upstream has only a tracker bug for building the GTK port
on macOS ([Homebrew](https://formulae.brew.sh/formula/webkitgtk),
[MacPorts](https://ports.macports.org/port/webkit2-gtk/),
[WebKit bug 126492](https://bugs.webkit.org/show_bug.cgi?id=126492)). It would also look foreign
and use more memory than the WebKit that macOS already has loaded.

The system `WKWebView` is the right engine: it is already on every Mac, Apple updates it with the
system, it is sandboxed, and it costs no download. The shell around it (window, tabs, address bar,
menus, settings) has to be written new in AppKit; none of the GTK interface carries over.

Two ways to write that shell:

- **Rust with `objc2`.** `objc2-web-kit` 0.3.2 has bindings for `WKContentRuleList`,
  `WKContentRuleListStore` and the whole `WKWebExtension` family
  ([source](https://docs.rs/crate/objc2-web-kit/0.3.2/source/src/generated/)). Everything stays in
  one language and the portable modules are used directly. AppKit through bindings is verbose, and
  there are few examples to copy from. `wry`, Tauri's web view layer, shows that Rust on
  `WKWebView` works in production ([crates.io](https://crates.io/crates/wry)).
- **Swift, linking the Rust core as a static library.** AppKit code is shorter and every Apple
  example applies. The price is a C interface between the two halves to maintain. This route was
  not researched in depth.

Recommendation: Rust with `objc2`, so one person can keep both platforms moving. Revisit if the
AppKit code turns out to be the bulk of the work.

### Ad blocking

`WKContentRuleList` takes the same JSON as Safari content blockers
([Apple](https://developer.apple.com/documentation/webkit/wkcontentrulelist)), which is what
`convert` in `src/blocker.rs` already produces. The limit is the same 150,000 rules per list
([WebKit source](https://github.com/WebKit/WebKit/blob/main/Source/WebCore/contentextensions/ContentExtensionParser.cpp)),
so the chunking carries over unchanged. `WKContentRuleListStore` compiles and stores lists by
name, as `UserContentFilterStore` does on Linux
([Apple](https://developer.apple.com/documentation/webkit/wkcontentruleliststore)).
One open report says some lists that used to compile fail on iOS 26, cause unknown
([bug 296191](https://bugs.webkit.org/show_bug.cgi?id=296191)); test our lists early.

### Extensions

This is the reason to do macOS. `WKWebExtension`, `WKWebExtensionContext` and
`WKWebExtensionController` are public from macOS 15.4, and exist for "integrating web extensions
into WebKit-based browsers"
([Apple](https://developer.apple.com/documentation/webkit/wkwebextension),
[WebKit blog](https://webkit.org/blog/16574/webkit-features-in-safari-18-4/)).
An extension is loaded from a folder or a ZIP file, so an unpacked Chrome or Firefox extension can
be pointed at directly. Whether a given extension then works depends on which APIs it uses.

What the browser must supply: its tabs and windows as `WKWebExtensionTab` and
`WKWebExtensionWindow`, permission prompts, and a call for every tab or window opened, closed or
activated ([Apple](https://developer.apple.com/documentation/webkit/wkwebextensioncontext)).
Permissions in a manifest are not granted automatically.

Limits to expect:

- Apple publishes no list of supported APIs. Files for about twenty exist in WebKit's source
  (tabs, storage, scripting, declarativeNetRequest, webRequest, cookies and others), which does
  not prove each is complete
  ([source](https://github.com/WebKit/WebKit/tree/main/Source/WebKit/WebProcess/Extensions/Interfaces)).
- Whether blocking `webRequest` works, which uBlock Origin needs, is unconfirmed. Assume ad
  blocking stays with our own filter lists.
- Apple gave no timeline at WWDC 2026 for closing the gap with Chrome and Firefox
  ([session](https://developer.apple.com/videos/play/wwdc2026/8015/)).
- The same code exists for other WebKit ports but is switched off by default there
  (`ENABLE_WK_WEB_EXTENSIONS`), which is why Linux has no extensions yet.

### Signing, notarisation and cost

- The Apple Developer Program is **US$99 a year**; individuals get no waiver
  ([Apple](https://developer.apple.com/support/compare-memberships)). Notarisation is included.
- A release needs a Developer ID certificate, the hardened runtime and a secure timestamp, then
  notarisation
  ([Apple](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution)).
- Without it, since macOS 15 the user cannot Control-click past Gatekeeper; they must find
  "Open Anyway" in System Settings ([Apple](https://developer.apple.com/news/?id=saqachfa)).
  Homebrew disabled casks that fail Gatekeeper on 1 September 2026
  ([Homebrew](https://brew.sh/2026/06/11/homebrew-6.0.0/)). In practice an unsigned Mac browser
  cannot be installed painlessly, so the fee is not optional.
- GitHub's macOS runners can sign and notarise. The certificate goes in as secrets
  (`BUILD_CERTIFICATE_BASE64`, `P12_PASSWORD`, `KEYCHAIN_PASSWORD`)
  ([GitHub](https://docs.github.com/en/actions/how-tos/deploy/deploy-to-third-party-platforms/sign-xcode-applications)).
  The exact `notarytool` credentials were not confirmed.

### Updates

Sparkle 2 (2.11.0, December 2026) is the standard. It checks an appcast feed over HTTPS and
verifies each update with an EdDSA key whose public half is in the app's `Info.plist`
([Sparkle](https://sparkle-project.org/documentation/)). The feed and downloads can sit on GitHub
Releases. Sparkle's key format is its own
([discussion](https://github.com/sparkle-project/Sparkle/discussions/2467)), so macOS would have a
second signing key beside the minisign one used on Linux. `src/update.rs` is not used on macOS.

### Default browser

`NSWorkspace.setDefaultApplication(at:toOpenURLsWithScheme:)` for `http` and `https`, macOS 12 and
later ([Apple](https://developer.apple.com/documentation/appkit/nsworkspace/setdefaultapplication(at:toopenurlswithscheme:completion:))).
The `Info.plist` keys and the wording of the system's confirmation were not confirmed.

### Cost

Roughly six to ten weeks to a usable first version: a week for the core split below, three to
five for the shell, one or two for extensions, one for signing, Sparkle and CI. It cannot be
tested on this Linux machine at all; it needs a Mac, or patience with CI.

## Windows

Windows has no system WebKit. Every option was checked against "no Chromium, least RAM, fast".

| Option | Not Chromium | Sandbox on Windows | Security updates | Sites work | Our ad blocker |
|---|---|---|---|---|---|
| WebKit Windows port | yes | **no** | none; build it yourself | most, with gaps in media | only if a switched-off feature builds |
| Playwright's WebKit | yes | **no** | monthly, for testing | same engine | same |
| WebView2 | **no** | yes | automatic | all | needs different code |
| Servo | yes | **no** | best effort | many break | needs different code |
| Gecko | yes | yes | Mozilla's | all | extensions |

**WebKit Windows port** (once called WinCairo). Alive: it is built on every WebKit commit, and
recent work comes from an independent maintainer, Apple engineers and Microsoft's Playwright team
([builder](https://build.webkit.org/#/builders/1192),
[docs](https://docs.webkit.org/Ports/WindowsPort.html)). It can be embedded through a C interface
(`WKView`), which is still being changed without notice. The problems:

- **No sandbox.** Page processes are started with a plain `CreateProcess`
  ([source](https://github.com/WebKit/WebKit/blob/main/Source/WebKit/UIProcess/Launcher/win/ProcessLauncherWin.cpp)).
  A bug in the engine is a bug with the user's full rights.
- **No releases and no security process.** You pick a commit, build it (hours), and ship every
  security fix yourself, for as long as the browser exists.
- **Switched off by default**: Media Source (most video sites, YouTube included, depend on it),
  Web Audio, WebRTC (video calls), DRM video, WebGPU, and content extensions, the engine behind
  our ad blocker
  ([options](https://github.com/WebKit/WebKit/blob/main/Source/cmake/OptionsWin.cmake),
  [features](https://github.com/WebKit/WebKit/blob/main/Source/cmake/WebKitFeatures.cmake)).
  Whether these build and work on Windows when switched on is unconfirmed.
- Media goes through Windows Media Foundation, so it fails on the "N" editions of Windows.

**Playwright's WebKit builds.** The same port with Microsoft's testing patches, rebuilt about
monthly ([Playwright](https://playwright.dev/docs/browsers)). Made for automated tests; nothing
was found permitting or supporting its use in a browser for people. Useful as a quick way to try
the port, not as something to ship.

**Microsoft WebView2.** It is Edge, which is Chromium
([Microsoft](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/distribution)).
The owner has refused it, and it is listed only because it is the one option that is preinstalled
on Windows 11, sandboxed, and updated without us doing anything. Memory use is Chromium's.

**Servo.** Monthly releases (0.9.0 on 11 December 2026), a real embedding interface in Rust, and
a long-term-support line with security fixes on a best-effort basis
([releases](https://github.com/servo/servo/releases),
[LTS](https://book.servo.org/embedding/lts-release.html)). Not ready for daily browsing: Google
Docs loads only with experimental features on, web-platform-test coverage was about 62% weighted
in February 2026, there are no extensions, and accessibility is behind flags
([0.9.0 notes](https://servo.org/blog/2026/12/11/servo-0.9.0-release/)). On Windows its sandbox
is explicitly unsupported
([source](https://github.com/servo/servo/blob/main/components/constellation/sandboxing.rs)), and
the project says it comes with "no specific guarantees, including security guarantees". Its own
figure for memory on Speedometer is about 1 GB, which is not light. It has no content-blocker
format, so blocking would run the `adblock` engine in our process instead.

**Gecko.** It cannot be embedded on the desktop; GeckoView is for Android only
([Mozilla](https://firefox-source-docs.mozilla.org/mobile/android/geckoview/index.html)). The
only way to use it is to fork all of Firefox, as LibreWolf and Zen do. That is a different
product: none of R3DBrowser's code would be in it, and it would not be light.

Also checked: Ladybird has no Windows build and plans none before its 2028 stable release
([FAQ](https://github.com/LadybirdBrowser/ladybird/blob/master/Documentation/FAQ.md)); MSYS2 has
no WebKitGTK package. The Linux build may well run under WSLg on Windows 11, which runs Linux
graphical programs ([Microsoft](https://learn.microsoft.com/en-us/windows/wsl/tutorials/gui-apps));
nobody was found to have tried, and it requires the user to install WSL, so it is a workaround for
enthusiasts and not a Windows version.

### Correction, later on 17 December 2026

The owner has since asked for a Windows version, without Chromium. That means the WebKit Windows
port, and a closer look made it more practical than the section above says. Everything here was
read from the official build and WebKit's source. **Nothing has been run yet.**

- **No need to build WebKit to begin with.** Its builders publish a ready build of every commit
  (the "Archive" link of a green build on the
  [builder](https://build.webkit.org/#/builders/1192)). The files the browser would need are about
  360 MB unpacked, before leaving out WebKit's own test programs.
- **When our own build is needed, it can be made on Linux.** Cross-compiling was added in March 2026
  ([bug 282276](https://bugs.webkit.org/show_bug.cgi?id=282276)).
- **The interface could be kept.** GTK 4 and libadwaita run on Windows, and `WKViewCreate` gives a
  plain child window that can be placed inside a GTK window. Then only the layer that talks to
  WebKitGTK has to be rewritten, not the whole shell. Whether pop-ups and panels draw correctly above
  that child window has to be tried.
- **Ad blocking has two ways in.** Content filter functions exist, but do nothing in the official
  build because content extensions are off. Code loaded into the page process
  (`WKBundlePageSetResourceLoadClient`) sees each request before it is sent, so the `adblock` engine
  could decide there instead.
- **Missing from the C interface:** reading and adding single cookies (needed by the importer),
  custom URL schemes (needed by extensions), page snapshots, and user scripts in their own script
  world outside the page process. These need small additions to WebKit, and so our own build.
- **Still true:** no sandbox, and no Media Source in the official build. Without Media Source most
  streaming sites are limited or do not play.


### What running it showed, 17 December 2026

A preview now exists in `windows/`, tried on Windows 10 with build 330696.

- **It works:** GTK 4 and libadwaita with WebKit's window placed inside, tabs, downloads, page dialogs,
  find, zoom, developer tools. Wikipedia, GitHub and iana.org were drawn correctly. The installer is
  about 61 MB and needs no administrator.
- **YouTube's site loads, its videos do not play.** There is no Media Source in this build.
- **Nothing GTK draws shows above the page.** Bars have to push the page down, and dialogs have to be
  windows. Menus are windows already and work.
- **The window of a hidden page stays black when shown again** until WebKit is told to repaint.
- **`WKPageClose` leaves its window behind**, and the next key press in it crashes. Destroy the window.
- **The callback tables have fields named "unused".** Missing one makes WebKit call the wrong function.
- **Pop-ups are allowed unless switched off** in the preferences.
- **Still missing:** everything in the list above, the sandbox, updates, and the other features of the
  Linux version.

Order of work: open real sites from a small Rust program on a real Windows machine; check video;
then GTK with an embedded page; then port the browser feature by feature.

### Recommendation

This was the advice before the decision above; its warnings about the sandbox still stand.

**Do not ship a Windows version now.** In December 2026 no engine is at once not Chromium, safe
to browse the open web with, and able to run today's sites.

The only route that keeps the constraint and reuses our work is the **WebKit Windows port**:
same engine family as Linux and macOS, and the same filter format if content extensions can be
switched on. Before committing to it, spend **one week** on a throwaway experiment that answers
three questions:

1. Does it build with content extensions and Media Source switched on, and does YouTube play?
2. Can a Rust program open a `WKView` window, load a page and apply a compiled filter list?
3. How long does a build take on a GitHub Windows runner, and so what does a monthly security
   rebuild cost?

If all three come out well, a preview is another six to ten weeks (new Win32 shell, installer,
updater), then a day or two every month, for good, to rebuild WebKit for security fixes. Even
then it has no sandbox, and should be labelled a preview until that changes.

The risks are plain: the port's C interface can change under us, its few maintainers can move
on, and shipping a browser without a sandbox puts users at more risk than any mainstream browser
does.

Windows signing, when it comes to that: Microsoft's Artifact Signing is US$9.99 a month but takes
individuals only from the United States and Canada
([Microsoft](https://learn.microsoft.com/en-us/azure/artifact-signing/quickstart)); SignPath
Foundation signs open-source projects for free under its own name
([terms](https://signpath.org/terms)); no certificate gives instant SmartScreen trust any more
([Microsoft](https://learn.microsoft.com/windows/apps/package-and-deploy/smartscreen-reputation)).
WinSparkle or Velopack would do updates.

### What the owner must decide

1. **macOS**: go ahead, and pay Apple US$99 a year? Without the fee it is not worth building.
2. **Windows**, one of:
   - **Wait** (recommended). Run the one-week experiment, and look at Servo and the WebKit port
     again in mid-2027.
   - **Preview on the WebKit port**, accepting no sandbox and a monthly rebuild.
   - **Allow Chromium on Windows only**, through WebView2. The one way to a safe, complete
     Windows browser this year, and against the project's first rule.

Decided on 17 December 2026: the WebKit port, see the correction above.

## What is shared

Since 22 December 2026 the code both versions use is in two crates, and each version has one copy
of it. `core/` knows neither GTK nor WebKit; it uses GLib for its main loop and for reading
addresses, which a shell without GLib would have to replace. `widgets/` is GTK without WebKit, so
it serves Linux and Windows and not a macOS shell in AppKit. Neither decides where the profile is:
`Store::open`, `Places::new` and `Settings::load` are given paths by the shell.

| Shared now | In | Used by Windows |
|---|---|---|
| Settings and the theme (`settings.rs`, `style.css`) | `core` | yes |
| The SQLite store: history, bookmarks, exceptions, archived tabs (`store.rs`) | `core` | history and bookmarks |
| History search and ranking, completion, most used sites (`history.rs`) | `core` | yes |
| Address parsing and download names (`address.rs`) | `core` | yes |
| Filter lists: which there are, when they are old, and their conversion to content blockers (`filters.rs`, feature `filters`) | `core` | yes, but for the hiding rules of single sites: its WebKit has no style sheets to add to a page |
| The address bar and its list (`urlbar.rs`); a window is its `Host` | `widgets` | yes |
| The letter for a site without an icon (`icons.rs`) | `widgets` | yes |

The root is a Cargo workspace of the Linux browser, `core` and `widgets`. `windows/` stays a
project of its own with its own `Cargo.lock`, as `server/` is, and takes the two crates by path:
its dependencies differ too much (no WebKitGTK, SQLite compiled in) to share one lock file, and
the release checks read its version from its own files.

Still to share, each when a second shell needs it:

| Module | Portable today | In the way |
|---|---|---|
| `update.rs`: versions, signature check | Linux only by design | macOS uses Sparkle |
| `import.rs` | mostly | profile paths are Linux's; cookie and password decryption differs per system (Keychain on macOS, DPAPI on Windows); uses GLib for D-Bus. Put the keyring lookups behind one small trait and move the rest to `core`. Firefox's logins are in `core/src/firefox.rs`; Windows reads those of Chromium's relatives itself (`windows/src/import.rs`) |
| `passwords.rs` | shared: `core/src/logins.rs` | where they are kept: libsecret on Linux, a file locked with DPAPI on Windows (`windows/src/passwords.rs`); macOS needs the Keychain |
| `actions.rs` | the table's shape | each entry calls the GTK `Browser`. Split into names, labels and default keys (shared) and the functions they run (per shell); Windows has a short table of its own until then |
| `history_view.rs`, `newtab.rs`, `favicons.rs` | the widgets | they take the Linux `Browser` and WebKit's icon database; give them a `Host` as the address bar has |
| `browser.rs`, `dialogs.rs`, `app.rs` | no | GTK and WebKitGTK throughout |

On Windows the address bar's list is a window of its own (a popover that never takes the
keyboard), because nothing GTK draws shows above the page there and pushing the page down would
lay it out again at every keystroke.

No macOS shell was written. It could not have been run or even compiled here, and untested
interface code is worth less than this document.
