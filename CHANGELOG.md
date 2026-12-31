# Changelog

Notable changes, newest first. Versions are `major.minor.patch`; the updater only installs a
release whose number is higher than its own.

## Unreleased

- Themes, on Linux and Windows: seven more looks to choose from in the settings under Appearance, and your own: every
  colour while dark and while light, the font and its size, how round corners are, a picture behind the new tab page,
  and rules in CSS. The browser changes as you edit, and says when text gets hard to read. A theme can be saved as a
  file and given away. A theme file can load nothing, and rules that come with one are asked about first.
- Linux, dark pages: 3D graphics and frames that are dark already no longer get wrong colours. A dark frame in a light page
  came out white.
- Linux: dark pages take far less of the graphics card's memory: 130 MB instead of 220 for an article with pictures.
- The ad blocker slows pages down less: some 300 rules about links are one rule now. Speedometer 3.1 is 3% faster.
- Dark pages: the name of a site that is drawn in dark letters on nothing, as Wikipedia's, can be read.
- Printing opens the same window on Linux and Windows: a printer or a PDF, the paper, the pages and the copies. A PDF has
  text that can be selected, now also when it is chosen while printing on Windows, where "Microsoft Print to PDF" got pictures.
- Linux: files can be dragged onto a page and pasted into it, and whole folders sent to one, as on Windows. Before, the
  site got nothing: WebKitGTK does not pass them on.
- Windows: video calls in web pages (WebRTC), with the others' voices taken out of what your microphone hears. Only sites for
  calls find it, such as Google Meet and Discord, and those you allow under the lock; the settings can switch it off
  completely. On Linux calls wait for WebKitGTK 2.56.
- Windows: a site can record the screen or a single window. You choose which one, each time, and it sees nothing else.
- Windows: the Pro Controller of the Switch works in games. Not tried with a real one yet: tell us if yours acts up.
- Windows: only what changed on a page is drawn. Without a graphics card a small moving thing took more than two processor
  cores, and takes half of one now.
- Windows: a video that shows what a page draws itself is no longer black, as with an effect behind your picture in a call.
  Pages can keep in step with a video, open more than four sound outputs, and make recordings that say how long they are.
- Windows: a page no longer stands still when the computer's clock is set back.

## 0.4.0 (31 December 2026)

The Windows version has what the Linux version has. Two things differ: only on Linux can a site record the screen,
and only on Windows can a whole folder be sent to a site. Video calls do not work in either yet. Both offer to open
sites for them in another browser, as they do with Netflix and others that need a licence. New on Windows:

- Windows: tabs down the side, tab groups, workspaces, split view, several tabs selected at once, an overview of
  all tabs with pictures, tabs put away when they were not used for long, and a hint at tabs that are open twice.
- Windows: picture-in-picture. A video goes on in a small window above all others, by itself when you leave its tab.
- Windows: reader view, translation of pages in another language, and summaries, both with Kagi.
- Windows: a command palette (Ctrl+K), mouse gestures, shortcuts of your own and a list of all of them.
- Windows: containers, sites as apps with a window of their own, and a task manager.
- Windows: saved cards and addresses, and passkeys. All three sync, and you can sign in to your account with a
  passkey.
- Windows: import from Firefox takes cookies and cards along, too, and more browsers are found.
- Windows: a screenshot of the whole page, Save Page As with everything in one file, and a QR code for a page.
- Windows: the new tab page, the settings with their search, zoom and fingerprinting protection for one site, the
  list of all bookmarks.
- Windows: a page that does not load says why. Past a certificate that nobody vouches for you can go on, for that
  one certificate and no other.
- Windows: pop-ups that nobody asked for are held back, and the browser says so.
- Windows: AI agents can drive tabs you give them, if you allow it. See docs/AGENTS-MCP.md.
- Windows: private windows look different to sites from your other windows, and clearing data clears the containers.
- Windows: things can be dragged into pages, out of them and about in them. Drop files on a page to send them.
- Windows: pictures and files can be pasted into pages, and formatted text keeps its looks.
- Windows: the menu of a right click in a page is the browser's own: open a link in a tab, a window or a private one,
  send it to another device, search with your search engine, copy a picture's address. It is dark in a dark theme.
  The menu key and Shift+F10 open it, too.
