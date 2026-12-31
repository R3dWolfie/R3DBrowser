#!/bin/bash
# usage: scripts/bench-memory.sh [-b program] [-s seconds] [-j settings] [-g] [-v] [scenario...]
# What a browser takes in memory, in MB: shared memory is split between those who share it (PSS).
# Scenarios: base (a new tab), page (a tiny local page), and text, code, video and app (live sites),
# same (five tabs of one site) and many (ten tabs, then again when those left alone have slept).
# "firefox" and "chromium" as the program measure those instead. -v lists what fills each process.
# -j is JSON for R3DBrowser's settings.json, such as '{"dark_pages":"Off"}', to find what a feature
# costs. -g draws on the graphics card (scripts/gpu.sh), where the drivers say how much of it is
# the card's own memory, listed apart, and how much the card borrows from the computer's, counted in.
cd "$(dirname "$0")/.." || exit
program=target/release/R3DBrowser seconds=25 verbose= settings= display=headless
while getopts b:s:j:gv option; do
  case $option in b) program=$OPTARG;; s) seconds=$OPTARG;; j) settings=$OPTARG;; g) display=gpu; export BENCH_CARD=1;; v) verbose=1;; *) exit 2;; esac
done
shift $((OPTIND - 1))
[ $# -gt 0 ] || set -- base page text code video app same many
path=$(case $program in firefox|chromium) echo $program;; *) realpath "$program";; esac)
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
[ -z "$settings" ] || { mkdir -p "$work/profile/data/r3dbrowser"; echo "$settings" > "$work/profile/data/r3dbrowser/settings.json"; }
echo '<!doctype html><title>Page</title><h1>Hello</h1><p>A page with next to nothing on it.' > "$work/page.html"
cat > "$work/run" <<'R'
#!/bin/bash
# Inside the virtual display: starts the browser with the first address, adds the others, measures.
program=$1 seconds=$2 settle=$3 verbose=$4; shift 4
case $program in
  firefox) mkdir -p "$PWD/ff"
    printf 'user_pref("%s",%s);\n' browser.aboutwelcome.enabled false datareporting.policy.dataSubmissionEnabled false \
      termsofuse.bypassNotification true browser.startup.homepage_override.mstone '"ignore"' > "$PWD/ff/user.js"
    start=(firefox --profile "$PWD/ff"); add=(firefox --profile "$PWD/ff" --new-tab); names='firefox|Isolated|Web|Privileged|RDD|Socket|Utility|GPU|forkserver|WebExt';;
  chromium) drawing=--disable-gpu; [ -z "$BENCH_CARD" ] || drawing=--ozone-platform=wayland
    start=(chromium --user-data-dir="$PWD/cr" --no-first-run --password-store=basic "$drawing"); add=("${start[@]}"); names='chromium';;
  *) start=("$program"); add=("$program"); names='WebKit|R3DBrowser';;
esac
"${start[@]}" "${@:1:1}" > /dev/null 2>&1 &
root=$!
[ $# -gt 1 ] && sleep 10
for address in "${@:2}"; do "${add[@]}" "$address" > /dev/null 2>&1 & sleep 3; done
# Only the browser started here and what it started: other programs use WebKit too.
mine() {
  ps -e -o pid=,ppid= | awk -v root="$root" '{up[$1]=$2} END{for(p in up){q=p; for(i=0;i<64&&q>1;i++){if(q==root){print "/proc/"p; break} q=up[q]}}}'
}
# The memory of the card's that a process has, and what it borrows for the card, in KB. A client of
# the driver can be open more than once, also in several processes: each counts one time.
card() {
  for p in $(mine); do cat "$p"/fdinfo/* 2> /dev/null; done | awk '/^pos:/{id=""} /^drm-client-id:/{id=$2} /^drm-pdev:/{dev=$2}
    /^drm-(memory|resident)-vram:/{v[dev id]=$2} /^drm-(memory|resident)-gtt:/{g[dev id]=$2} END{for(i in v)a+=v[i]; for(i in g)b+=g[i]; print int(a/1024), int(b/1024)}'
}
measure() {
  [ -z "$BENCH_CARD" ] || read -r own borrowed < <(card)
  for p in $(mine); do
    read -r name < "$p/comm" 2> /dev/null || continue
    [[ $name =~ ^($names) ]] || continue
    awk -v name="${name// /-}" '/^Pss:/{p=$2}/^Private/{u+=$2}END{if(p>3000)printf "%s %d %d\n",name,p/1024,u/1024}' "$p/smaps_rollup" 2> /dev/null
  done | sort -k2 -rn | awk -v own="$own" -v borrowed="$borrowed" '{n++; t+=$2; l=l" "$1"="$2} END{gsub("WebKitWebProces","page",l); gsub("WebKitNetworkPr","network",l); gsub("Isolated-Web-Co","page",l); if(own!="")l=l" borrowed-for-the-card="borrowed", and on the card "own" MB"; printf "%5d MB in %d processes:%s\n",t+borrowed,n,l}'
}
sleep "$seconds"; measure
if [ "$verbose" ]; then
  for p in $(mine); do
    read -r name < "$p/comm" 2> /dev/null || continue
    [[ $name =~ ^($names) ]] || continue
    echo "    $name"
    awk '/^[0-9a-f]+-[0-9a-f]+ /{n=$6; for(i=7;i<=NF;i++)n=n" "$i; if(n=="")n="[anonymous]"; if(n ~ /\.so/)n="libraries"; if(n ~ /^\/(memfd|dev\/shm)/)n="shared memory"}
      /^Pss:/{s[n]+=$2} END{for(n in s) if(s[n]>2000) printf "%8d %s\n",s[n]/1024,n}' "$p/smaps" | sort -rn | head -8
  done
fi
[ "$settle" = 0 ] || { sleep "$settle"; echo -n "           after $settle s more: "; measure; }
R
chmod +x "$work/run"
gh=https://github.com wiki=https://en.wikipedia.org/wiki arch=https://wiki.archlinux.org/title yt=https://www.youtube.com
for scenario; do
  settle=0
  case $scenario in
    base) pages=();;
    page) pages=("file://$work/page.html");;
    text) pages=($wiki/Rust);;
    code) pages=($gh/WebKit/WebKit);;
    video) pages=($yt);;
    app) pages=(https://claude.ai/login);;
    same) pages=($gh/WebKit/WebKit $gh/rust-lang/rust $gh/torvalds/linux $gh/python/cpython $gh/nodejs/node);;
    many) settle=70 pages=($gh/WebKit/WebKit $gh/rust-lang/rust $yt $yt/@rustlang $wiki/Rust $wiki/WebKit https://claude.ai/login $arch/Firefox $arch/KDE $wiki/Memory);;
    *) echo "no scenario $scenario" >&2; exit 2;;
  esac
  # The filter lists stay from one scenario to the next; tabs do not.
  rm -f "$work"/profile/data/r3dbrowser/session.json; mkdir -p "$work/cwd"; rm -rf "$work"/cwd/*
  printf '%-6s' "$scenario"
  (cd "$work/cwd" && PROFILE=$work/profile "$OLDPWD/scripts/$display.sh" 300 "$work/run" "$path" "$seconds" "$settle" "$verbose" "${pages[@]}" 2> /dev/null)
done
