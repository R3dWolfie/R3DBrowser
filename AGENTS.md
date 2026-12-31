# Working on R3DBrowser

A fast, light web browser in R3D colours. Rust, GTK 4, libadwaita and WebKitGTK. Never Chromium.
Priorities, in order: pages work, it feels fast, it uses little memory, it looks like one product.

## Layout

| File | Holds |
|---|---|
| `src/app.rs` | `App`: what all windows share (settings, store, ad blocker, WebKit context, session) |
| `src/browser.rs` | `Browser`: one window, its tabs, and the hooks into a page |
| `src/browser/tabs.rs` | The rest of `Browser`: tab commands, groups, the tab menu, tabs in the session file |
| `src/browser/selection.rs` | Several tabs selected at once, with Ctrl+click and Shift+click |
| `src/browser/split.rs` | Split view: two tabs side by side, lifted out of the tab view while either is in front |
| `src/browser/errors.rs` | What a tab shows when a page fails to load or its certificate is not trusted |
| `src/browser/panels.rs` | Panels in a page's corner that wait for an answer: saving a password, a blocked pop-up |
| `src/browser/autofill.rs` | Filling in logins, cards and addresses, and the list under a field. `src/page.js` finds the fields, `src/fill.js` fills them |
| `src/browser/translate.rs` | Offering to translate the page in front, and starting Kagi Translate's extension for it |
| `src/browser/context.rs` | The right-click menu of a page |
| `src/browser/pip.rs` | Picture-in-picture: a tab's view moved into a small window while `pip.css` shows its video alone, which `pip.js` chose. Its end has the script that KWin keeps the window on top with |
| `src/browser/reader.rs` | Reader view: the article in a second view in front of the page. `reader.css` styles it |
| `src/readability/` | Mozilla's Readability 0.6.0, unchanged (Apache-2.0). Runs in a script world of its own |
| `src/browser/screenshot.rs` | Screenshot of a whole page, saved and copied |
| `src/browser/containers.rs` | Containers in a window: opening a tab in one, moving a tab, the line on its tab and the name in the address bar |
| `src/browser/workspaces.rs` | Workspaces in a window: a tab view for each, switching, moving tabs, the switchers and the editor. Its top says how they fit together |
| `src/browser/overview.rs` | The tab overview: libadwaita's grid, given the tabs only while it is open |
| `src/browser/tidy.rs` | Closing duplicate tabs, archiving tabs left alone for long, and the list of archived tabs |
| `src/browser/gestures.rs` | Mouse gestures over a page: following the right button, the trail, and when the right-click menu opens |
| `src/browser/webapp.rs` | A site installed as an app: the offer to install the page in front, and the window an app runs in |
| `src/browser/bench.rs` | Tests that time everyday actions, and the loading of real pages for `scripts/bench-speed.sh` |
| `src/sidebar.rs` | Vertical tabs, and the row of workspaces. Shows what the tab view on screen holds; owns no tabs |
| `src/containers.rs` | Containers: the list, a WebKit session for each one in use, deleting one, and their part of the settings |
| `src/gestures.rs` | Which shape a mouse gesture is and what it does. No GTK widgets here |
| `src/apps.rs` | Installed apps: reading a site's manifest, and the launcher entry and icon an app consists of. No GTK widgets here |
| `src/apps_page.rs` | The Apps page of the settings |
| `src/groups.rs` | The rules of tab groups. No GTK widgets here |
| `src/workspaces.rs` | Workspaces: the list (`workspaces.json`) and their pictures. No GTK widgets here |
| `src/tidy.rs` | Which tabs are duplicates and which are due for the archive, and the clock tabs age by. No GTK widgets here |
| `src/menu.rs` | The main menu, built each time it opens |
| `src/downloads.rs` | Downloads: the shared list, the toolbar button and its panel |
| `src/tasks.rs` | Task manager |
| `src/testing.rs` | Helpers for tests that drive real pages |
| `src/actions.rs` | `ACTIONS`: every command, once. Menus, shortcuts and their settings come from it |
| `src/urlbar.rs` | What the address bar (`widgets/src/urlbar.rs`) asks of a window, answered by `Browser`; what the lock offers for a site; the bar's test in a real window |
| `src/newtab.rs` | The new tab page (`widgets/src/newtab.rs`) as this version has it, and what it offers once at the first start |
| `src/crash.rs` | Crash reports on Linux: panics noted in the profile, crashes read from the journal, the questions, and sending |
| `src/history_view.rs` | The history window |
| `src/favicons.rs` | Site icons for lists, with a letter where WebKit has none |
| `src/summarize.rs` | The address of Kagi's summary of a page, and which pages Kagi can reach. No GTK widgets here |
| `src/browser/summarize.rs` | Summarize with Kagi: the summary beside its page, in a split view or the next tab |
| `src/browser/send.rs` | Sending a tab or link to another device: the commands and menu entries. The QR code of a page |
| `src/translate.rs` | Which language a page is in, from its `lang` and a sample of its text. No GTK widgets here |
| `src/blocker.rs` | Filter lists, downloaded, converted by `core/src/filters.rs`, and compiled to WebKit's own format |
| `src/consent.rs` | Rejecting cookie pop-ups: the rules autoconsent gets for a frame. `src/consent.js` watches a page for a pop-up and only then starts autoconsent |
| `src/autoconsent/` | DuckDuckGo's autoconsent, its rules and how often each was seen at work, unchanged (MPL 2.0). `consent.rs` names the version |
| `src/import.rs` | Reading other browsers' profiles. No GTK widgets here |
| `src/passwords.rs` | Logins, in the system keyring through libsecret |
| `src/passkeys.rs` | Passkeys: the authenticator, its keys in the keyring, and the dialogs. Its top says how a passkey is stored |
| `src/browser/passkeys.rs` | Passkeys for pages: what `src/passkeys.js` (the page's world) asks through `src/passkeys-bridge.js` (ours), checked |
| `src/wallet.rs` | Payment cards and addresses, in the keyring like logins. `countries.txt` names the countries |
| `src/dialogs.rs` | Smaller secondary windows |
| `src/preferences.rs` | The settings window, its search, and the General, Appearance and About pages |
| `src/shortcuts.rs` | This version's commands for `core/src/shortcuts.rs` and the settings page in `widgets/src/shortcuts.rs` |
| `src/extensions.rs`, `src/extensions/` | Extensions in WebKitGTK: connecting them to the content manager of each tab, their own pages, popups. `host.rs` is what `core/src/extensions/` asks of this version, `compat.rs` tries real extensions (`scripts/extension-compat.sh`) |
| `src/privacy.rs` | Site permissions, cookies, clearing data, and the Privacy & Ads page |
| `src/password_manager.rs` | The Passwords & Autofill page. Holds no passwords; reads one when it is needed |
| `src/wallet_page.rs` | The cards and addresses on that page |
| `src/default_browser.rs` | Desktop entry, icon and `xdg-settings`. Tests must never run it on the real home |
| `src/fingerprint.rs` | Fingerprinting protection: a seed for each site and session, and which tabs get `src/fingerprint.js`, the noise in what a page reads back |
| `core/src/calls.rs`, `src/calls.rs` | Calls in web pages (WebRTC): which sites find it, WebKit's switch for each tab, and the script behind that. Off on Linux for now, and why: `docs/CALLS.md` |
| `src/browser/files.rs`, `src/files.js`, `src/files-bridge.js` | Files that are dropped on a page, pasted into it or chosen as a folder, which WebKitGTK gives no page: the browser hands them over |
| `src/browser/elsewhere.rs` | Netflix and the like, which WebKit has no key for: the offer to open them in Firefox or another browser that has one. The services are in `core/src/elsewhere.rs` |
| `core/src/dark.rs`, `src/dark.rs` | Dark pages: which pages get `src/dark.js`, which looks whether a page is light, and `src/dark.css`, which turns it dark (on Linux with `src/dark-layers.css`, and `src/dark-card.css` where there is a graphics card). In `src/`, the tabs of the Linux version and the site's switch |
| `src/autoplay.rs` | Whether a site may start video and sound by itself: the rule WebKit gets for each navigation |
| `src/palette.rs` | The command palette: finds commands, open tabs and settings pages. Built when opened, dropped when closed |
| `src/feed.js` | Feeds of full-height videos: one notch of the wheel is one video |
| `src/footprint.rs` | Tells GTK, the graphics loader and the JavaScript engine to stay small |
| `src/scope.rs` | Moves the browser out of its launcher's systemd service |
| `src/sync/` | Sync as the Linux version has it: requests through libsoup, the session and the key in the keyring, passkeys, cards and addresses, tabs that arrive. What sync does is in `core/src/sync/` |

What the Linux and the Windows version share is in two crates, members of the workspace at the
root. `core/` knows neither GTK nor WebKit, only GLib for its main loop; `widgets/` is GTK without
WebKit. `src/main.rs` brings `core`'s modules in under the names they always had (`crate::settings`,
`crate::store`, `crate::history`, `crate::address`). Neither crate decides where the profile is:
each version hands its data directory in. Code that only one version can use stays out of them.

