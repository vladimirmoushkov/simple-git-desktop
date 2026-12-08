#!/bin/sh
# Prints a Markdown table of the PASS, FAIL and INFO lines in a folder's *.log files, in file-name order, for a GitHub
# job summary (.github/workflows/release-smoke.yml). A file named "02 Zip (smoke-windows.ps1).log" gives the rows the
# label "Zip (smoke-windows.ps1)". The optional third argument is printed under the table.
#
#   smoke-summary.sh <title> <folder> [note]
set -eu
[ $# -ge 2 ] || { echo "usage: smoke-summary.sh <title> <folder> [note]" >&2; exit 2; }
title=$1
folder=$2
echo "### $title"
echo
rows=0
for log in "$folder"/*.log; do
  [ -f "$log" ] || continue
  if [ "$rows" -eq 0 ]; then echo "| Step | Result | Check |"; echo "| --- | --- | --- |"; fi
  rows=$((rows + 1))
  label=$(basename "$log" .log)
  label=${label#* }
  tr -d '\r' <"$log" | awk -v label="$label" '
    /^(PASS|FAIL|INFO)  / {
      result = substr($0, 1, 4)
      text = substr($0, 7)
      gsub(/\|/, "/", text)
      if (length(text) > 400) text = substr(text, 1, 397) "..."
      printf "| %s | %s | %s |\n", label, (result == "FAIL" ? "**FAIL**" : result), text
    }'
done
[ "$rows" -gt 0 ] || echo "No results were recorded."
if [ $# -ge 3 ]; then echo; echo "$3"; fi
