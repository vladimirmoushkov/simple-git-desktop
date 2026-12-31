#!/bin/bash
# Probe, not for joining. ssh-rounds.sh <count>: runs the tests of a shared ssh that often, prints red rounds whole and counts
# the lines that begin with "SSHASK | " by their kind (numbers left out).
set -uo pipefail
one="$RUNNER_TEMP/one.txt" all="$RUNNER_TEMP/asked-${SGD_PROBE_WAIT_MS:-0}.txt"
: > "$all"
red=0
# (LOAD: so many busy programs beside it; they end with this script)
busy=()
trap 'for one in ${busy[@]+"${busy[@]}"}; do kill "$one"; done' EXIT
for _ in $(seq 1 "${LOAD:-0}"); do yes > /dev/null & busy+=($!); done
# shellcheck disable=SC2086
for n in $(seq 1 "$1"); do
  if ! cargo test -p sgd_core --locked --profile dev-opt --test native_ssh_program -- --test-threads=1 --nocapture ${FILTER:-an_ssh_that_other_sessions} > "$one" 2>&1; then
    red=$((red + 1))
    echo "=== round $n is red"
    grep -vE '^ +(Compiling|Fresh)|^ +[0-9]+: |^ +at ' "$one" | tail -60
  fi
  grep -F 'SSHASK | ' "$one" | sed 's/.*SSHASK | /SSHASK | /' >> "$all"
done
echo "=== kinds of answers"
sed -E 's/[0-9]+/N/g' "$all" | sort | uniq -c | sort -rn | head -60
echo "ROUNDS | $1, wait ${SGD_PROBE_WAIT_MS:-0} ms, red: $red"
exit $((red > 0))
