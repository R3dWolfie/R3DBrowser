# R3DBrowser

A small, web browser in R3D colours for Linux. Rust, GTK 4 and WebKitGTK; no Chromium.

    cargo run --release          # start it
    scripts/test.sh              # all tests, including real pages on a virtual display

Needs `webkitgtk-6.0` (2.52+), `libadwaita`, `libsecret`, `nss` and `sqlite`.

## What it does

- **Ad blocking** (`src/blocker.rs`): EasyList, EasyPrivacy and uBlock's lists, compiled to WebKit's own
  filter format and refreshed every four days. The shield button allows ads on one site.
- **Importing** (`src/import.rs`): bookmarks, history, passwords and cookies from Brave, Chrome, Chromium
  and Firefox, including Flatpak and Snap installs. Source profiles are copied, never modified.
- **Passwords** (`src/passwords.rs`): kept in the system keyring. Pages cannot reach the code that fills
  them in, and a login is only filled on the exact site it was saved for.
- **Low memory** (`src/browser.rs`): background tabs sleep after a minute (five for the one used last) and
  reload when opened. Tabs that are pinned, playing sound, or hold typed text stay loaded.

## Known limits

- Extension support is partial. Use the puzzle button to add a trusted folder, ZIP, XPI, CRX or
  addons.mozilla.org link. Signatures are not verified. Reload open tabs after changes. Extensions
  are off in private windows. Background scripts run in a hidden page, sync storage stays local,
  and only simple static network blocking rules work.
- Ads that need injected scripts to remove, YouTube's above all, are not blocked.
- Firefox container cookies and partitioned cookies are not imported.

Data is in `~/.local/share/r3dbrowser`.