| File | Holds |
|---|---|
| `core/src/address.rs` | What typed text stands for, and safe names for downloads |
| `core/src/commands.rs` | Every command's name, label and default shortcuts, once for all versions. A version's own table says what each one runs |
| `core/src/shortcuts.rs` | Reading key presses, and which command a shortcut belongs to |
| `core/src/permissions.rs` | What sites ask the user for, in words, and what one was allowed or refused for good. Also the icon and words for what a page uses of the camera and the like |
| `core/src/crash.rs` | Crash reports: what one holds, noting a panic, and reading the system's record of a crash (Windows' log, systemd's journal). `docs/CRASHES.md` |
| `core/src/settings.rs` | `Settings` (settings.json) and the theme palette. On Linux, change only through `App::change` |
| `core/src/store.rs` | SQLite: history, bookmarks, per-site exceptions, archived tabs |
| `core/src/logins.rs` | Which site a login belongs to, making and judging passwords, the files other programs export them to |
| `core/src/firefox.rs` | Logins from a Firefox profile, unlocked with Mozilla's own library |
| `core/src/history.rs` | Searching and ranking history, past searches, most used sites. `Places` reads off the main thread |
| `core/src/sync/mod.rs` | R3D accounts and sync: when it runs, and what the rest of the browser sees of it. Nothing runs signed out. `Host` is what a version does its own way, and which kinds of things it has |
| `core/src/sync/crypto.rs` | The keys of sync and what they seal. Must do exactly what `docs/SYNC.md` says |
| `core/src/sync/merge.rs` | Who wins when two devices changed a record. No keys, network or GTK here |
| `core/src/sync/collections.rs` | Reading and writing each synced kind on this device |
| `core/src/sync/engine.rs`, `mirror.rs` | One round of sync, and what device and server last agreed on (`sync.db`) |
| `core/src/sync/account.rs`, `api.rs`, `secrets.rs` | Signing up, in and out, reset; the server's HTTP interface; the session and sync key, for a version to lock away |
| `core/src/sync/devices.rs` | The account's devices by name, sending a tab to one, and the one request that waits for a tab sent here |
| `core/src/extensions/mod.rs` | Extensions: `Registry` has those that are installed, `Runtime` is one that runs. `docs/EXTENSIONS.md` has what they can do and the rules for their safety |
| `core/src/extensions/host.rs` | `Host`: what extensions ask of a version of the browser and its web engine, and no more than that |
| `core/src/extensions/package.rs`, `permissions.rs`, `access.rs` | Reading and checking a package; what one may do, and asking for more; the same in words |
| `core/src/extensions/events.rs`, `api.rs`, `tabs.rs`, `action.rs`, `menus.rs`, `navigation.rs` | Messages between an extension's scripts, and what they can call or hear |
| `core/src/extensions/dynamic.rs`, `rules.rs`, `headers.rs` | Scripts and rules an extension adds as it runs, rules as WebKit's content blockers have them, headers for the pages that open |
| `core/src/extensions/pages.rs` | The files at `r3dext:` addresses and who may have them, and the background page |
| `core/src/extensions/store.rs`, `store.js` | Adding from a store's page, and updates |
| `core/src/extensions/shim.js`, `frame.js` | `browser` and `chrome` for an extension's scripts, and what reaches the frames of a page |
| `core/src/filters.rs` | Which filter lists there are, how they are turned into WebKit's content blockers, and what a shell keeps on disk about the compiled ones. Behind the feature `filters`, as it brings in the adblock crate |
| `core/src/style.css` | Styling. Colours only through the `--red-*` and `--ink-*` variables |
| `widgets/src/urlbar.rs` | The address bar: completion, the list under it, the lock and the bookmark star. The window around it is its `Host`. Its list lies over the page (`attach`) or is a window of its own (`attach_window`) |
| `widgets/src/sync/` | The Sync page of the settings, and the account's dialogs |
| `widgets/src/extensions/` | The Extensions page of the settings, the questions before one is added or may do more, and the buttons in the toolbar |
| `widgets/src/prefs.rs`, `prefs_groups.rs` | The settings window with its sidebar and search, its rows, and the groups of the General and Appearance pages that all versions have alike. `prefs::Host` is what they ask of a version |
| `widgets/src/shortcuts.rs` | The Shortcuts page of the settings |
| `widgets/src/newtab.rs` | The new tab page: shortcuts to the most used sites. Widgets only, no web process |
| `widgets/src/print.rs`, `core/src/paper.rs` | The print window: a printer or a PDF, paper and pages, and reading "1-3, 5". What it asks for is done in `src/browser/print.rs`, and in `windows/src/print.rs` and `pdf.rs` |
| `widgets/src/bookmarks.rs` | The list of all bookmarks |
| `widgets/src/icons.rs` | The letter that stands in for a site's icon |