- Windows: the middle button or Ctrl opens a link in a tab behind, Shift in a window. The side buttons of a mouse and
  two fingers on a touchpad go back and forward.
- Windows: bookmarks and history come along when you import from another browser.
- Windows: downloads stay listed after a restart, can be tried again and taken off the list, and programs are asked
  about before they are opened.
- Windows: sites that ask for a name and a password in a window of the browser, as routers do, can be used. Links for
  mail, calls and torrents open their program.
- Windows: fields for dates and colours, and those with suggestions, can be filled in with the mouse. A field for files
  shows what the page takes first.
- Windows: a page can warn before something you typed is lost, and what it asks belongs to its tab and no longer locks
  the whole browser.
- Windows: photographs taken with a telephone stand upright, backgrounds are printed, the Tab key reaches links, and
  tabs behind wake up less often.
- Windows: media keys, and what plays in the panel Windows shows with the volume. The screen stays on during a film.
- Windows: notices of extensions, and of tabs sent from another device, are notices of Windows.
- Windows: one notch of the wheel is one video in a feed of short videos, not several.
- Windows: the address of the link under the mouse, a count of what the find bar finds, the shield and the key in the
  toolbar, a letter for sites without an icon, and the first offers on the new tab page.
- Windows: passwords are a page of the settings, where they can be checked for weak and reused ones.
- Windows: each private window has cookies of its own, and is protected from fingerprinting whatever the settings say.
  A container looks like another computer to sites, so that two accounts cannot be told to be one person's.
- Windows: ads that a site serves itself are hidden, by the rules the lists have for that site.
- Windows: clearing the last hour or day takes what sites kept in it, not only cookies.
- Windows: sites can use the camera and the microphone, know your location and show notifications, if you allow it.
  A camera is opened outside of the page's sandbox, only after your yes, and the page may use it only for as long as it
  records. Windows itself finds your location, and nobody else is asked.
- Windows: sites can record sound and pictures.
- Windows: games in pages can be played with a controller: Xbox, with vibration, and PlayStation 4 and 5.
  Cameras and controllers are new, and we had only made-up ones to try them with: tell us if yours does not work.
- Windows: a whole folder can be sent to a site, chosen or dropped on the page.
- Windows: pages can draw in the background (OffscreenCanvas), which maps, editors and games use.
- Windows: AI agents can have a browser of their own that nobody sees, with `--mcp --headless`.
- Windows: a site embedded in another one asks before it uses its cookies there.
- Linux: crash reports, as on Windows. The browser asks before it sends one.

And in both versions, or in the one that is named:

- Save as PDF, in the menu: choose the paper, the orientation and the pages. The text can be selected, and links work.
- A tab shows an icon while its page uses the camera or the microphone, and the lock in the address bar has a button
  that stops it.
- The list of downloads has a button that opens their folder, and opens every time when it is empty.
- A small file that was there before the list of downloads was opened no longer looks unfinished in it.
- Empty lists say that they are: downloads, bookmarks, archived tabs and the task manager said it only once.
- Linux: short films go round again, as the moving pictures of most sites do. WebKitGTK 2.54 went back to their
  start more than a hundred times a second, and asked the site for them each time.
- Windows: WebM films that are to be repeated no longer stand still at their end.
- Picture-in-picture: a film keeps its colours when its page was made dark, and the small window stays when a
  page makes its film anew, as YouTube's may.
- Windows: WebKit is built by a record of what it does most, which makes pages with much script about a fifth faster
  again. Together with what follows, Speedometer 3.1 gives twice as much as for 0.3.0.
- Windows: a page is not laid out before its size is known, and a new window does not flicker for it.
- Windows: on a busy computer a page could stand still for good after its tab was left and shown again: no scrolling,
  no moving pictures, lost clicks. 0.3.0 had brought this, with its smoother videos.
