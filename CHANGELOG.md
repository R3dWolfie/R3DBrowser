# Changelog

Notable changes, newest first. Versions are `major.minor.patch`; the updater only installs a
release whose number is higher than its own.

## Unreleased

- "Make Default Browser" works on desktops other than Plasma.
- Logins fill themselves in when a site has one saved, also when the form appears later or asks for
  the password on a second page. A form is never sent, and nothing the user typed is replaced.
- Clicking a login field lists the site's logins under it, and a field for a new password offers a
  strong one. Arrow keys, Enter and Escape work, and typing filters.
- Payment cards and addresses: listed under their fields on encrypted pages, and offered for saving
  after a form with a new one is sent. Security codes are never filled in or kept.

## 0.1.0 (17 December 2026)

The first release.

- Pages that fail to load show why, with Try Again; an untrusted certificate can be accepted for
  its site, which the address bar then marks as not secure. The lock is only shown for a page
  whose connection was verified.
- Saving a password is offered in a panel that stays: Save or Update, Not Now, Never for This Site.
- Pop-ups a page opens by itself are blocked with a note that can open them, once or always.
- The page menu opens links in a new tab, window or private window, opens images in a tab,
  searches for the selection, saves and prints. Ctrl+Shift+click, Shift+click, and links dropped
  on the tabs work as in other browsers.
- Zoom is remembered per site. The find bar counts matches. Page notifications reach the desktop.
  Spelling is checked. The window remembers its size.
- First start offers importing, vertical tabs and becoming the default browser.
- No white flash when a tab opens or wakes in a dark window; a waking tab keeps its name and icon.
- Dark site icons get a light plate. Download names cannot hide their real extension.
- Self-update for copies installed in `~/.local`: checked at start and daily, signature verified
  against a key built into the program, installed in the background, applied at the next start.
  A Restart button brings the tabs back whatever the startup setting is.
- `install.sh`: installs without root, names missing or outdated system libraries, `--uninstall`.
- `R3DBrowser --version`.
- A menu entry (`com.r3dwolfie.r3dbrowser.desktop`), so R3DBrowser can be chosen as the default browser.
- Release and CI workflows, and an Arch `PKGBUILD`.
- Tabs, ad blocking with EasyList and uBlock's lists, import from Brave, Chrome,
  Chromium and Firefox, passwords in the system keyring, sleeping background tabs, private
  windows, settings, session restore.
