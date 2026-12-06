#!/bin/sh
# Prints the highest GLIBC_x.y symbol version any ELF file under <dir> needs (the oldest glibc the app can run on).
#   glibc-floor.sh <dir>
set -eu
dump=$(command -v objdump || command -v llvm-objdump) || { echo "objdump or llvm-objdump is needed" >&2; exit 1; }
find "$1" -type f | while IFS= read -r f; do
  [ "$(head -c 4 "$f" | od -An -tx1 | tr -d ' ')" = 7f454c46 ] || continue
  "$dump" -T "$f" 2>/dev/null | grep -o 'GLIBC_[0-9][0-9.]*' || true
done | sed 's/GLIBC_//' | sort -u -t. -k1,1n -k2,2n -k3,3n | tail -n 1