- Windows: the browser no longer crashes some time after a window with a text field was closed.
- Windows: docked developer tools keep to their page and tab.
- Windows: the list under the address bar stays as wide as the bar.
- Ctrl+J shows the downloads, beside Ctrl+Shift+Y.
- F12 closes the developer tools again, too.
- Windows: pages run in a sandbox. Should a site break out of its page through a mistake in WebKit, it still
  cannot reach your files, the network or the browser itself.
- Windows: sites are told whether the browser is dark, so those with a dark look of their own use it.
- Windows: pages with much script respond faster. Whatever a page wanted done at once had to wait a
  sixtieth of a second for it, sometimes two.
- Windows: WebKit is optimized as a whole when it is built, not file by file. Everything a page does is
  about 7 % faster.
- Windows: a page is painted in fewer pieces, which makes scrolling and every change cheaper.
- Windows: the ad blocker does not go through its rules again for a picture the page has had before.
- The ad blocker looks at what to hide once for each page, not again at every picture on it.
- Dark pages cost less: they no longer look into every style that a page's script sets, and a frame of the
  same site is turned dark with its page, once, where it was turned three times.
- Windows: the browser asks once, at its first start, whether it may send crash reports by itself. When its
  window freezes, it notes where it was stuck, and offers to send that like a crash.
- Windows: a crash report says which of WebKit's own checks failed, not only that one did.
- Windows: dark pages, as on Linux. Light sites are shown dark with a dark theme, always or never; the
  settings choose, and the lock in the address bar has a switch for one site.
- A page shown dark is printed on white paper.
- Windows: what you type is checked for spelling by Windows itself, in the languages of your list there. A
  right click on a marked word offers corrections, and "Learn Spelling" adds it to your own words.
- Spell checking can be switched off in the settings.
- Calls in web pages (WebRTC) can be switched on where the installed WebKitGTK has them, as on Arch Linux.
  They are off, as WebKitGTK 2.54 does not connect to the servers most services use. WebRTC would also
  show every site this computer's addresses: only sites for calls find it, and those you allow under the lock.
  It needs GStreamer's "bad" plugins (`gst-plugins-bad` on Arch).
- Netflix, Spotify, Disney+ and others that play only in browsers with a licence for their protection:
  the browser offers to open them in Firefox or another one that has it, and sites for calls, such as Google
  Meet, too. The settings can make that automatic.
- Windows: the tabs of the last ordinary window come back too if a private one was closed after it.
- Windows: a download from a link that opens a new tab is no longer lost now and then.
- Windows: a site can read a file you give it every time. With a photo from a camera or a file from an
  archive it failed every other time, so there was no preview, or the upload stopped.
- Sync: if the file or keyring with the saved logins is lost, they come back from the server. They
  were taken for deleted, and deleted on the other devices.
- Windows: sync, as on Linux and with the same account. In Settings > Sync you make an account or sign in,
  and bookmarks, history, passwords and open tabs are the same on all your computers, encrypted
  before they leave this one. The recovery key, resetting the password, the list of your devices and
  what syncs are there too. Windows locks the key to your data to your account on this computer.
- Windows: a tab can be sent to another of your computers, with a right click on it, and one that is
  sent here opens in the background with a note. The menu lists what is open on the others.
- Windows: extensions, made for Firefox or Chrome, as on Linux. "Add to R3DBrowser" on addons.mozilla.org
  and in the Chrome Web Store adds one with a click, and Settings > Extensions takes a file or a folder.
  The browser says what an extension may do before it is added, and asks again when it wants more. Their
  buttons are in the toolbar, their options open in a tab, and those from a store are kept up to date.
- Windows: extensions have no part in private windows, but for headers they add to requests, if you allow it.

## 0.3.0 (29 December 2026)

- Windows: private windows (Ctrl+Shift+P). They start without cookies, keep nothing, and forget what
  they knew once the last one closes.
- Windows: more than one window (Ctrl+N). A tab can be dragged out into a window of its own or into
  another one, and all windows come back at the next start.
- Windows: tabs, history and the address bar show the icons of sites, and tabs can be pinned.
- Windows: a page for the settings (Ctrl+,).
- Windows: a page for history (Ctrl+H), by day and with search, and Clear Recent History
  (Ctrl+Shift+Delete), as on Linux.
