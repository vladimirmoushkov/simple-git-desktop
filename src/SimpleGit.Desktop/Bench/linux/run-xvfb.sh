#!/bin/sh
# Container entry point. Starts Xvfb on :99 (1920x1080x24) and runs either
#   run-xvfb.sh bench <simplegit-bench run arguments...>      (simplegit-bench mounted at /bench, results under /out)
#   run-xvfb.sh <scenario> <runs> <checkout> [KEY=VALUE ...]   (plain loop writing /out/<scenario>-NN.jsonl)
# Read-only mounted checkouts under /in/<name> are copied to /work/<name> first, so the host repository is
# never written; the copy's index stat data is refreshed once, as on any Linux checkout.
set -eu

for source in /in/*; do
  [ -d "$source" ] || continue
  name=$(basename "$source")
  if [ ! -d "/work/$name" ]; then
    mkdir -p /work
    cp -a "$source" "/work/$name"
    git -C "/work/$name" status --porcelain >/dev/null 2>&1 || true
  fi
done

Xvfb :99 -screen 0 1920x1080x24 -nolisten tcp >/tmp/xvfb.log 2>&1 &
xvfb=$!
export DISPLAY=:99
for i in $(seq 1 50); do [ -e /tmp/.X11-unix/X99 ] && break; sleep 0.1; done

if [ "$1" = "bench" ]; then
  shift
  # Results are written inside the container and copied out at the end: tailing a trace through a
  # Docker Desktop bind mount while the app appends to it can fail with ENODATA.
  /bench/simplegit-bench run "$@" || echo "simplegit-bench exit $?"
  if [ -d /tmp/results ]; then cp -a /tmp/results/. /out/; fi
  kill "$xvfb" 2>/dev/null || true
  exit 0
fi

scenario="$1"; runs="$2"; checkout="$3"; shift 3
for pair in "$@"; do export "$pair"; done
mkdir -p /out
settings="/tmp/settings-$scenario.json"
rm -f "$settings"
i=0
while [ "$i" -le "$runs" ]; do
  if [ "$i" -eq 0 ]; then name="$scenario-warmup"; else name=$(printf '%s-%02d' "$scenario" "$i"); fi
  rm -f "/out/$name.jsonl"
  SIMPLE_GIT_DESKTOP_BENCH="$scenario" SIMPLE_GIT_DESKTOP_PERF_TRACE="/out/$name.jsonl" SIMPLE_GIT_DESKTOP_SETTINGS_PATH="$settings" \
    timeout 240 /app/SimpleGit.Desktop "/work/$checkout" >"/out/$name.log" 2>&1 || echo "run $name exit $?"
  echo "$name done"
  i=$((i + 1))
done
kill "$xvfb" 2>/dev/null || true
