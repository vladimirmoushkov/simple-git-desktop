#!/usr/bin/env bash
# The shipped app starts no Git program and has no test code: sgd_core's features `command-git` and `pattern-probe`
# must be off in every build that is shipped. Fails (exit 1) when
#   1. one of them is on for sgd_app's normal and build dependencies on any target (`cargo tree`, dev-dependencies left
#      out: a dev-dependency feature reaches `cargo test` only), or
#   2. a shipping build command (packaging/build.ps1, packaging/rust/linux-build.sh) names one of them or
#      `--all-features`, or
#   3. a crate lists one of them in `default`.
# Run from the repository root:  bash tools/nogit/check-command-git-off.sh
set -euo pipefail
cd "$(dirname "$0")/../.."
fail=0
features='(command-git|pattern-probe)'
tree=$(cargo tree -p sgd_app -e normal,build,features -i sgd_core --target all --locked 2>&1) || { echo "$tree"; echo "check-command-git-off: cargo tree failed"; exit 2; }
for found in $(grep -oE "$features" <<<"$tree" | sort -u); do
  echo "check-command-git-off: sgd_app's build turns on sgd_core/$found:"
  grep "$found" <<<"$tree"
  fail=1
done
for file in packaging/build.ps1 packaging/rust/linux-build.sh; do
  # (a mention of this script's own name is not the feature: only an option that turns features on counts)
  if lines=$(grep -n -E -- "(--features|-F)[ =]+[^ ]*$features|--all-features" "$file" | grep -v '^[0-9]*:[[:space:]]*#'); then
    echo "$lines"
    found=$(grep -oE -- "$features|--all-features" <<<"$lines" | sort -u | tr '\n' ' ')
    echo "check-command-git-off: $file turns on: $found"
    fail=1
  fi
done
if lines=$(grep -n -E "^default[[:space:]]*=.*$features" crates/*/Cargo.toml); then
  echo "$lines"
  echo "check-command-git-off: a default feature: $(grep -oE "$features" <<<"$lines" | sort -u | tr '\n' ' ')"
  fail=1
fi
[ "$fail" -eq 0 ] && echo "check-command-git-off: ok (the shipped build has no command-git and no pattern-probe)"
exit "$fail"
