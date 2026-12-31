# R3DBrowser

A small, fast web browser in R3D colours for Linux and Windows. Rust, GTK 4, libadwaita and WebKit.
No Chromium, no Electron: on Linux one 10 MB program on top of the WebKit your system already has.

![R3DBrowser](docs/screenshot.png)

## Install

    curl -fsSL https://github.com/R3dWolfie/R3DBrowser/releases/latest/download/install.sh | sh

This needs no root. It puts the program in `~/.local/bin` with a menu entry and an icon, and
tells you exactly which packages to install if a library is missing or too old. To remove it:

    curl -fsSL https://github.com/R3dWolfie/R3DBrowser/releases/latest/download/install.sh | sh -s -- --uninstall

A copy installed this way updates itself: it checks for a new release at start and once a day,
verifies its signature, and asks you to restart when it is ready. Your tabs come back. Turn this
off under Settings, About & Updates.

R3DBrowser needs WebKitGTK 6.0 (2.52 or newer), libadwaita 1.6, GTK 4.18, libsecret and SQLite;
NSS only to import Firefox passwords. That means:

| System | Works |
|---|---|
| Arch, Fedora 43 and newer, openSUSE Tumbleweed, Debian 13, Ubuntu 26.04 | yes |
| Ubuntu 24.04 and older, Debian 12 | no: libadwaita and GTK are too old |
| Systems with musl instead of glibc, and ARM computers | build from source |

For Arch there are two packages in [`packaging/aur`](packaging/aur): `r3dbrowser-bin` installs the
released program, `r3dbrowser` builds it from source. pacman updates such a copy, so it does not
check for updates itself. There is no Flatpak yet.

## Build

    cargo run --release          # start it
    cargo test                   # the fast tests
    scripts/test.sh              # all tests, including real pages on a virtual display
    scripts/test-install.sh      # the installer, in a throwaway home directory

You need Rust and the development packages of the libraries above. A copy you build yourself
never replaces itself; at most it says that a newer version exists.

## What it does

- **Address bar** (`widgets/src/urlbar.rs`, `core/src/history.rs`): completes the sites you use most as you type and lists
  bookmarks, history, open tabs and past searches, ranked by how often and how recently you used them.
  History is searched on another thread, so typing stays instant with 100,000 pages.
- **New tab page** (`src/newtab.rs`): your most used sites as shortcuts you can pin, edit, remove and add to.
- **History** (`src/history_view.rs`): Ctrl+H, by day, with search; Ctrl+Shift+Delete clears recent history.
- **Ad blocking** (`src/blocker.rs`): EasyList, EasyPrivacy and uBlock's lists, compiled to WebKit's own
  filter format and refreshed every four days. The shield button allows ads on one site.