The Windows version is a crate of its own in `windows/`, with its own `Cargo.lock`, around WebKit's
Windows build instead of WebKitGTK. It is not a member of the workspace; it takes `core/` and
`widgets/` by path, and its tests run theirs.

| File | Holds |
|---|---|
| `windows/src/webkit.rs` | The C interface of `WebKit2.dll`. Its callback tables must match the headers slot by slot |
| `windows/src/webkit/extension.rs` | The part of it that extensions need, most of it from our patch `0024` |
| `windows/src/webkit/asks.rs` | The part of it for what pages ask the user for: camera, microphone, location, notices. The questions are in `requests.rs` |
| `windows/src/calls.rs`, `screens.rs` | Calls in web pages: the switch in WebKit for each tab, and the tests of calls. The window that asks which screen or window a page may record |
| `windows/src/location.rs`, `notices.rs` | Where the computer is, from Windows' location service while a page watches; and the notices of sites. `ask_tests.rs` has the tests |
| `windows/src/extensions.rs`, `windows/src/extensions/` | Extensions on Windows. All ordinary tabs share what scripts they are given, private ones have a set without those of extensions. `host.rs` answers what `core/` asks, `popup.rs` is the window under a button, `tests.rs` the tests with real pages |
| `windows/src/blocker.rs` | Ad blocking: the lists of the Linux version, compiled into WebKit's store in the profile, found again at the next start. Needs our own build of WebKit |
| `windows/src/net.rs` | Downloads and requests the browser makes for itself, those of sync included, through Windows' own HTTP client |
| `windows/src/fingerprint.rs` | Fingerprinting protection: `src/fingerprint.js` of the Linux version, with a seed that the page works out itself, as all pages share their scripts here |
| `windows/src/update.rs` | Updates: downloads a release's installer, checks it, and runs it as the browser ends. The installer's side is the code in `windows/installer/r3dbrowser.iss` |
| `windows/src/browser.rs` | The window, its commands and menu, history and bookmarks, the saved tabs, and the test of real pages |
| `windows/src/settings_window.rs`, `settings_pages.rs` | The settings: the window of `widgets/src/prefs.rs`, and this version's pages |
| `windows/src/apply.rs` | `Shared::change`: a setting changes and everything open follows. The home page, new tabs, zoom by site |
| `windows/src/shortcuts.rs` | Which commands this version has, their keys as they are now, and putting them to work |
| `windows/src/privacy.rs` | Clearing history, cookies and cached files |
| `windows/src/tab.rs` | One tab, where WebKit's own window goes, and when a page counts as visited |
| `windows/src/backdrop.rs` | The colour a page's window has while there is nothing of the page to show, where WebKit paints transparent pixels |
| `windows/src/passwords.rs` | Logins on Windows: a file in the profile, each password locked by Windows (DPAPI) together with the site and name it belongs to |
| `windows/src/sync.rs` | Sync on Windows: the session and the key in `sync.key`, locked by Windows; no passkeys, cards or addresses, which are left alone on the server |
| `windows/src/autofill.rs` | Filling in logins, the list under a field, the offer to keep one. Uses `src/page.js` and `src/fill.js` |
| `windows/src/password_window.rs` | The Passwords window, importing and exporting |
| `windows/src/import.rs` | Logins from other browsers on Windows. What Chrome locks for itself alone is left alone |
| `windows/src/keys.rs` | Which of Ctrl, Shift and Alt were held with a key a page hands back |
| `windows/src/wheel.rs` | Smooth wheel scrolling, which this WebKit build lacks, and Esc in full screen |
| `windows/src/youtube.js` | Hides the blurred picture behind YouTube's player, which was drawn again with every frame |
| `windows/src/dialogs.rs` | Separate windows: nothing GTK draws in the main one shows above a page |
| `windows/src/agent/` | Agent control on Windows: the pipe agents come in by, the page of a controlled tab, and in `headless.rs` the browser an agent has for itself, on a desktop that is never shown |
| `windows/src/single.rs` | Hands addresses to the copy that is already running |
| `windows/src/spelling.rs` | The languages Windows checks spelling in. WebKit asks it itself (patch `0023`) |
| `windows/fetch.ps1`, `env.ps1`, `package.ps1` | Downloading GTK, GStreamer and WebKit; setting up a build; building the installer with Inno Setup |
| `.github/workflows/windows.yml` | Builds the installer on GitHub. Release calls it and signs the result |
| `.github/workflows/webkit-windows.yml`, `windows/renew-webkit.sh` | Monthly, for WebKit's security fixes: finds a newer commit of WebKit, has the workflow below build ours at it, test, publish and propose it in a pull request. Opens an issue when that fails |
| `packaging/aur/` | The AUR packages `r3dbrowser-bin` and `r3dbrowser`, and `update.sh`, which points them at a release |
| `.github/workflows/gstreamer-windows.yml`, `windows/gstreamer-build.txt` | GStreamer for Windows, for video in our own WebKit: built on GitHub with gvsbuild against the GLib we ship, kept as a pre-release. `gstreamer-requirements.txt` is the Python gvsbuild runs on |
| `windows/gstreamer-check.ps1`, `gstreamer-test-av1.mp4` | Tries that GStreamer: the elements WebKit needs, no GPL plugin, VP9, Opus and AV1 decoded. Runs on any Windows PC |
| `docs/WINDOWS-WEBKIT.md` | Our own WebKit for Windows: what it gives (ad blocking, the missing C functions; not video by itself), the plan for video through GStreamer, how it is built and how it is renewed |
| `.github/workflows/webkit-build-windows.yml`, `windows/build-webkit.py` | Builds that WebKit on GitHub, in parts that hand the build tree on through the cache, and tests the Windows version with it. Called by the monthly workflow or run by hand on master, it then keeps the build as a pre-release and proposes `webkit-build.txt` with it in a pull request |
| `windows/webkit-patches/` | Our changes to WebKit, applied in the order of their names. `0003` is video through GStreamer, `0004` loads GStreamer only when a page first plays something, `0005` is full screen for pages, `0006` copies a video's frame once and not for every tile, `0007` gives a video a layer of its own, `0008` and `0010` bring a page's updates on time with the screen, `0009` notes how long each step of a video's frame takes (`R3D_FRAME_TIMES`), `0011` keeps the frames on the graphics card, `0012` sends them past the page's main thread and `0013` keeps two seconds of them ready, `0014` is Web Audio, `0015` mends a crash any site could cause, `0016` lets our scripts run where a page cannot reach them, `0017` asks Windows about certificates whose root it has not fetched yet, `0018` gives the PDF viewer its files, `0019` draws the sheets of a page that is printed, `0020` keeps curl from labelling what a page sends, `0021` keeps a page that closes from stopping the drawing of the others, `0022` tells pages of a dark browser and takes style sheets of ours, `0023` has Windows check the spelling of what is typed, and `0024` has what extensions need. Each later one says at its top what it is for: among them are the sandbox, cameras (`0057`, `0058`), calls (`0071`), drawing only what changed (`0072`) and recording the screen (`0073`). What each video patch did to a 1080p60 video is in `docs/VIDEO-SPEED-LOG.md` |
| `windows/video-test-vp9-opus.webm`, `video-test-media-source.webm` | Two and four seconds of video, red on the left and blue on the right, that `video_plays` and `media_source_plays` in `windows/src/browser.rs` play; the second has a cluster for each second |
| `scripts/build-webkit-windows.sh` | The other way to build it, cross-compiled on Linux. Never run, and not used |

