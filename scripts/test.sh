#!/bin/bash
# usage: scripts/test.sh [PART/PARTS]
# Every test, including the ones that drive real WebKit pages on a virtual display. With 2/5, only
# those, and of them the second fifth: for five machines that each take one.
set -e
cd "$(dirname "$0")/.."
part=0 parts=1
if [ $# -eq 0 ]; then
  cargo test
elif [[ $1 =~ ^([1-9])/([1-9])$ ]] && [ "${BASH_REMATCH[1]}" -le "${BASH_REMATCH[2]}" ]; then
  part=$((BASH_REMATCH[1] - 1)) parts=${BASH_REMATCH[2]}
else
  echo "usage: $0 [PART/PARTS], such as 2/5" >&2; exit 2
fi
cargo test --no-run 2> /dev/null
all=$(cargo test -- --ignored --list 2> /dev/null | sed -n 's/: test$//p' | sort)
[ -n "$all" ] || { echo "No tests were found" >&2; exit 1; }
names=$(awk -v part=$part -v parts=$parts 'NR % parts == part' <<< "$all")
# The sync server, which these start.
[[ $names != *sync::tests* ]] || (cd server && cargo build 2> /dev/null)
# One at a time, each with its own profile and keyring: they count web processes and saved logins.
# All of them, even after one fails, so that one run shows every failure.
failed=()
for name in $names; do
  scripts/headless.sh 180 cargo test -- --ignored --exact "$name" --nocapture || failed+=("$name")
done
echo "$(wc -w <<< "$names") of $(wc -w <<< "$all") tests ran, ${#failed[@]} failed"
[ ${#failed[@]} -eq 0 ] || { printf 'Failed: %s\n' "${failed[@]}"; exit 1; }
