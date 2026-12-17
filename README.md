# R3DBrowser

A small, fast web browser in R3D colours for Linux. Rust, GTK 4, libadwaita and WebKitGTK.
No Chromium, no Electron: one 4 MB program on top of the WebKit your system already has.

![R3DBrowser](docs/screenshot.png)

## Install

There is no release to download yet. Until then, build it and install your build:

    git clone https://github.com/R3dWolfie/R3DBrowser && cd R3DBrowser
    cargo build --release && scripts/package.sh
    tar -xzf dist/R3DBrowser-linux-x86_64.tar.gz -C dist && dist/R3DBrowser-linux-x86_64/install.sh

From the first release on, one line does it:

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

On Arch there is also a `PKGBUILD` in [`packaging/arch`](packaging/arch). There is no Flatpak yet.

## Build

    cargo run --release          # start it
    cargo test                   # the fast tests
    scripts/test.sh              # all tests, including real pages on a virtual display
    scripts/test-install.sh      # the installer, in a throwaway home directory

You need Rust and the development packages of the libraries above. A copy you build yourself
never replaces itself; at most it says that a newer version exists.

## What it does

- **Address bar** (`src/urlbar.rs`, `src/history.rs`): completes the sites you use most as you type and lists
  bookmarks, history, open tabs and past searches, ranked by how often and how recently you used them.
  History is searched on another thread, so typing stays instant with 100,000 pages.
- **New tab page** (`src/newtab.rs`): your most used sites as shortcuts you can pin, edit, remove and add to.
- **History** (`src/history_view.rs`): Ctrl+H, by day, with search; Ctrl+Shift+Delete clears recent history.
- **Ad blocking** (`src/blocker.rs`): EasyList, EasyPrivacy and uBlock's lists, compiled to WebKit's own
  filter format and refreshed every four days. The shield button allows ads on one site.
- **Importing** (`src/import.rs`): bookmarks, history, passwords and cookies from Brave, Chrome, Chromium
  and Firefox, including Flatpak and Snap installs. Source profiles are copied, never modified.
- **Passwords** (`src/passwords.rs`): kept in the system keyring. Pages cannot reach the code that fills
  them in, and a login is only filled on the exact site it was saved for.
- **Errors you can act on** (`src/browser/errors.rs`): a page that does not load says why, with Try Again. A site
  with a certificate nobody vouches for, such as a router, can be continued to; that is remembered for that
  site and certificate, and the address bar shows a warning instead of a lock from then on.
- **Low memory** (`src/browser.rs`): background tabs sleep after a minute (five for the one used last) and
  reload when opened. Tabs that are pinned, playing sound, or hold typed text stay loaded.
- **Signed updates** (`src/update.rs`): see [SECURITY.md](SECURITY.md).

## Status and known limits

Early: version 0.1, made by one person, in daily use by few. Expect rough edges.

- Linux only. [docs/PLATFORMS.md](docs/PLATFORMS.md) says what macOS and Windows would take.
- Extension support is partial. Use the puzzle button to add a trusted folder, ZIP, XPI, CRX or
  addons.mozilla.org link. Signatures are not verified. Reload open tabs after changes. Extensions
  are off in private windows. Background scripts run in a hidden page, sync storage stays local,
  and only simple static network blocking rules work.
- A few sites' ads need injected scripts to remove. Only YouTube's are handled.
- Firefox container cookies and partitioned cookies are not imported.
- No picture-in-picture: WebKitGTK does not offer it. Media keys and the desktop's media controls work.
- Sites see WebKitGTK's own user agent (Safari on Linux). Of 27 popular sites tried, none refused it.
- Security fixes for the engine come from your distribution's WebKitGTK package, not from us.
  Keep your system updated.
- Only x86-64 builds are published.

Your data is in `~/.local/share/r3dbrowser`. Nothing is sent anywhere except the pages you
visit, the filter list downloads, and the update check, which carries no identifier.

## Licence

Not chosen yet.
