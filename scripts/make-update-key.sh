#!/bin/sh
# Run once, before the first release: makes the key that updates are signed with.
# The public half goes into data/update.pub and is built into the browser. The secret half must
# never be in the repository or on a release page; whoever has it can update every installed copy.
set -eu
cd "$(dirname "$0")/.."
key=${1:-$HOME/r3dbrowser-update.key}
cargo run --quiet --example release -- key "$key"
cat <<X

The public key is in data/update.pub. Commit it.
The secret key is in $key. Now:

  1. Give it to the release workflow, and to nothing else:
       gh secret set UPDATE_SIGNING_KEY --env release --repo R3dWolfie/R3DBrowser < "$key"
     (create the "release" environment first, under the repository's Settings > Environments,
      and limit it to tags named v*)
  2. Keep one more copy offline, in a password manager. If the key is lost, installed copies
     can never be updated again and everyone has to reinstall.
  3. Delete $key from this computer.
X
