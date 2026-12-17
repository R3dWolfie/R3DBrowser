# R3DBrowser

A small, web browser in R3D colours for Linux. Rust, GTK 4 and WebKitGTK; no Chromium.

    cargo run --release          # start it
    scripts/test.sh              # all tests, including real pages on a virtual display

Needs `webkitgtk-6.0` (2.52+), `libadwaita`, `libsecret`, `nss` and `sqlite`.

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
- **Low memory** (`src/browser.rs`): background tabs sleep after a minute (five for the one used last) and
  reload when opened. Tabs that are pinned, playing sound, or hold typed text stay loaded.

## Known limits

- No extensions: WebKitGTK 2.54 can read an extension's manifest but has no public API to run one.
- Ads that need injected scripts to remove, YouTube's above all, are not blocked.
- Firefox container cookies and partitioned cookies are not imported.

Data is in `~/.local/share/r3dbrowser`.
