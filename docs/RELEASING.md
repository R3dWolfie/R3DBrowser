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

- **The Windows version is built with our own build of WebKit** (`docs/WINDOWS-WEBKIT.md`,
  section 3). Each one is kept as a pre-release here, named `webkit-own-<revision>`, and
  `windows/webkit-build.txt` gives that address and the file's checksum. A pre-release is never
  GitHub's "latest", so installed copies do not see it.
- **A newer WebKit is how Windows gets WebKit's security fixes.** On the 3rd of every month, and
  when run by hand on master, the "WebKit for Windows" workflow
  (`.github/workflows/webkit-windows.yml`) asks WebKit's build server for the newest commit its
  Windows builder built. If it is newer than the one in `webkit-build.txt`, the workflow builds
  ours at that commit with the patches in `windows/webkit-patches/`, tests the Windows version
  with it (everything `windows.yml` runs, the ad blocker included), and only when all of that
  passed keeps it as a pre-release, puts the new revision, address and checksum on a branch
  `webkit/<revision>`, opens a pull request and starts the Windows workflow on it. That check runs
  the same tests with the pre-release as downloaded, so it is green without anyone doing
  anything. The whole run takes about two hours and never changes master.
- **Before merging such a pull request**, see that the run it links to is one of master: only a
  run there publishes under the name `webkit-own`, and master's `webkit-build.txt` is what decides
  which build is shipped. Then see the next point.
- **A green check does not show that pages are painted.** GitHub's computers have no graphics
  card, so there the test does everything but look at the screen. Before merging, run
  `cargo test -- --ignored real_pages` in `windows/` on a real Windows computer with the new build
  (`windows\fetch.ps1`, then `. windows\env.ps1`), or install the check's installer and look.
- **When the renewal fails, it opens an issue**, "Windows: the renewal of WebKit failed", or adds
  to the open one. Nothing is published then. The issue names the step: a patch that no longer
  applies, WebKit not compiling with our options, or the Windows version failing its tests,
  which most often means WebKit's C interface changed and `windows/src/webkit.rs` has to follow.
  It also gives the command that starts the fix. `docs/WINDOWS-WEBKIT.md`, section 6, has the
  steps. Or close the issue and wait: next month's run takes a newer commit.
- **Push no change to workflow files onto master while a build of WebKit runs there.** On
  23 December 2026 such a run passed every test and then could not publish: GitHub refused its
  token the pre-release (HTTP 403, "Resource not accessible by integration"), twice, after a
  push to master had changed `windows.yml` under it. The same job published straight away when
  run again on master's newest commit. Nothing is published in that case; run the build on master
  again, which the kept tree makes a matter of minutes.
- The workflow opens its pull request itself: Settings > Actions > General > "Allow GitHub
  Actions to create and approve pull requests" is on, since 23 December 2026. The same setting
  would let a workflow approve, so master takes only the approval of a code owner, and
  `.github/CODEOWNERS` names the owner alone: a workflow's approval does not count. Were the
  setting off again, the build is still published and its branch pushed and checked, the run
  fails at the last step, and the issue gives the link that opens the pull request by hand.
- **Old `webkit-own-*` pre-releases** are deleted by hand, never by a workflow. Keep the one
  master's `webkit-build.txt` names, any that the `webkit-build.txt` of a `v*` tag names (that
  release's installer can only be built again with it), and beyond those the newest three. Delete
  with `gh release delete webkit-own-<revision> --cleanup-tag`. To see which a tag uses:
  `git grep -h '^address' v0.2.0 -- windows/webkit-build.txt`. (0.2.0 names `webkit-330696`, a
  copy of WebKit's own build from before we built ours: keep it for as long as that tag matters.)
  GitHub does not let the name of a deleted release be used again here, so a deleted build
  cannot be published a second time. To turn a proposal down, close its pull request; its branch
  can go once WebKit's builder has a newer commit, which takes an hour or so.
- `webkit-trial-*` pre-releases and `webkit-trial/*` branches are left by rehearsals: the monthly
  workflow run by hand on a branch other than master, to try a change to the workflows. It goes
  all the way under those names, opens no pull request and no issue, and its leftovers can be
  deleted at any time.
- The Windows version updates itself with the release's installer (`windows/src/update.rs`), which
  is signed for that (`version:1.2.3 file:R3DBrowser-windows-x86_64-setup.exe`). Installed copies
  look for it under that name, so a release without it leaves them where they are until the next
  one. 0.2.0 had no updater: whoever has it installs the next version by hand. The first release
  with one also has to change what `site/index.html` says about Windows.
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