- Windows: a list of downloads behind a button of the toolbar (Ctrl+J), which can also cancel one. What
  is downloaded is marked as coming from the internet, so that Windows warns before it runs a program.
- Windows: HTTPS-only mode, and under the lock in the address bar switches for ads and for autoplay on
  one site.
- Windows: background tabs go to sleep after a minute, as on Linux, and give their memory back. They
  come back where they were. A tab that plays sound, uses the camera or holds typed text stays awake.
- Windows: a right click on a tab has a menu: copy it, mute it, put it to sleep, close the others or
  those to the right. A tab that makes sound shows an icon, and a click on that mutes it (Ctrl+M).
- Windows: YouTube's ads are gone, cookie pop-ups are rejected, and sound waits for a click, as on
  Linux. The settings have a switch for each.
- Windows: R3DBrowser can be the default browser. It asks once, and its settings open the page
  of Windows' settings for it.
- Windows: printing (Ctrl+P), also when a page asks for it.
- Windows: PDFs open in the browser and are no longer downloaded.
- Windows: what a page sends as plain bytes is no longer labelled as a form.
- Windows: sites are told which browser and which Windows this is, in the same words as on Linux. They
  were told of Windows 8 and of no browser by name.
- Windows: a link clicked in another program brings the browser to the front. It opened in a tab, but
  a browser that was running already stayed behind that program.
- Windows: sites no longer fail to load with a certificate that Windows trusts. A new Windows has only
  a few root certificates at hand and fetches the others when it needs them; the browser saw only
  those that were there already. Now it asks Windows. Images and scripts from such servers were
  missing too, so that pages looked broken for no visible reason.
- Windows: passwords. Signing in somewhere brings an offer to keep the login; the site's only login is
  filled in as the page opens, and with more than one a list under the field lets you choose. A field
  for a new password offers a strong one. "Passwords" in the menu finds, shows, copies, changes and
  deletes them. Windows locks each to your account on this computer, and no page can reach the code
  that fills them in.
- Windows: passwords come over from Firefox with a click, and from Chrome, Edge or a password manager
  with the file they export: Chrome and Edge let no other program read theirs, and the browser shows
  how to get the file. Afterwards it offers to delete that file, which holds them all as plain text.
- Importing passwords from Firefox works with the new way Firefox keeps them, also on Linux.
- The address bar no longer loses the "/" when you type on after a completed site: "youtube.com/watch"
  became "youtube.comwatch/" and was searched for.
- Windows: shortcuts work on a page that is busy. Ctrl was looked for only once the page handed the
  key back, and by then it was often let go, so Ctrl+T or Ctrl+F did nothing.
- Windows: the page keeps the keyboard. After the menu, a click on the toolbar, or a while in another
  program, what you typed went nowhere until you clicked the page.
- Windows: closing a tab, or one going to sleep, no longer stops the drawing of the page in front.
  A video then stood still or stayed black while its sound went on, until another page was opened.
- Windows: a click on the page closes the menu.
- Windows: the browser is the window you type in when the installer has opened it.
- Windows: fingerprinting protection, as on Linux. What a site reads back from a canvas, WebGL or
  audio has a little noise in it, the same all session on that site and different on the next, and
  every site is told of a common screen size. The settings can switch it off.
- Windows: pages are told how large the browser's window is. They read 0 by 0 before, which some
  sites take for a sign of a robot.
- Windows updates itself: a new version is downloaded in the background, checked against our
  signature, and installed when you close the browser, or at once with "Restart to Update". The settings
  can switch that off, and the menu has "Check for Updates". Version 0.2.0 cannot do this yet, so this
  version has to be installed by hand once more.
- Windows: after a crash, the browser asks whether to send a report, and shows what it holds:
  which version crashed, on which Windows and graphics card, and where in the program. No pages,
  history or anything typed. "Always Send" stops the asking. It finds its crashes, those of
  WebKit's processes included, in Windows' own record of them ([docs/CRASHES.md](docs/CRASHES.md)).
