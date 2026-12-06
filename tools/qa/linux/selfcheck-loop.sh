#!/bin/sh
# Repeated packaged self-check inside one container:
#   selfcheck-loop.sh <package.tar.gz> <fixture-script> <runs> <out-dir> [area]
# Verifies the package hash against the manifest, unpacks it once, copies the test-only fixture script next to the
# executable (as packaging/smoke-linux.sh does) and runs `--selfcheck --area <area>` <runs> times, each in a fresh
# TMPDIR. One log per run (<out>/run-NN.log), a summary line per run in <out>/summary.txt.
set -u
pkg=$1; fixture=$2; runs=$3; out=$4; area=${5:-all}
mkdir -p "$out"
manifest=${pkg%.tar.gz}.manifest.json
want=$(awk '/"package": \{/{p=1} p&&/"sha256"/{gsub(/[",]/,"",$2); print $2; exit}' "$manifest")
have=$(sha256sum "$pkg" | cut -d' ' -f1)
[ "$want" = "$have" ] || { echo "hash mismatch $have vs $want" | tee "$out/summary.txt"; exit 1; }
. /etc/os-release
echo "system: $PRETTY_NAME; $(git --version); package $have; area $area; nproc $(nproc)" | tee "$out/summary.txt"
work=$(mktemp -d /tmp/scl.XXXXXX)
tar -xzf "$pkg" -C "$work"
app="$work/$(ls "$work")/app"
mkdir -p "$app/Shots" && cp "$fixture" "$app/Shots/New-ChangesFixture.ps1"
i=1; passed=0
while [ "$i" -le "$runs" ]; do
  n=$(printf %02d "$i")
  t=$(mktemp -d /tmp/sc-run.XXXXXX)
  start=$(date +%s)
  (cd "$t" && TMPDIR="$t" timeout 1800 "$app/GitWorktreeClient" --selfcheck --area "$area") >"$out/run-$n.log" 2>&1
  code=$?
  secs=$(( $(date +%s) - start ))
  areas=$(grep -E '^(PASS|FAIL)  [a-z]+ +exit' "$out/run-$n.log" | awk '{printf "%s:%s ", $2, $1}')
  fails=$(grep -E '^ *FAIL' "$out/run-$n.log" | grep -vE '^FAIL  [a-z]+ +exit' | head -n 5 | tr '\n' '|')
  if [ "$code" -eq 0 ]; then passed=$((passed + 1)); r=PASS; else r=FAIL; fi
  echo "run $n: $r exit $code ${secs}s  $areas $fails" | tee -a "$out/summary.txt"
  rm -rf "$t"
  i=$((i + 1))
done
echo "passed $passed of $runs" | tee -a "$out/summary.txt"
