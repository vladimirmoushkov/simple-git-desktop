#!/usr/bin/env bash
# The shipped app starts no Git program: sgd_core's `command-git` feature must be off in every build that is shipped.
# Fails (exit 1) when
#   1. the feature is on for sgd_app's normal and build dependencies on any target (`cargo tree`, dev-dependencies left
#      out: a dev-dependency feature reaches `cargo test` only), or
#   2. a shipping build command (packaging/build.ps1, packaging/rust/linux-build.sh) names the feature or
#      `--all-features`, or
#   3. a crate lists the feature in `default`.
# Run from the repository root:  bash tools/nogit/check-command-git-off.sh
set -euo pipefail
cd "$(dirname "$0")/../.."
fail=0
tree=$(cargo tree -p sgd_app -e normal,build,features -i sgd_core --target all --locked 2>&1) || { echo "$tree"; echo "check-command-git-off: cargo tree failed"; exit 2; }
if grep -q 'command-git' <<<"$tree"; then
  echo "check-command-git-off: sgd_app's build turns on sgd_core/command-git:"
  grep 'command-git' <<<"$tree"
  fail=1
fi
for file in packaging/build.ps1 packaging/rust/linux-build.sh; do
  # (a mention of this script's own name is not the feature: only an option that turns features on counts)
  if grep -n -E -- '(--features|-F)[ =]+[^ ]*command-git|--all-features' "$file" | grep -v '^[0-9]*:[[:space:]]*#'; then
    echo "check-command-git-off: $file turns command-git (or all features) on"
    fail=1
  fi
done
if grep -n -E '^default[[:space:]]*=.*command-git' crates/*/Cargo.toml; then
  echo "check-command-git-off: command-git is a default feature"
  fail=1
fi
[ "$fail" -eq 0 ] && echo "check-command-git-off: ok (the shipped build has no command-git)"
exit "$fail"
