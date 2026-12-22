#!/usr/bin/env bash
# A shipped executable has no code that starts the Git program: the strings only that code carries (the options it
# puts in front of every Git command and its start-up error) are not in the file. Run on the built app:
#   bash tools/nogit/check-binary-has-no-git-runner.sh target/dist/simple-git-desktop[.exe]
# The strings come from crates/sgd_core/src/process.rs (`spawn`, behind the `command-git` feature). Extend the list when
# that code gains a string of its own; an entry that appears elsewhere on purpose goes to the allowlist below.
set -euo pipefail
file=${1:?usage: check-binary-has-no-git-runner.sh <executable>}
strings_only_the_runner_has=(
  '--no-pager'
  'color.ui=false'
  '--literal-pathspecs'
  'Unable to start Git in'
)
# Allowlist: strings above that a part of the app other than the runner is allowed to carry (none today).
allowed=()
fail=0
for text in "${strings_only_the_runner_has[@]}"; do
  skip=0
  for ok in "${allowed[@]:-}"; do [ "$ok" = "$text" ] && skip=1; done
  [ "$skip" -eq 1 ] && continue
  if grep -a -q -F -- "$text" "$file"; then
    echo "check-binary-has-no-git-runner: '$text' is in $file"
    fail=1
  fi
done
[ "$fail" -eq 0 ] && echo "check-binary-has-no-git-runner: ok ($file has none of the runner's strings)"
exit "$fail"
