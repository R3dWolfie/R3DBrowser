# Making a release

## Once

1. `scripts/make-update-key.sh` makes the signing key. Commit `data/update.pub`. Follow what the
   script prints: the secret key goes into the repository's `release` environment as
   `UPDATE_SIGNING_KEY`, and into a password manager, and nowhere else.
2. On GitHub, under Settings > Environments > release, allow deployment only from tags named `v*`.
   Under Settings > Actions, leave workflow permissions at read-only.
3. Under Settings > Security, switch on private vulnerability reporting (SECURITY.md points to it).

Releases made before step 1 are unsigned and never update themselves. Never replace the key:
installed copies accept only the one they were built with.

## Every time

1. Set the new `version` in `Cargo.toml`, run `cargo build` so `Cargo.lock` follows, and move the
   "Unreleased" notes in `CHANGELOG.md` under the new number.
2. Commit, then `git tag v0.2.0 && git push origin master v0.2.0`.

The Release workflow builds on Debian 13, checks that the tag matches the version, signs, and
publishes. Installed copies pick the release up within a day.

A release is only seen by installed copies once it is GitHub's "latest": not a draft and not a
pre-release. To withdraw a bad one, delete it; copies that already updated stay on it until a
higher version is published. Versions never go down.

## Not yet tested

The workflows have never run on GitHub; they were written and checked by hand before the
repository existed. Expect to fix something on the first run, most likely in the container setup
(`scripts/ci-setup.sh`) or the headless tests, which need a privileged container.