The sync server is a crate of its own in `server/`: accounts and encrypted records over HTTP, in
one SQLite file. `docs/SYNC.md` is its protocol; change both together.

| File | Holds |
|---|---|
| `server/src/lib.rs` | The routes, rate limits, the log, backups |
| `server/src/accounts.rs`, `passkeys.rs`, `records.rs` | Accounts and sessions; passkeys of the account; the encrypted records |
| `server/src/db.rs`, `mail.rs` | Every query; the emails and how they are sent |
| `server/tests/api.rs` | The whole server through its HTTP interface |
| `server/deploy.sh`, `compose.yml`, `Dockerfile`, `deploy/` | Running it on the owner's machine |

## Rules

- A page must never reach browser internals. Code injected into pages runs in its own script world;
  decide what a page may do from the view's real address, never from what the page says.
- Nothing done in a private window (`Browser::private`) is written to disk, except what the user saves
  on purpose: a download or a bookmark.
- Signal handlers hold weak references (`clone!(#[weak] ...)`), or closed tabs never free memory.
  Never hold a `RefCell` borrow across a GTK or WebKit call that can re-enter.
- Nothing slow on the main thread: no blocking I/O, no large queries per keystroke.
- A tab in a container (`Tab::container`) loads in that container's session, never in `Browser::session`;
  ask `Browser::session_of`. What a tab opens stays in its container.