- **Cookie pop-ups** (`src/consent.rs`): rejected for you by DuckDuckGo's
  [autoconsent](https://github.com/duckduckgo/autoconsent), which starts only on a page that shows one. Nothing is
  ever accepted. The shield button turns it off on one site.
- **Command palette** (`src/palette.rs`): Ctrl+K finds every command, open tab and settings page as you type.
- **Fingerprinting protection** (`src/fingerprint.rs`): what a page reads back from a canvas, from WebGL and from
  audio carries a little noise, the same all session on one site and different on the next, and the screen is
  reported as a common size. So a site cannot tell this computer from others by how it draws and sounds. Off for
  one site under the lock, or everywhere in the settings; private windows always have it.
- **Autoplay** (`src/autoplay.rs`): sound does not start by itself, unless you allow it for a site under the
  lock in the address bar. Settings can allow everything or block silent video too.
- **Importing** (`src/import.rs`): bookmarks, history, passwords, cards, addresses and cookies from Brave, Chrome, Chromium
  and Firefox, including Flatpak and Snap installs. Source profiles are copied, never modified.
- **Passwords** (`src/passwords.rs`): kept in the system keyring. Pages cannot reach the code that fills
  them in, and a login is only filled on the exact site it was saved for.
- **Containers** (`src/containers.rs`, `src/browser/containers.rs`): tabs with their own cookies and site data,
  for a second account on the same site. Each has a colour, shown on its tabs and in the address bar. History,
  bookmarks and passwords are shared.
- **Workspaces** (`src/workspaces.rs`, `src/browser/workspaces.rs`): separate sets of tabs, such as Work and
  Games, each with its own tabs, pinned tabs and groups. Switch in the sidebar's bottom row, with the button in
  the toolbar, or with Ctrl+Alt+Page Up and Page Down. The tabs of the others sleep like any background tab.
- **Tab overview** (`src/browser/overview.rs`): Ctrl+Shift+A shows the tabs of the workspace as a grid to pick from.
- **Tidy tabs** (`src/tidy.rs`, `src/browser/tidy.rs`): Close Duplicate Tabs, with Undo. Tabs not used for a week
  are closed into an archive, where the command palette and Archived Tabs find them; Settings says after how long.
- **Translation** (`src/translate.rs`, `src/browser/translate.rs`): a page in another language than yours is
  offered for translation with Kagi Translate, which needs a Kagi account (the free kind is enough). The
  browser adds Kagi's own extension when it is first wanted, and never talks to Kagi itself.
- **Summaries** (`src/summarize.rs`, `src/browser/summarize.rs`): Summarize with Kagi (Ctrl+Alt+K) opens Kagi's
  summary of a public page or video beside it, in a split view. It needs a Kagi subscription.
- **Passkeys** (`src/passkeys.rs`): WebKitGTK has none, so R3DBrowser makes and keeps them itself, in the system
  keyring, and they work on every site that offers them. Nothing is saved or signed without a dialog that names
  the site and the account. What a page can and cannot do is in [SECURITY.md](SECURITY.md).
- **Sync** (`core/src/sync/`, `server/`): bookmarks, history, passwords, cards, addresses and open tabs, the same on all
  your computers, encrypted with your password before they leave this one. The server is in this repository and
  cannot read what it keeps; [docs/SYNC.md](docs/SYNC.md) says how it works.
- **Send a tab** (`core/src/sync/devices.rs`, `src/browser/send.rs`): a tab or a link goes to another of your computers
  in a second or two, encrypted like everything else. For a phone, any page has a QR code, made on this computer.
- **Errors you can act on** (`src/browser/errors.rs`): a page that does not load says why, with Try Again. A site
  with a certificate nobody vouches for, such as a router, can be continued to; that is remembered for that
  site and certificate, and the address bar shows a warning instead of a lock from then on.
- **Picture-in-picture** (`src/browser/pip.rs`): Ctrl+Alt+P or a right click on a video puts it in a small
  window that plays on over other tabs and programs. The tab's own page moves there, so it costs nothing more.
  A video playing with sound pops out by itself when you switch tabs, and goes back when you return.
  It stays on top on KDE Plasma; other desktops do not let a program ask for that.
- **Dark pages** (`src/dark.rs`): light sites are shown dark while the browser is, unless they have a dark look
  of their own. Ctrl+Alt+D or the lock in the address bar turns it off for one site.
- **Reader view** (`src/browser/reader.rs`): Ctrl+Alt+R, or the book button that appears on articles, shows the
  article alone in R3D colours. Nothing in it runs, and Back returns to the page as it was.
- **Screenshots** (`src/browser/screenshot.rs`): Ctrl+Shift+S saves the whole page, top to bottom, in
  Pictures/Screenshots and copies it.
- **Sites as apps** (`src/apps.rs`, `src/browser/webapp.rs`): "Install as App…" gives a site its own entry in
  your app launcher, and a window without tabs or address bar that shares the browser's logins, ad blocker and
  extensions. Settings > Apps lists and uninstalls them.
- **Mouse gestures** (`src/gestures.rs`, `src/browser/gestures.rs`): draw with the right button held: left for
  Back, right for Forward, down then right to close the tab, and the rest of Vivaldi's and Opera's.
- **Low memory** (`src/app.rs`, `src/footprint.rs`): background tabs sleep after a minute (five for the one used
  last), or sooner while the browser takes more than 600 MB, and reload when opened. Tabs that are pinned, playing
  sound, or hold typed text stay loaded. `scripts/bench-memory.sh` measures it.
- **Speed** (`docs/SPEED.md`): `scripts/bench-speed.sh` measures Speedometer, JetStream, starts and page loads
  beside Firefox and Chromium, and what each feature costs.
- **Signed updates** (`src/update.rs`): see [SECURITY.md](SECURITY.md).

## Status and known limits

Early: version 0.4, made by two people, in daily use by few. Expect rough edges.

- The Windows version (`windows/`) has what the Linux version has, on our own build of WebKit, whose pages run in a
  sandbox. Each release has an installer, and it updates itself; only 0.2.0 could not, so install the next one over
  it by hand. Only on Linux can a site record the screen, and only on Windows can a whole folder be dropped on
  a site; choosing one works on both. Video calls do not work in either version yet ([docs/CALLS.md](docs/CALLS.md)).
  [docs/PLATFORMS.md](docs/PLATFORMS.md) says what macOS would take.
- Extension support is partial ([docs/EXTENSIONS.md](docs/EXTENSIONS.md)). Add them with one click on
  addons.mozilla.org or in the Chrome Web Store, or use the puzzle button for a folder, ZIP, XPI or
  CRX you trust. Signatures are not verified; downloads are checked against the store's digest.
  Extensions are off in private windows, except for headers they add to requests, if you allow it.
  They run on Linux and on Windows. Background scripts run in a hidden page, sync storage stays local,
  and only simple network blocking rules work.
- A few sites' ads need injected scripts to remove. Only YouTube's are handled.
- Firefox container cookies and partitioned cookies are not imported.
- Sites see WebKitGTK's own user agent (Safari on Linux). Of 27 popular sites tried, none refused it.
- Security fixes for the engine come from your distribution's WebKitGTK package, not from us.
  Keep your system updated.
- Only x86-64 builds are published.

Your data is in `~/.local/share/r3dbrowser`. Nothing is sent anywhere except the pages you
visit, the filter list downloads, the update check, which carries no identifier, and, if you turn
on sync, your data, encrypted so that the server cannot read it. After a crash
the browser asks whether to send a report ([docs/CRASHES.md](docs/CRASHES.md) says what one holds).

## Licence

R3DBrowser is under the [Mozilla Public License 2.0](LICENSE), the licence Firefox uses.

Reader view uses Mozilla's [Readability](https://github.com/mozilla/readability) 0.6.0, unchanged,
under the Apache License 2.0: see `src/readability/LICENSE.md`. Cookie pop-ups are answered by
DuckDuckGo's [autoconsent](https://github.com/duckduckgo/autoconsent), under the MPL 2.0 as well:
see `src/autoconsent/LICENSE`.
