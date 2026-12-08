#!/bin/sh
# Checks downloaded release files against the release's SHA256SUMS (used by .github/workflows/release-smoke.yml):
# every package and installer in the folder must be listed in <folder>/SHA256SUMS with the same SHA-256. Sidecar
# *.manifest.json files are not listed there and are skipped (the smoke tests check them against their package).
#
#   verify-sums.sh <folder>
#
# Prints one PASS or FAIL line per file; exit code 0 only when at least one file was checked and none failed.
set -eu
[ $# -eq 1 ] || { echo "usage: verify-sums.sh <folder>" >&2; exit 2; }
folder=$1
sums="$folder/SHA256SUMS"
[ -f "$sums" ] || { echo "FAIL  $sums not found"; exit 1; }
sha256() { if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }

checked=0
failed=0
for file in "$folder"/*; do
  name=$(basename "$file")
  case "$name" in SHA256SUMS | *.manifest.json) continue ;; esac
  [ -f "$file" ] || continue
  checked=$((checked + 1))
  want=$(awk -v n="$name" '$2 == n || $2 == "*" n { print $1; exit }' "$sums")
  have=$(sha256 "$file")
  if [ -z "$want" ]; then echo "FAIL  $name is not listed in SHA256SUMS"; failed=$((failed + 1))
  elif [ "$want" = "$have" ]; then echo "PASS  $name $have"
  else echo "FAIL  $name SHA-256 $have, SHA256SUMS says $want"; failed=$((failed + 1)); fi
done
[ "$checked" -gt 0 ] || { echo "FAIL  no release files in $folder"; exit 1; }
[ "$failed" -eq 0 ]
