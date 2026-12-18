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
