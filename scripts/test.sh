#!/bin/bash
# Every test, including the ones that drive real WebKit pages on a virtual display.
set -e
cd "$(dirname "$0")/.."
cargo test
cargo test --no-run 2> /dev/null
# One at a time, each in its own process: they count web processes and own the whole browser.
for name in $(cargo test -- --ignored --list 2> /dev/null | sed -n 's/: test$//p'); do
  scripts/headless.sh 180 cargo test -- --ignored --nocapture --exact "$name"
done