- A page that keeps rebuilding itself is no longer slowed down by the watch for cookie pop-ups.
  One that rebuilt a long list over and over took about a third longer while it was watched.
- Rejecting a cookie pop-up never counts as a click of yours any more. Now and then it did, and the
  page could then do for a few seconds what only a click allows, such as opening a window.
- Windows: history, bookmarks and the address bar of the Linux version. Visits are kept in the
  same database as on Linux. The address bar completes the sites you use most and lists history,
  bookmarks, open tabs and past searches as you type. The star in the bar or Ctrl+D bookmarks a
  page, and the menu lists the bookmarks. Both versions now run the same code for this, from
  `core/` and `widgets/`; nothing changes on Linux.
- Windows: the mouse wheel scrolls smoothly, as on Linux, and the menu is built the first time it
  opens rather than at every start, which makes starting faster.
- Windows: ads and trackers are blocked, with the same lists as on Linux, kept up to date the same
  way and switched in the settings. This needs content rule
  lists, which WebKit's own Windows build leaves out, so the Windows version now comes with our
  own build of WebKit, made on GitHub from the same WebKit commit with them switched on. Lists are
  prepared in the background: the first page of a new profile never waits for them, and a start
  after that only looks them up, in milliseconds, before any page loads. Hiding the ads a site
  serves itself is not on Windows yet, but for YouTube.
- Windows: a page no longer stops working when a site copies a network request of an embedded frame
  that is already gone. That was a mistake in WebKit, which any site could run into.
- Windows: Web Audio, with which games, chat sites and music players make their sounds. Our build of
  WebKit has it switched on now; WebKit's own for Windows leaves it out.
- Windows: videos in pages play, with GStreamer, which our build of WebKit now uses and the
  installer brings (about 6 MB more). Both the plain `<video>` and Media Source, the way YouTube
  and most video sites stream, play VP9 and Opus in tests, seeking included, and AV1 is accepted.
  H.264 is decoded by the graphics card only.
  GStreamer is loaded only when a page first plays something: until then it costs no memory,
  and WebKit's network and graphics processes never load it (about 10 MB less in all).
- Windows: opening a page in a new tab no longer shows the desktop through the browser until the
  page appears. The tab keeps the colour of the browser's theme until then. The same goes for a page
  the graphics card draws, when a minimized window is opened again.
- Windows: YouTube plays more smoothly. Behind its player it keeps a blurred picture, which was
  drawn again for every frame of the video. That picture is now hidden: on a laptop with two
  processor cores a 720p video shows 16 to 21 frames a second instead of 7 to 12.
- Windows: 1080p videos of 60 frames a second play without losing frames, also on that laptop, and
  take about a sixth of the processor time they took. The frames stay on the graphics card from the
  decoder to the screen, and a page that is busy no longer holds its video up.
- Windows: a page can fill the screen, as a video does. Esc, F11, going to another tab or to the
  address bar, and closing the tab end it.

## 0.2.0 (22 December 2026)

- A video playing with sound pops out into the picture-in-picture window when you switch to
  another tab, and goes back into its page when you return to the tab. The browser keeps the
  keyboard. Settings > General > Picture-in-Picture turns it off.
- Pages are no longer told to clean up their memory as if the computer had 512 MB: JetStream is
  11% faster and Speedometer 3.5%. A heavy page can take up to 180 MB more at its peak; ordinary
  pages take the same.
- Speed, measured: `scripts/bench-speed.sh` runs Speedometer 3.1, JetStream 2.2, starts and page
  loads in R3DBrowser, Firefox and Chromium under the same conditions, and `docs/SPEED.md` has
  the numbers, what they leave out, and what each of R3DBrowser's own features costs. Three
  things it found are fixed. Dark pages turned every light frame of a page around in a picture of
  its own: a page with eight frames took 370 MB more for it, and whatever runs in a frame, as
  Speedometer does, drew a quarter slower. Page and frames are now turned while the picture is
  put together. A frame without a colour of its own, whose text stayed dark on the dark page, is
  readable now; the line around a frame takes the page's colours. Watching for cookie pop-ups
  had the page tell of every change it made, which took a page that redraws a long list up to
  twice as long; now a page is read at intervals while it is busy, and tells of its changes only
  once it has come to rest. And the ad filters are read while the window is built, which takes
  4% off a start with a page.
