#!/bin/sh
# Removes a per-user install made by install.sh. Settings (~/.config/GitWorktreeClient) are kept.
#
#   uninstall.sh                 remove the install in ${XDG_DATA_HOME:-~/.local/share}/git-worktree-client
#   uninstall.sh --data-dir DIR  the --data-dir given to install.sh
#
# Only paths recorded in the install manifest are removed, and a link only while it still points at the
# installed launcher.
set -eu

data=${XDG_DATA_HOME:-$HOME/.local/share}
while [ $# -gt 0 ]; do
  case "$1" in
    --data-dir) data=$2; shift 2 ;;
    -h|--help) sed -n '2,9p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "uninstall.sh: unknown option $1" >&2; exit 2 ;;
  esac
done

target="$data/git-worktree-client"
manifest="$target/.install-manifest"
launcher="$target/git-worktree-client"
if [ ! -f "$manifest" ]; then
  echo "uninstall.sh: no install found in $target (no .install-manifest)" >&2
  exit 1
fi

while read -r kind path; do
  case "$kind" in
    file)
      case "$path" in "$data"/*) rm -f "$path" ;; *) echo "skipped (outside $data): $path" ;; esac ;;
    link)
      if [ -L "$path" ] && [ "$(readlink "$path")" = "$launcher" ]; then rm -f "$path"; else echo "kept (not our link): $path"; fi ;;
  esac
done <"$manifest"

# This script may live inside $target; the shell keeps its open file, so removing the folder is safe.
rm -rf "$target"

command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database -q "$data/applications" 2>/dev/null || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q -t -f "$data/icons/hicolor" 2>/dev/null || true

echo "Removed Git Worktree Client from $target"
echo "Settings were kept: ${XDG_CONFIG_HOME:-$HOME/.config}/GitWorktreeClient/"
