#!/bin/bash
# Probe, not for joining. Runs the programs of a job and says each result in one line that begins with "RESULT |".
#   probe-run.sh --compile [cargo arguments]   compiles $PROGRAMS and $NAMES
#   probe-run.sh [cargo arguments]             runs tests; a program that ran no test is red, it has shown nothing
#   probe-run.sh --end                         all lines again, and which of $PROGRAMS, $NAMES and $ALSO have none
# PACKAGE=sgd_workspace: of that package; its names in the results begin with "sgd_workspace:" (sgd_core has none).
# (bash 3.2 and the awk of macOS have to do)
set -uo pipefail
folder="$RUNNER_TEMP/results"
mkdir -p "$folder"
base="-p ${PACKAGE:-sgd_core} --locked --profile dev-opt"
of="${PACKAGE:+$PACKAGE:}"
programs="${PROGRAMS:-} ${NAMES:-}"

if [ "${1:-}" = "--compile" ]; then
  shift
  tests=""
  for program in $programs; do tests="$tests --test $program"; done
  # shellcheck disable=SC2086
  exec cargo test $base $tests "$@" --no-run
fi

if [ "${1:-}" = "--end" ]; then
  red=0
  cat "$folder"/*.lines > "$folder/all" 2>/dev/null
  for program in $programs ${ALSO:-}; do
    grep -q "^RESULT | $program |" "$folder/all" || echo "RESULT | $program | NO RESULT: stopped, or not started" >> "$folder/all"
  done
  cat "$folder/all"
  { echo '```'; cat "$folder/all"; echo '```'; } >> "${GITHUB_STEP_SUMMARY:-/dev/null}"
  grep -v '| ok\. ' "$folder/all" | grep -q . && red=1
  exit $red
fi

out="$folder/$(date +%s)-$$"
# shellcheck disable=SC2086
cargo test $base --no-fail-fast "$@" 2>&1 | tee "$out.txt"
status=${PIPESTATUS[0]}
awk -v of="$of" '
  function say() {
    if (name == "") return
    if (last == "") last = "NO RESULT: the program ended without one"
    else if (last ~ /^ok\. 0 passed/) last = "NOT RUN: no test; " last
    print "RESULT | " of name " | " last
  }
  { sub(/\r$/, "") }
  /^ +Running / {
    say(); last = ""; name = $0
    sub(/^ +Running (unittests )?/, "", name); sub(/ \(.*/, "", name); gsub(/\\/, "/", name)
    if (name == "src/lib.rs") name = "lib"
    sub(/^tests\//, "", name); sub(/\/main\.rs$/, "", name); sub(/\.rs$/, "", name)
  }
  # (a program that starts itself says more than one: the last is its own)
  match($0, /test result: .*/) { last = substr($0, RSTART + 13); sub(/ 0 measured;/, "", last) }
  END { say() }
' "$out.txt" > "$out.lines"
if [ ! -s "$out.lines" ]; then echo "RESULT | $* | NO RESULT: nothing was started" > "$out.lines"; fi
cat "$out.lines"
if grep -v '| ok\. ' "$out.lines" | grep -q . && [ "$status" = 0 ]; then status=1; fi
exit "$status"
