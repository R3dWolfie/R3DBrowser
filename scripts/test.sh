#!/bin/bash
# Every test, including the ones that drive real WebKit pages on a virtual display.
set -e
cd "$(dirname "$0")/.."
cargo test
cargo test --no-run 2> /dev/null
# The sync server, which sync::tests::two_devices starts.
(cd server && cargo build 2> /dev/null)
# One at a time, each with its own profile and keyring: they count web processes and saved logins.
# All of them, even after one fails, so that one run shows every failure.
failed=()
for name in $(cargo test -- --ignored --list 2> /dev/null | sed -n 's/: test$//p'); do
  scripts/headless.sh 180 cargo test -- --ignored --exact "$name" --nocapture || failed+=("$name")
done
[ ${#failed[@]} -eq 0 ] || { printf 'Failed: %s\n' "${failed[@]}"; exit 1; }