- Fingerprinting protection. Sites tell computers apart by small differences in how they draw and
  sound; now what a page reads back from a canvas, from WebGL and from audio carries a little
  noise that cannot be seen or heard. A site gets the same answers all session, the next site
  gets others, and they are new after a restart, so they are no use for following you around.
  Each container and each private window has its own. The screen is reported as a common size
  that fits the window, and every computer as having eight processors. On by default in
  Settings > Privacy & Ads; the lock in the address bar turns it off on a site that breaks.
  Private windows always have it. Fonts and web workers are not covered yet: see `SECURITY.md`.
- Picture-in-picture: Ctrl+Alt+P, the right-click menu of a video, or More Tools in the menu puts
  the video of the page in front into a small window of its own, which plays on while you use
  other tabs or other programs. It takes the video that is playing, else the largest one in view.
  The tab says where its video is; "Back to Tab", the command again, or closing the small window
  puts it back, and closing the tab closes both. The window is dragged by any part of it, shows
  play and "back to tab" buttons under the mouse, and opens as wide as it was last. It is the
  page itself that moves there, so nothing loads twice and nothing more is kept in memory; such a
  tab never sleeps. On KDE Plasma the window stays above the others, on every desktop, and comes
  back in the corner it was left in. Other desktops let no program ask for that: there it is an
  ordinary window. A player that a page embeds from another site is shown whole, without the
  play button.
- Dark pages: light sites are shown dark while R3DBrowser is dark. Sites with a dark look of
  their own are told to use it, as before, and are left alone; only a page that is still light
  once its own styles are in is turned around, pictures and video excepted, before it is first
  drawn. Settings > Appearance has it: off, with a dark theme (the default), or always.
  Ctrl+Alt+D, or the switch under the lock in the address bar, turns it off or on for one site,
  at once and for good. Dark Reader's way of doing this looked better but took about 45 MB more
  for each tab and held a page such as GitHub's up for most of a second, so pages are turned
  around with one small style sheet instead: a dark header comes out light, and a picture that a
  page puts behind its text comes out as a negative. Reader view, PDFs and pictures opened alone
  are never touched.
- Workspaces: separate sets of tabs, such as Work, Games and School, each with its own tabs, pinned
  tabs and groups, a name, a picture or an emoji, a colour, and if you like a container that its
  new tabs open in. The sidebar has them in a row at the bottom, with a "+" for a new one; with
  horizontal tabs a button in the toolbar lists them once there is a second. Ctrl+Alt+Page Down
  and Ctrl+Alt+Page Up go to the next and the one before, and the command palette finds a tab in
  any workspace and goes there. A tab's menu moves it, or all selected ones, to another
  workspace. Right-click a workspace to rename or change it; deleting one asks first and offers
  to move its tabs to another. The tabs of a workspace that is not shown are left alone, keep
  playing, and sleep like any tab in the background, the one that was in front too, so a
  workspace out of sight costs what its sleeping tabs cost. Windows remember their workspace and
  the session brings all of them back. A new profile has one, Home, and shows nothing more of all
  this than the "+". Private windows have none, and workspaces are not synced.
- Tab overview: Ctrl+Shift+A, or the grid button next to the tabs, shows the tabs of the workspace
  as a grid of pictures to pick from, with a search and a button for a new tab. A sleeping tab
  shows its icon and title and is not woken for a picture. A page is drawn for its picture the
  first time the overview opens, and after that only if it has been on screen since.
- Close Duplicate Tabs, in a tab's menu, the main menu and the command palette, closes the tabs
  that show a page another tab of the workspace shows too, in the same container; a part of a
  page after "#" is no difference. Of each page the tab used last stays, or the pinned one, and
  Undo in the message brings the others back.
