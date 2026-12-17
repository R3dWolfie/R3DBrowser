#!/bin/bash
# Every test, including the ones that drive real WebKit pages on a virtual display.
set -e
cd "$(dirname "$0")/.."
cargo test
cargo test --no-run 2> /dev/null
scripts/headless.sh 180 cargo test -- --ignored --nocapture
