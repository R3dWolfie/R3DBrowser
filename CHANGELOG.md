# Changelog

Notable changes, newest first. Versions are `major.minor.patch`; the updater only installs a
release whose number is higher than its own.

## Unreleased

- Self-update for copies installed in `~/.local`: checked at start and daily, signature verified
  against a key built into the program, installed in the background, applied at the next start.
  A Restart button brings the tabs back whatever the startup setting is.
- `install.sh`: installs without root, names missing or outdated system libraries, `--uninstall`.
- `R3DBrowser --version`.
- A menu entry (`com.r3dwolfie.r3dbrowser.desktop`), so R3DBrowser can be chosen as the default browser.
- Release and CI workflows, and an Arch `PKGBUILD`.

## 0.1.0

- First version: tabs, ad blocking with EasyList and uBlock's lists, import from Brave, Chrome,
  Chromium and Firefox, passwords in the system keyring, sleeping background tabs, private
  windows, settings, session restore.