- A background tab or a blank tab must not own a web process. Do not add work to every page load.
- A window has one tab view for each workspace it has tabs in. `Browser::tab_view` is the one on screen;
  for a given tab use `Browser::view_of`, `select`, `close` and `show_tab`, as the tab may be in another.
  `tab.page.is_selected()` is true for the tab in front of every workspace; ask `Browser::in_front`.
- What syncs must not be read as empty when it cannot be read: every other device would delete it. A
  version syncs only the kinds in its `Host::KINDS`, and says which entries do not open (`Logins::locked`).
- Passwords never go to logs, the clipboard history, or an automation client.
- Plain code over clever code. No speculative options. Comments say why, not what. User-visible text
  is short, plain and in sentence case with title-case headings, like the existing dialogs.
- Every bug fix and feature comes with a test that fails without it, where one can be written.

## Who does what

`docs/ROADMAP.md` lists the open work and who is on it. Look there before you start, and put your name to what you take.

## Testing

`cargo test` runs the fast tests. `scripts/test.sh` also runs the `#[ignore]`d ones that drive real
pages. Anything that opens a window must go through `scripts/headless.sh`, which hides the graphics
card and uses a throwaway profile. Never run the browser on the desktop or against the real profile
in `~/.local/share/r3dbrowser`, and never read real browser profiles or the real keyring.
Tests of real pages start with `testing::app` and run one per process, as `scripts/test.sh` does.
The keyring in tests is libsecret's file backend, which locks up when something is stored while
something else is being read: let a page finish its first read before saving in a test.
`cargo test` in `server/` tests the sync server. `sync::tests::two_devices` and `sync::tests::sent_tabs` run two browsers against
it, and builds it first if `scripts/test.sh` has not. `sync::tests::a_version_without_cards_leaves_them_alone`
adds a version with only what the Windows one has. On Windows, `two_profiles_sync` does the same with two
profiles, once `cargo build` has run in `server/`. `server/testing.rs` starts the server for all of them. The server never logs a password, key, token,
code or email body, and an email address only as a keyed hash.
Look at a screenshot of any interface you change.
`scripts/kwin.sh`, inside `headless.sh`, runs a test under a KWin of its own, for what only KDE does.
`scripts/bench-memory.sh` measures memory; compare a release build with the one before, twice. The
virtual display draws in software, which adds 50 to 150 MB to each process that a real card does not.
`scripts/bench-speed.sh` measures speed: Speedometer, JetStream, starts and page loads, beside Firefox
and Chromium or beside another build. `docs/SPEED.md` has the method, the numbers, and what they miss
without a graphics card. With `-g` it measures on the graphics
card instead, through `scripts/gpu.sh`: for benchmarks only, never tests, and not while the card is busy.

