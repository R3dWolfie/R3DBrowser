# Making a release

## Once

1. `scripts/make-update-key.sh` makes the signing key. Commit `data/update.pub`. Follow what the
   script prints: the secret key goes into the repository's `release` environment as
   `UPDATE_SIGNING_KEY`, and into a password manager, and nowhere else.
2. On GitHub, under Settings > Environments > release, allow deployment only from tags named `v*`.
   Under Settings > Actions, leave workflow permissions at read-only.
3. Under Settings > Security, switch on private vulnerability reporting (SECURITY.md points to it).

Until step 1 is done, the Release workflow stops without publishing. Never replace the key:
installed copies accept only the one they were built with.

## Every time

1. Set the new `version` in `Cargo.toml`, run `cargo build` so `Cargo.lock` follows, and move the
   "Unreleased" notes in `CHANGELOG.md` under the new number.
2. Set the same `version` in `windows/Cargo.toml`, and in `windows/Cargo.lock` under
   `name = "r3dbrowser-windows"`. If they differ from the tag, the Windows build stops within a
   minute and the release goes out without the installer.
3. Commit, then `git tag v0.2.0 && git push origin master v0.2.0`.
4. When the release is out, update the AUR packages (below).

The Release workflow builds on Debian 13, and the Windows installer on a Windows runner. It
checks that the tag matches both versions, signs, and publishes. A failed Windows build never holds
back the Linux files: the release is then published without the installer, and the run shows the
Windows job in red. Installed copies on Linux pick
the release up within a day.

A release is only seen by installed copies once it is GitHub's "latest": not a draft and not a
pre-release. To withdraw a bad one, delete it; copies that already updated stay on it until a
higher version is published. Versions never go down.

## The Windows installer

`.github/workflows/windows.yml` builds `R3DBrowser-windows-x86_64-setup.exe`, installs it once to
see that the program starts, and hands it to the Release workflow, which signs it with the same
key as the Linux files. To try a change without releasing, run the Windows workflow by hand
(Actions > Windows > Run workflow); the installer is then an artifact of the run, unsigned.

- **WebKit's build server deletes its builds after about two weeks**, so each one the project
  uses is kept as a pre-release here, named `webkit-<revision>`, and `windows/webkit-build.txt`
  gives that address and the file's checksum. A pre-release is never GitHub's "latest", so
  installed copies do not see it.
- **A newer WebKit is how Windows gets WebKit's security fixes.** On the 3rd of every month, and
  when run by hand, the "WebKit for Windows" workflow (`.github/workflows/webkit-windows.yml`)
  asks WebKit's build server for its newest Windows build. If it is newer than the one in
  `webkit-build.txt`, the workflow keeps a copy as a pre-release, puts the new address and
  checksum on a branch `webkit/<revision>`, opens a pull request and starts the Windows workflow
  on it. It never changes master. Since the Windows version blocks ads it is built with our own
  build of WebKit (`docs/WINDOWS-WEBKIT.md`, sections 3 and 6), which this workflow does not make:
  the pull request's check passes `real_pages` and then fails at the tests of the ad blocker, as
  WebKit's own build blocks nothing. Build ours at the proposed revision and put its address and
  checksum on the branch before merging.
- **A red check on such a pull request means `windows/src/webkit.rs` needs work.** WebKit's C
  interface for Windows changes between builds without notice, and the test that opens pages is
  what notices. Fix it on the same branch (a push there runs the check again), or close the pull
  request and delete its branch and pre-release; next month's run proposes a newer build.
- **A green check does not show that pages are painted.** GitHub's computers have no graphics
  card, so there the test does everything but look at the screen. Before merging, run
  `cargo test -- --ignored real_pages` in `windows/` on a real Windows computer with the new build
  (`windows\fetch.ps1`, then `. windows\env.ps1`), or install the check's installer and look.
- **Old `webkit-*` pre-releases** are deleted by hand, never by a workflow. Keep the one master's
  `webkit-build.txt` names, any that the `webkit-build.txt` of a `v*` tag names (that release's
  installer can only be built again with it), and beyond those the newest three. Delete with
  `gh release delete webkit-<revision> --cleanup-tag`. To see which a tag uses:
  `git grep -h '^address' v0.2.0 -- windows/webkit-build.txt`. GitHub does not let the name of a
  deleted release be used again here, so a deleted build cannot be kept a second time, and the
  workflow fails if WebKit's newest build is still that one. A later build has another name.
- The workflow opens pull requests only if Settings > Actions > General > "Allow GitHub Actions
  to create and approve pull requests" is on. Without it the run fails after pushing the branch
  and starting the check, and its message gives the link that opens the pull request by hand.
- The Windows version does not update itself. Each release's installer is signed the way an updater
  would need (`version:1.2.3 file:R3DBrowser-windows-x86_64-setup.exe`), so one can be written later
  without changing releases.
- The installer has no Microsoft code signature, so Windows shows a SmartScreen warning before it
  runs. docs/PLATFORMS.md lists the ways to get one.

## The AUR packages

`packaging/aur/` holds two packages: `r3dbrowser-bin` installs the program a release was built
with, `r3dbrowser` builds the release's tag from source. pacman updates both; a copy under `/usr`
does not check for updates by itself.

Once, with the maintainer's AUR account (https://aur.archlinux.org/register) and an SSH key added
to it under My Account:

    git clone ssh://aur@aur.archlinux.org/r3dbrowser-bin.git ~/aur/r3dbrowser-bin
    git clone ssh://aur@aur.archlinux.org/r3dbrowser.git ~/aur/r3dbrowser

Cloning a name nobody has taken gives an empty repository; the first push creates the package.

After every release, on Arch:

    packaging/aur/update.sh 0.2.0
    (cd packaging/aur/r3dbrowser-bin && makepkg -f && rm -rf src pkg *.tar.*)
    for p in r3dbrowser-bin r3dbrowser; do
        cp packaging/aur/$p/PKGBUILD packaging/aur/$p/.SRCINFO ~/aur/$p/
        git -C ~/aur/$p add PKGBUILD .SRCINFO
        git -C ~/aur/$p commit -m "0.2.0"
        git -C ~/aur/$p push origin master
    done
    git commit -m "AUR packages for 0.2.0" packaging/aur

`update.sh` sets the version, takes the checksum from the release's signed `SHA256SUMS` (it checks
the signature if `minisign` is installed; install it), and writes each `.SRCINFO`. `makepkg -f`
then shows that the package still builds; `namcap PKGBUILD *.pkg.tar.zst` says more if installed.
The AUR accepts only a branch named `master`.

Both packages say `license=('MPL-2.0' 'Apache-2.0')`: the project's licence, and the bundled
Readability's. Both are common licences on Arch, so neither file needs installing.
