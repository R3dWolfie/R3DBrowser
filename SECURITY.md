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
