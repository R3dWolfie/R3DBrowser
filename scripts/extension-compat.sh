#!/bin/bash
# Run one isolated process and profile per AMO release. Pass slugs to select a subset.
set -euo pipefail
cd "$(dirname "$0")/.."
export CARGO_BUILD_JOBS=5
if locale -a | grep -qi '^en_US.utf8$'; then export LC_ALL=en_US.UTF-8; fi
unset PROFILE
cache=${R3D_COMPAT_CACHE:-/tmp/r3d-extension-compat-$UID}
umask 077
mkdir -p "$cache"
cache=$(realpath "$cache")
[[ -O "$cache" && "$cache/" != "$PWD/"* ]] || exit 1
if (($# == 0)); then
    set -- darkreader styl-us sponsorblock return-youtube-dislikes violentmonkey bitwarden-password-manager \
        privacy-badger17 ublock-origin refined-github- enhancer-for-youtube languagetool clearurls tab-manager-plus-for-firefox new-tab-override
fi
binary=$(nice cargo test --bin R3DBrowser --no-run --message-format=json-render-diagnostics | python3 -c '
import sys,json
print([m["executable"] for m in map(json.loads,sys.stdin) if m.get("executable") and m["target"]["name"]=="R3DBrowser"][0])')
echo "Logs and downloads in $cache" >&2
: > "$cache/results.jsonl"
failed=0
for slug do
    [[ $slug =~ ^[a-zA-Z0-9_-]+$ ]] || exit 1
    if ! nice python3 - "$cache" "$slug" <<'PY'
import hashlib, json, pathlib, sys, tempfile, urllib.request
cache, slug = pathlib.Path(sys.argv[1]), sys.argv[2]
with urllib.request.urlopen(f'https://addons.mozilla.org/api/v5/addons/addon/{slug}/',timeout=30) as r:
    release = json.load(r)['current_version']
file = release['file']
digest = file['hash'].removeprefix('sha256:')
path = cache / (slug+'.xpi')
print(slug, release['version'], file['url'],flush=True)
if not path.exists() or hashlib.sha256(path.read_bytes()).hexdigest() != digest:
    with urllib.request.urlopen(file['url'],timeout=60) as r:
        data = r.read(64*1024*1024+1)
    if len(data)>64*1024*1024 or hashlib.sha256(data).hexdigest() != digest:
        raise ValueError("Size or digest mismatch")
    with tempfile.NamedTemporaryFile(dir=cache,delete=False) as f:
        f.write(data)
    pathlib.Path(f.name).replace(path)
PY
    then
        printf '{"slug":"%s","error":"download failed"}\n' "$slug" | tee -a "$cache/results.jsonl"
        failed=1
        continue
    fi
    export R3D_CASE="$slug" R3D_XPI="$cache/$slug.xpi"
    if ! nice scripts/headless.sh 65 "$binary" --ignored --exact extensions::compat::amo --nocapture >"$cache/$slug.log" 2>&1; then
        echo "$slug failed, see $cache/$slug.log" >&2
        failed=1
    fi
    if grep -q '^COMPAT ' "$cache/$slug.log"; then
        sed -n 's/^COMPAT //p' "$cache/$slug.log" | tee -a "$cache/results.jsonl"
    else
        printf '{"slug":"%s","error":"test failed or timed out"}\n' "$slug" | tee -a "$cache/results.jsonl"
        failed=1
    fi
done
exit "$failed"
