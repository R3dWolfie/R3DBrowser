# Security

## Reporting a problem

Please report security problems privately, through "Report a vulnerability" under this
repository's Security tab, and not in a public issue. Say what you did, what happened, and the
version (`R3DBrowser --version`). You should hear back within a week.

Bugs in the web engine itself belong to WebKitGTK (https://webkitgtk.org/security.html), which
your distribution updates. R3DBrowser does not ship its own copy.

## How updates are protected

- Every release is signed with an Ed25519 key in [minisign](https://jedisct1.github.io/minisign/)
  format. The public half is in `data/update.pub` and built into the program; the secret half
  exists only as a secret of the release workflow and in the maintainer's offline copy. It is
  never on a release page.
- The browser installs an update only if that signature is valid, the signed version is higher
  than its own, and the signed file name is the one for this kind of computer. It then checks
  that the new program starts before replacing the old one in a single rename.
- A build without a key never updates itself. A copy outside `~/.local` is never replaced; it
  only says that a newer version exists. A copy from a package (under `/usr` but not `/usr/local`,
  in a Nix or Guix store, or in a Flatpak) does not even check unless asked.
- The Windows preview does not update itself. Its installer is signed with the same key:
  `minisign -Vm R3DBrowser-windows-x86_64-setup.exe -p data/update.pub`.
- The update check is a plain download from GitHub with no cookie, identifier or version in it.

Check a download yourself with:

    minisign -Vm R3DBrowser-linux-x86_64.tar.gz -p data/update.pub

What this does not cover:

- The first install. `curl ... | sh` trusts GitHub and your connection to it. The installer
  checks the download's signature only if `minisign` is installed, and its checksum otherwise.
- Someone who holds back new releases. An attacker in control of the release page cannot make
  you install anything unsigned or older, but can keep you on the version you have.
- A stolen signing key. There is no second key and no way to revoke the first one; that would
  need a new release installed by hand.

## Fingerprinting

A site can recognise a computer without cookies, by what the browser tells any page: how exactly
it draws text and shapes, what its graphics card is called, how it mixes sound, how large the
screen is. R3DBrowser makes those answers useless for that (`src/fingerprint.rs`).

What WebKit does by itself, for every page and every worker, with nothing a page can undo:

- WebGL names the graphics card "Apple GPU" by "Apple Inc." on every computer.
- `navigator.hardwareConcurrency` is never more than 8, and plugins and MIME types are one fixed
  list.

What R3DBrowser adds, with a script at the start of every document and frame
(`src/fingerprint.js`):

- Canvas: `toDataURL`, `toBlob`, `getImageData` and `OffscreenCanvas.convertToBlob` give the
  picture with the lowest bit changed in a few places. WebGL: `readPixels`, and
  `getBufferSubData` of pixels read into a buffer, likewise. Audio: the samples of an
  `AudioBuffer` and what an `AnalyserNode` reports, likewise.
- Where the changes go depends on a seed. The browser makes it from a random key, which exists
  only in memory and is new at each start, and the name of the site the tab shows
  (`example.com` for `www.example.com`, by the public suffix list). The page gets the seed of its
  own site and nothing else. So a site reads the same answers all session, which is what keeps
  pages working; another site reads others; and after a restart all are new. Frames get the
  seed of the site around them. Each container and each private window has seeds of its own.
  (On Windows the private windows that are open together share seeds of their own, new with the
  first of them; containers there do not have their own yet and read what ordinary tabs read.)
- Flat colour, empty space and silence stay exact, and so does anything smaller than 256
  pixels: they are the same on every computer, and pages that look a thing up by its exact
  colour, as maps do for what is under the mouse, depend on them.
- `screen.width`, `height`, `availWidth` and `availHeight` are the smallest common screen size
  the window fits on, and the window is reported at its corner. `devicePixelRatio` stays true,
  because pages are laid out by it. `hardwareConcurrency` is 8 on smaller computers too.

Settings > Privacy & Ads switches it off, and the lock in the address bar does for one site.
Private windows always have it. A tab that an AI agent drives has it like any other.

The script runs in the page's own world, since that is where these functions are, so the page
can reach it. It is built for that: the functions it replaces show the engine's source and have
the engine's shape; what it uses later is called in a way the page cannot listen in on; and
the only secret it holds is the seed of the site it is on, which says nothing about any other
site or session.

What this does not cover:

- Fonts. A page can still find out which fonts are installed by measuring text. WebKitGTK has no
  way to hold pages to a standard list: its setting for that (`ShouldAllowUserInstalledFonts`)
  does nothing in this port.
- Workers. WebKit runs no such script in a web worker or service worker, so an `OffscreenCanvas`
  drawn and read inside one gets no noise. Neither does audio read inside an audio worklet.
- A page that tries. The functions that read a canvas are replaced when a document first asks
  for something to draw with, because doing it for every document and frame would cost each of
  them twice the memory; a page that takes them from their prototypes before that holds the
  engine's own. It can also take them from a frame in the instant before that frame's first
  document arrives, and it can tell that the answers carry noise by
  drawing the same thing on several sites that compare notes, or by averaging many drawings. The
  noise is against the scripts that fingerprint everyone, not against one written for this
  browser.
- The screen as style sheets see it (`device-width` in a media query), the time zone, the
  languages, the list of WebGL extensions, how text measures (`measureText`), and the address
  the connection comes from.
- Advanced Fingerprinting Protection as Safari has it. That is part of WebKit, but WebKitGTK
  offers no way to switch it on.

Every document and frame pays for the script, used or not: about a third of a millisecond
and some 150 kB.

Noise can break a page that computes with what it reads back, such as one that runs numbers on
the graphics card and packs them into colours. The switch under the lock is for those.

## Passkeys

WebKitGTK has no WebAuthn, so R3DBrowser is the authenticator itself (`src/passkeys.rs`): it
makes the keys, keeps them in the system keyring, asks you, and signs. A page reaches it through a
small script that R3DBrowser puts into the page's own world (`src/passkeys.js`), because that is
the only place where `navigator.credentials` can live. The page can read, call and replace that
script, so it is treated as part of the page:

- The script decides nothing and holds nothing. It turns what the page asks into text and hands
  it on, as an event on its own document, to a second script in an isolated world that the page
  cannot reach (`src/passkeys-bridge.js`). Only that one can talk to the browser.
- Which site is asking is never taken from the page. The browser uses the address of the document
  the tab really shows, and the isolated script reports the document's true origin; the two must
  agree. A document that a site serves sandboxed, a page that failed to load, a page still on its
  way, and a tab driven by an AI agent get nothing.
- The relying party ID a page names must be the page's own host or a domain above it that
  someone can register, checked against the public suffix list: `login.example.com` may use
  `example.com`, never `com`, `co.uk` or another site. Passkeys need HTTPS, or `http://localhost`.
- Only the top document of a tab is served. A frame from another origin has no
  `PublicKeyCredential` and no way to the browser. An event can only be sent by something that
  runs in the top document already, and the answer goes back to that document's own promise: if
  the tab has moved on, it reaches nobody.
- Nothing is signed or saved without a dialog that names the site and the account, or without
  you picking the passkey from the list under a login field. The dialog takes no answer but
  Cancel for its first half second, comes only for the tab in front, and closes when the page
  goes elsewhere. After you say no, a page may ask again only once you have clicked or typed in it.
- Whether a passkey exists is told to a page only after you have seen a dialog, so pages cannot
  probe in silence for which accounts you have.
- The private key never leaves the browser's own process and the keyring. A page gets the same
  answer a hardware key would give it, made for the one origin and challenge.
- A private window uses the passkeys you have and makes none.

What a hostile page can still do: ask for a passkey of its own site and show you the dialog for
it, change its own copy of the script (and so lie to itself), and see that R3DBrowser offers
passkeys. It cannot ask in another site's name, read or use another site's passkeys, or learn
anything from the script that it could not learn by asking.

What this does not cover:

- The keys are as safe as your keyring. A program running as you can ask the keyring for them
  while it is unlocked, as it can for saved passwords. They are not bound to a security chip.
- R3DBrowser tells sites that you were verified (the "UV" flag) once you confirm its dialog. It
  does not ask for a fingerprint or a PIN; unlocking the keyring, which your login does, is the
  only check of who you are.
- Passkeys are marked as backed up, because they are meant to sync. Sites that only accept keys
  bound to one device will refuse them. There is no attestation: a site cannot prove which
  program made a key.

The Windows version is the authenticator in the same way (`windows/src/passkeys.rs`, with the
same `src/passkeys.js` for the page), and what is said above holds there, read like this:

- The keys are in `passwords.db` of the profile, each locked by Windows (DPAPI) to your account
  on that computer together with its credential ID. Where the above says keyring, that is what
  keeps them: a program running as you can have Windows unlock them, as it can saved passwords.
  They are not in Windows Hello, and no PIN or fingerprint is asked for.
- The isolated script there cannot be answered directly. It makes a word for each document, sends
  it along, and takes an answer only with that word; the browser hands the answer to the top
  document's isolated world, in a way that never counts as a click. A document that came after
  has another word, so the answer reaches the document that asked or nobody.
- Which site is asking is what WebKit says of the top document that sent the message, and it
  must be the site the tab shows.
- The dialog is a window of its own, as nothing can be drawn over a page there.
- Saved cards and addresses are kept the same way, each locked whole, and are offered only on
  pages loaded over HTTPS, after you pick one from the list under a field.
