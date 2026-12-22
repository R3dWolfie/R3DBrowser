#!/bin/bash
# usage: scripts/bench-speed.sh [-b browser]... [-r runs] [-n number] [-d folder] [-s settings] [-v] [-g] [test...]
# How fast a browser is. Tests: speedometer (Speedometer 3.1's score and the ± it gives it),
# jetstream (JetStream 2.2's score), startup (ms from starting the program to a local page drawn:
# cold, and warm for a link opened in the browser that is already running) and pages (ms until
# real pages have loaded: the first visit, and the median of the visits after it; for R3DBrowser
# also the longest its own main loop was held up while they loaded).
# -b names a browser: the path of an R3DBrowser, "firefox" or "chromium". Without it, all three:
# they take turns, -r times each (3), and the end shows each one's median, lowest and highest.
# Two builds of R3DBrowser are told apart by their file names.
# -n is Speedometer's iterations (10), or how many starts or page loads make one run (5).
# -d is where the benchmarks are kept once downloaded. -s is JSON for R3DBrowser's settings.json,
# such as '{"fingerprinting":"Off"}', to find what a feature costs. -v adds the time of each of
# Speedometer's tests and their steps, in ms.
# Every browser runs in scripts/headless.sh with a profile of its own that has been started once:
# without a graphics card, so all numbers are lower than on the desktop. Compare the browsers.
# -g runs them in scripts/gpu.sh instead, on the graphics card, and compares R3DBrowser with
# Firefox; Chromium, if named, keeps drawing in software. Not while the card is busy with a stream.
# "pages" measures the R3DBrowser of this folder through its tests, whatever -b says.
cd "$(dirname "$0")/.." || exit
browsers=() runs=3 number=0 settings= dir=${XDG_CACHE_HOME:-$HOME/.cache}/r3dbrowser-bench display=headless
while getopts b:r:n:d:s:vg option; do
  case $option in b) browsers+=("$OPTARG");; r) runs=$OPTARG;; n) number=$OPTARG;; d) dir=$OPTARG;; s) settings=$OPTARG;; v) export BENCH_VERBOSE=1;; g) display=gpu;; *) exit 2;; esac
done
shift $((OPTIND - 1))
[ $# -gt 0 ] || set -- speedometer jetstream startup pages
[ ${#browsers[@]} -gt 0 ] || [ $display = gpu ] || browsers=(target/release/R3DBrowser firefox chromium)
[ ${#browsers[@]} -gt 0 ] || browsers=(target/release/R3DBrowser firefox)
pages=(https://en.wikipedia.org/wiki/Rust https://github.com/WebKit/WebKit https://wiki.archlinux.org/title/Firefox)
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
dir=$(mkdir -p "$dir" && realpath "$dir") here=$PWD

# The benchmarks as their authors published them: a fixed commit, checked against its SHA-256.
fetch() {
  local name=$1 repository=$2 commit=$3 sum=$4
  [ "$(cat "$dir/$name/.commit" 2> /dev/null)" = "$commit" ] && return
  echo "Downloading $repository at $commit" >&2
  curl -sSfL -o "$work/$name.tar.gz" "https://github.com/WebKit/$repository/archive/$commit.tar.gz" || exit
  echo "$sum  $work/$name.tar.gz" | sha256sum -c --quiet || exit
  rm -rf "${dir:?}/$name"; mkdir "$dir/$name"
  tar xzf "$work/$name.tar.gz" -C "$dir/$name" --strip-components=1 && echo "$commit" > "$dir/$name/.commit"
}
fetch speedometer Speedometer 1386415be8fef2f6b6bbdbe1828872471c5d802a cfefa818d7789ed2f2b9f3f1bf608cc35e4e8241489eef47049296ce92791313
fetch jetstream JetStream 332d8ee1e4d5c40d9492c56f6865e64a9525ee9f d81329a7558faa9f7357e2956b3dfcb3028999da1ba14b696f3626d0e30d4281

# One test of one browser, in a display and a copy of its profile that nothing else has used.
measure() {
  local browser=$1 path=$2 from=$3 test=$4
  rm -rf "$work/run" "$work/cwd"; mkdir "$work/cwd"; cp -a "$from" "$work/run" 2> /dev/null || mkdir "$work/run"
  if [ "$test" = pages ] && [ "$path" != "$browser" ]; then
    # Its window is drawn without OpenGL here: in software one frame can take a quarter of a
    # second, and the longest hold-up is to be the browser's own. The page loads take as long.
    GSK_RENDERER=cairo BENCH_PAGES="${pages[*]}" BENCH_LOADS=$number BENCH_DATA=$work/run/data/r3dbrowser PROFILE=$work/run \
      scripts/headless.sh 900 cargo test --release -- --ignored --exact browser::bench::real_pages_load --nocapture 2> /dev/null
  else
    (cd "$work/cwd" && PROFILE=$work/run "$here/scripts/$display.sh" 2700 python3 "$here/scripts/bench-speed.py" "$path" "$test" "$dir" "$work/run" "$number" "${pages[@]}" 2> "$work/errors") \
      || cat "$work/errors" >&2
  fi | sed -n "s/^RESULT /$browser /p" | tee -a "$work/results"
  # The profile a first start left is what the measured starts begin from.
  [ "$test" != prime ] || { rm -rf "$from"; mv "$work/run" "$from"; }
}

names=() paths=()
for browser in "${browsers[@]}"; do
  case $browser in
    firefox|chromium) names+=("$browser") paths+=("$browser");;
    *) names+=("$(basename "$browser")") paths+=("$(realpath "$browser")")
      [[ " $* " != *" pages "* ]] || cargo test --release --no-run 2> /dev/null || exit;;
  esac
done
for i in "${!names[@]}"; do
  mkdir -p "$work/primed$i/data/r3dbrowser"
  [ -z "$settings" ] || [ "${paths[i]}" = "${names[i]}" ] || echo "$settings" > "$work/primed$i/data/r3dbrowser/settings.json"
  measure "${names[i]}" "${paths[i]}" "$work/primed$i" prime
done
for run in $(seq "$runs"); do
  for test; do
    for i in "${!names[@]}"; do measure "${names[i]}" "${paths[i]}" "$work/primed$i" "$test"; done
  done
done
echo
python3 - "$work/results" <<'P'
import collections, statistics, sys
results = collections.defaultdict(list)
for line in open(sys.argv[1]):
    browser, name, value = line.split()
    results[name, browser].append(float(value))
for (name, browser), values in results.items():
    print(f"{name:20} {browser:16} {statistics.median(values):9.5g}   {min(values):.5g} to {max(values):.5g} in {len(values)} runs")
P