- Tabs not used for a week are closed into an archive. Settings > General > Sleeping Tabs has
  "Archive tabs not used for": never, 1 day, 7 days or 30 days. Pinned tabs, tabs playing sound,
  tabs holding typed text, sites that never sleep, the tab in front and private windows are left
  alone. Archived Tabs, in the History menu and the command palette, lists the last 500 with
  Reopen, Remove and Clear All, and the palette finds them by name and address; a tab reopens in
  the workspace and the container it was in. Time while the browser is not running or the
  computer sleeps counts for a day at the most, and nothing is archived in the first ten minutes
  after a start or a wake-up, so coming back from a holiday does not find every tab archived.
- Install as App: any site can have its own entry in your app launcher and a window of its own.
  "Install as App…" in the menu or the command palette shows the name and icon, from the site's
  web app manifest if it has one, otherwise the page's title and icon; change the name and press
  Install. The app's window has no tabs and no address bar, only Back, Reload, the page's name and
  a small menu, and its own place and icon in the taskbar. It is one more window of the running
  browser, not a second browser: the same cookies, logins, passwords, ad blocker, extensions and
  zoom, so an app is signed in wherever the browser is. Links to other sites open in the browser;
  pages of the same site and sign-in pop-ups stay, and the header names the site whenever it is
  not the app's own. Minimised for long, an app sleeps like a background tab. Started from its
  launcher with the browser closed, an app opens alone. Settings > Apps lists the apps, opens
  and uninstalls them. Not in private windows.
- Mouse gestures: hold the right mouse button over a page and draw. Left is Back, right Forward,
  up New Tab, down opens the link under the pointer in a new tab, down then right closes the tab,
  up then down reloads, down then left reopens the closed tab. A red trail follows the pointer
  and names what will happen. A right click without moving opens the menu as ever, now when the
  button comes up. A page that uses the right button itself, such as a game or a map, keeps all
  of it. Settings > General lists the gestures and switches them off.
- Send a tab to another computer: Send Tab to Device, in a tab's right-click menu (for several
  selected tabs too), in the menu and in a link's right-click menu, lists the other computers
  signed in to your R3D account. The tab arrives there in a second or two, as a tab in the
  background with a desktop notification that leads to it. A computer that is off gets it when it
  next starts, within 30 days. What is sent is encrypted like everything else you sync, and
  private windows neither send nor receive.
- Settings > Sync gives this computer a name, "R3DBrowser on" and its own name unless you choose
  one, and lists the others by theirs. The names are encrypted now: the sync server no longer
  keeps or sees what your computers are called, nor after which computer an account's passkey
  was named.
- QR Code for This Page, in the same menus: the page's address as a QR code, to open the page on
  a phone. It is made on this computer and needs no account.
- Summarize with Kagi: Ctrl+Alt+K, the menu, the command palette, or Summarize Link with Kagi in
  a link's right-click menu, opens Kagi's summary of a page or a YouTube video beside it in a
  split view, or in the next tab when the window is narrow. It needs a Kagi subscription, and
  works for public pages only: nothing on this computer or your own network is handed to Kagi.
  Settings > General chooses between a summary and key moments.
- For those who host the sync server: it has a new request that a signed-in browser keeps open to
  hear of sent tabs at once, with limits of its own, and it drops the device names it used to
  keep. `docs/SYNC.md` has both. A server from before still works with this browser: device
  names are encrypted all the same, and sent tabs arrive within a quarter of an hour.
- R3DBrowser is open source under the Mozilla Public License 2.0, the licence Firefox uses.
- Cookie pop-ups are answered with "reject": DuckDuckGo's autoconsent knows the consent platforms
  of most sites and presses "Reject all", or unticks every purpose and saves. On a pop-up it does
  not know, only a button that says no is pressed; nothing is ever accepted. A page is only
  watched for a pop-up, which costs it next to nothing; autoconsent starts when one shows, so the
  pop-up can be seen for a moment. The shield button turns it off on one site, and
  Settings > Privacy & Ads everywhere.
- Windows: each release now has an installer of the preview, `R3DBrowser-windows-x86_64-setup.exe`,
  built on GitHub and signed with the release key. Still without a sandbox, and it does not update
  itself.
