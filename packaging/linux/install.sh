#!/bin/sh
# Per-user install of Git Worktree Client. No root needed; nothing outside your home folder is touched.
#
#   ./install.sh                 install (or upgrade) into ~/.local
#   ./install.sh --data-dir DIR  use DIR instead of ${XDG_DATA_HOME:-~/.local/share}
#   ./install.sh --bin-dir DIR   put the command link into DIR instead of ~/.local/bin
#
# Installs:
#   <data>/git-worktree-client/                      the application (app/, launcher, uninstall.sh, README.txt)
#   <data>/applications/git-worktree-client.desktop  menu entry
#   <data>/icons/hicolor/<size>/apps/git-worktree-client.png
#   <bin>/git-worktree-client                        symlink to the launcher
# Every installed path outside the application folder is recorded in
# <data>/git-worktree-client/.install-manifest, which uninstall.sh reads.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
data=${XDG_DATA_HOME:-$HOME/.local/share}
bindir=$HOME/.local/bin

usage() { sed -n '2,15p' "$0" | sed 's/^# \{0,1\}//'; }
while [ $# -gt 0 ]; do
  case "$1" in
    --data-dir) data=$2; shift 2 ;;
    --bin-dir) bindir=$2; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "install.sh: unknown option $1" >&2; usage >&2; exit 2 ;;
  esac
done

case "$data" in /*) ;; *) echo "install.sh: --data-dir must be an absolute path" >&2; exit 2 ;; esac
case "$bindir" in /*) ;; *) echo "install.sh: --bin-dir must be an absolute path" >&2; exit 2 ;; esac
[ -x "$here/app/GitWorktreeClient" ] || { echo "install.sh: run it from the unpacked package ($here/app/GitWorktreeClient is missing)" >&2; exit 1; }

target="$data/git-worktree-client"
manifest="$target/.install-manifest"
launcher="$target/git-worktree-client"
desktop="$data/applications/git-worktree-client.desktop"
link="$bindir/git-worktree-client"

if [ -e "$target" ] && [ ! -f "$manifest" ]; then
  echo "install.sh: $target exists and was not created by this installer; not touching it." >&2
  exit 1
fi
if [ -e "$link" ] && [ ! -L "$link" ]; then
  echo "install.sh: $link exists and is not a symlink; not touching it." >&2
  exit 1
fi

# Upgrade: replace the previous application folder (it carries our manifest, so it is ours).
if [ -f "$manifest" ]; then
  echo "Replacing the installed version in $target"
  rm -rf "$target"
fi

mkdir -p "$target"
cp -R "$here/app" "$target/app"
cp "$here/git-worktree-client" "$here/uninstall.sh" "$here/README.txt" "$target/"
chmod 0755 "$launcher" "$target/uninstall.sh" "$target/app/GitWorktreeClient"

{
  echo "# Git Worktree Client install manifest; read by uninstall.sh"
  echo "version $(sed -n 's/^Git Worktree Client \([^ ]*\) .*/\1/p' "$here/README.txt" | head -n 1)"
} >"$manifest"

# Menu entry: Exec and TryExec point at the installed launcher (quoted per the Desktop Entry spec).
quoted=$(printf '%s' "$launcher" | sed -e 's/\\/\\\\\\\\/g' -e 's/"/\\\\"/g' -e 's/`/\\\\`/g' -e 's/\$/\\\\$/g')
mkdir -p "$(dirname "$desktop")"
while IFS= read -r line || [ -n "$line" ]; do
  case "$line" in
    Exec=*) printf 'Exec="%s" %%f\n' "$quoted" ;;
    TryExec=*) printf 'TryExec=%s\n' "$launcher" ;;
    *) printf '%s\n' "$line" ;;
  esac
done <"$here/share/applications/git-worktree-client.desktop" >"$desktop"
chmod 0644 "$desktop"
echo "file $desktop" >>"$manifest"

for icon in "$here"/share/icons/hicolor/*/apps/git-worktree-client.png; do
  size=$(basename "$(dirname "$(dirname "$icon")")")
  dest="$data/icons/hicolor/$size/apps/git-worktree-client.png"
  mkdir -p "$(dirname "$dest")"
  cp "$icon" "$dest"
  chmod 0644 "$dest"
  echo "file $dest" >>"$manifest"
done

mkdir -p "$bindir"
ln -sfn "$launcher" "$link"
echo "link $link" >>"$manifest"

# Refresh menu and icon caches where the tools exist (missing tools are fine).
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database -q "$data/applications" 2>/dev/null || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q -t -f "$data/icons/hicolor" 2>/dev/null || true

echo "Installed Git Worktree Client into $target"
echo "  menu entry: $desktop"
echo "  command:    $link"
case ":$PATH:" in *":$bindir:"*) ;; *) echo "  note: $bindir is not on PATH; start it from the menu or with $launcher" ;; esac
echo "Settings: ${XDG_CONFIG_HOME:-$HOME/.config}/GitWorktreeClient/settings.json (kept by uninstall.sh)"