`cargo test` at the root also runs the tests of `core/` and `widgets/`. The address bar alone, with
its list in a window of its own as on Windows: `scripts/headless.sh 60 cargo test -p r3dbrowser-widgets -- --ignored`.

On Windows: `. windows\env.ps1`, then `cargo test -p r3dbrowser-windows -p r3dbrowser-core -p r3dbrowser-widgets`
in `windows/`, which runs the shared tests too. That is why `core/` and `widgets/` have no
dev-dependencies: cargo gives a project outside the workspace only the crates the code itself needs.
`cargo test -- --ignored real_pages`
opens a real window for half a minute, with a throwaway profile. `extensions_run` does the same with the sample
extension the Linux version is tested with (`tests/extensions/probe`), and `a_store_page_adds_an_extension` with a
store on this computer. `content_rules_block_a_request` and
`ads_are_blocked`, run the same way, need our own build of WebKit, which `webkit-build.txt` names:
WebKit's own build has content rule lists switched off. `ads_are_blocked` downloads the real
filter lists and compiles them, which takes a minute or two. `video_plays` needs our build too,
and GStreamer, which `fetch.ps1` unpacks into GTK's folder: a page plays a short video to its end
and reads its picture back from a canvas. `media_source_plays` does the same through Media
Source, appending the video in pieces, keeping the page busy while it plays and jumping inside it.
`page_fills_the_screen` needs our build as well. `cargo test --test mcp -- --ignored` runs `tests/mcp.rs`, the
same test as on Linux: the program itself as an agent's client starts it with `--mcp --headless`.
`windows\fetch.ps1` downloads the
GTK and WebKit that `env.ps1` points at. GitHub runs all three, but cannot see whether a page is painted.
To run the program by hand, set `R3DBROWSER_DATA` to a throwaway folder first.