- Arch: two packages ready for the AUR in `packaging/aur`, `r3dbrowser-bin` and `r3dbrowser`.
- A copy installed by a package manager (under `/usr`, or in a Nix or Guix store) no longer checks
  for updates by itself, and its settings say who updates it. Check for Updates still answers.
- Reader view: an article alone, in R3D colours, with its title, author, site and reading time. A
  book button in the toolbar offers it when the page in front looks like an article; Ctrl+Alt+R and
  the menu open it on any page. A− and A+ change the text size, which is kept. Back, or the button
  again, returns to the page as it was. The article runs no scripts.
- Screenshot of Whole Page, in the menu, the right-click menu and on Ctrl+Shift+S: the page from
  top to bottom as a PNG in Pictures/Screenshots, and on the clipboard. A page taller than 16,000
  pixels is cut there, and the message says so.
- Command palette: Ctrl+K, or Command Palette in the menu, opens one field that finds every
  command with its shortcut, every open tab in any window, and the pages of the settings. A few
  letters are enough, such as "npw" for New Private Window; Enter runs what is selected. Words
  that match nothing else can be handed to the search of the settings.
- Autoplay: Settings > Privacy & Ads says whether pages may start video and sound by themselves:
  all of it, only what is silent (as before, and the default), or nothing. The lock in the
  address bar allows it on one site. A click on a video always plays it, and a feed of short
  videos goes on playing as you scroll once you have clicked one.
- Split view: two tabs side by side in one window, with a divider to drag. Ctrl+Alt+S shows the
  tab in front next to the one used before it, or next to a new tab, and closes the view again;
  a tab's menu has "Split With", and two selected tabs "Open in Split View". The side clicked last
  is the one the address bar and every command act on. The two stay joined among the tabs, in
  the tab bar and the sidebar, come back with the session, and neither sleeps while on screen.
- Containers: tabs with their own cookies and site data, so one site can be signed in to with several
  accounts. Personal, Work, Banking and Shopping come ready; Settings > Privacy & Ads adds, renames,
  recolours and deletes them. Open one from "New Container Tab" in the menu, or with a right click or
  a long press on the new-tab button; "Reopen in Container" in a tab's menu moves a page. A tab shows
  its container as a coloured line, and the address bar names it. Links and pop-ups stay in their
  container, as do sleeping, duplicated, moved, reopened and restored tabs. History, bookmarks,
  passwords, the ad blocker and per-site settings are shared; clearing browsing data clears the
  containers too. A container costs nothing until its first tab, which takes what a tab of a new
  site takes. Private windows have none.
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
- Passkeys. WebKitGTK has none, so R3DBrowser makes and keeps them itself, in the system keyring
  next to your logins, and they work on every site that offers them. A dialog names the site and
  the account before one is saved or used; with several accounts you choose. Sites that offer
  passkeys in their login form list them under the field, with the saved passwords. They are
  listed and deleted under Settings > Passwords & Autofill. A private window uses the passkeys
  you have and makes none. `SECURITY.md` says what a page can and cannot do.
- Sync: an R3D account keeps bookmarks, history (the last 90 days), passwords, cards, addresses and
  open tabs the same on all your computers. Everything is encrypted with your password before it
  leaves the computer, so the server cannot read it. Create an account or sign in under
  Settings > Sync, with a code sent to your email. There you choose what syncs, see and sign out
  your devices, change your password, and delete the account. The tabs open on your other
  computers are under History > Tabs From Other Devices in the menu.
- A recovery key, shown once when the account is made, keeps your synced data if you forget your
  password. Resetting the password without it erases the data on the server, and the computer that
  signs in next uploads it again. When two computers change a login to different passwords, both
  are kept.
- Nothing of sync runs, and nothing of it is on disk, until you sign in. Private windows are never
  synced.
- Adding a passkey to your R3D account asks for your password, and the account gets an email when
  one is added. A computer that is signed out, from anywhere, forgets the key to your synced data.
- For developers: the sync server is in `server/`, to host yourself; `docs/SYNC.md` has the
  protocol, the encryption and what the server can see.

## 0.1.2 (18 December 2026)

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
