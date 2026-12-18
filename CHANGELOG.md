# Changelog

Notable changes, newest first. Versions are `major.minor.patch`; the updater only installs a
release whose number is higher than its own.

## Unreleased

- Pages in another language can be translated with Kagi Translate. The tab in front offers it in
  its corner: Translate, Always Translate that language, or Never for This Site. The first time,
  Kagi's own extension is added from addons.mozilla.org after one question, and Kagi's sign-in
  opens if it is needed: Kagi translates for people with an account, of which the free kind is
  enough. After that, the next pages of the site in that tab are translated as they open. "Translate
  Page" in the menu does it for any page. Settings > General has the language to translate into,
  which is the system's unless chosen, and both lists. Nothing is looked at in background tabs or
  private windows, and nothing leaves the computer until a translation is asked for.
- Extensions are told when cookies change (`cookies.onChanged`) while their background page is
  awake, and can close `storage.session` to their content scripts (`setAccessLevel`).
- Background tabs go to sleep early once the whole browser takes more than 600 MB, down from 1 GB.
  While it does, the tab used last sleeps too after a minute; going back and forth between two
  tabs stays instant.
- The main process hands memory it no longer needs back to the system whenever it has grown or
  freed much since the last time, as after starting, a search through a long history, closing
  Settings or updating the ad blocker's lists: often 50 to 80 MB.

## 0.1.1 (17 December 2026)

- Much less memory: with a new tab open, about half of what 0.1.0 took. The browser no longer loads a
  second graphics system, nor NVIDIA's driver on a computer without such a card, and hands freed
  memory back to the system. Pages keep less compiled script. Tabs of one site share a process,
  closed and sleeping tabs give theirs up within seconds, and while the whole browser takes more than
  1 GB, background tabs sleep early, but never the one used last.
- Logins fill themselves in when a site has one saved, also when the form appears later or asks for
  the password on a second page. A form is never sent, and nothing the user typed is replaced.
  Clicking a login field lists the site's logins under it, and a field for a new password offers a
  strong one.
- Payment cards and addresses: listed under their fields on encrypted pages, offered for saving after
  a form with a new one is sent, and managed under Settings > Passwords & Autofill. They are kept in
  the system keyring and can be imported from Brave, Chrome, Chromium and Firefox. Security codes are
  never filled in or kept.
- Extensions are added with one click on addons.mozilla.org and in the Chrome Web Store: the button
  there says "Add to R3DBrowser", and one dialog lists what the extension may do, what will not
  work here, and whether it becomes the search engine or the new tab page. Pages that are open
  already start using it by themselves. Extensions from a store update themselves once a day; a
  version that wants more access asks first.
- Extensions can bring a search engine, open windows (as tabs), and set request headers for pages,
  such as the one Kagi Search signs in with. The last also works in private windows if allowed.
- Several tabs can be selected, with Ctrl+click and Shift+click, in the tab bar and the sidebar.
  Closing, muting, pinning, grouping, moving and the rest of the tab menu then act on all of them,
  and Reopen Closed Tab brings back tabs that were closed together.
- Feeds of short videos (YouTube Shorts, Instagram Reels and others that snap): one notch of the
  wheel is one video. Notches were lost, and quick ones left the feed between two videos.
- The side buttons of a mouse go back and forward.
- R3DBrowser is listed under Applications in Plasma's System Monitor however it was started, and
  restarting a launcher such as Vicinae no longer closes it.
- The import, its result and an extension's options open over Settings when asked for there, not
  behind it, and the list of logins shows what was imported at once.
- "Make Default Browser" works on desktops other than Plasma.
- Fixed for extensions: settings read with an empty default were lost, icons named relative to a
  page were not found, wide popups were cut off, and menus were missing after switching one on.
- For developers: `scripts/bench-memory.sh` measures memory, for Firefox and Chromium too. `windows/`
  holds an early preview for Windows, to build from source: no video on most sites, ad blocking,
  passwords or extensions yet, and pages are not sandboxed. See `docs/PLATFORMS.md`.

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
