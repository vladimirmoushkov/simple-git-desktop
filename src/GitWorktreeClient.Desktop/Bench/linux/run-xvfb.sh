#!/bin/sh
# Usage (inside the container): run-xvfb.sh <scenario> <runs> <checkout> [KEY=VALUE ...]
# Copies read-only mounted checkouts from /in/<name> to /work/<name> first (the host repository is never written),
# starts Xvfb on :99 (1920x1080x24, software rendering), then runs the scenario <runs> times plus one warm-up,
# writing /out/<scenario>-NN.jsonl. Extra KEY=VALUE pairs are exported (e.g. GWC_BENCH_FILE=big/Large.cs).
set -eu
scenario="$1"; runs="$2"; checkout="$3"; shift 3
for pair in "$@"; do export "$pair"; done

if [ ! -d "/work/$checkout" ]; then
  mkdir -p /work
  cp -a "/in/$checkout" "/work/$checkout"
  # Refresh the index stat data for this filesystem once (what any Linux checkout already has).
  git -C "/work/$checkout" status --porcelain >/dev/null 2>&1 || true
fi

Xvfb :99 -screen 0 1920x1080x24 -nolisten tcp >/tmp/xvfb.log 2>&1 &
xvfb=$!
export DISPLAY=:99
for i in $(seq 1 50); do [ -e /tmp/.X11-unix/X99 ] && break; sleep 0.1; done

mkdir -p /out
settings="/tmp/settings-$scenario.json"
rm -f "$settings"
i=0
while [ "$i" -le "$runs" ]; do
  if [ "$i" -eq 0 ]; then name="$scenario-warmup"; else name=$(printf '%s-%02d' "$scenario" "$i"); fi
  rm -f "/out/$name.jsonl"
  GWC_BENCH="$scenario" GWC_PERF_TRACE="/out/$name.jsonl" GIT_WORKTREE_CLIENT_SETTINGS_PATH="$settings" \
    timeout 240 /app/GitWorktreeClient.Desktop "/work/$checkout" >"/out/$name.log" 2>&1 || echo "run $name exit $?"
  echo "$name done"
  i=$((i + 1))
done
kill "$xvfb" 2>/dev/null || true
