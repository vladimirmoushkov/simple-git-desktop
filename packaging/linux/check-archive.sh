#!/bin/sh
# Static check of the Linux package with GNU tar (run by build.ps1 in the gwc-packager image):
# lists the archive, requires owner 0/0, 0755 on the executables, launcher, scripts and every ELF file, 0644 on
# everything else, and reports each ELF file's type (and whether it is stripped).
#   check-archive.sh <package.tar.gz> <root-folder-name>
set -eu
pkg=$1; root=$2
listing=$(mktemp)
tar --numeric-owner -tvzf "$pkg" >"$listing"
cat "$listing"
echo "----"
problems=0
note() { echo "PROBLEM: $*"; problems=$((problems + 1)); }

# Extract to look at file types.
x=$(mktemp -d)
tar -xzf "$pkg" -C "$x"

while read -r perms owner size day time path; do
  case "$owner" in 0/0) ;; *) note "owner $owner: $path" ;; esac
  case "$perms" in d*) [ "$perms" = drwxr-xr-x ] || note "directory mode $perms: $path"; continue ;; esac
  rel=${path#"$root/"}
  want=-rw-r--r--
  case "$rel" in
    git-worktree-client|install.sh|uninstall.sh|app/GitWorktreeClient) want=-rwxr-xr-x ;;
  esac
  if [ -f "$x/$path" ] && [ "$(head -c 4 "$x/$path" | od -An -tx1 | tr -d ' ')" = 7f454c46 ]; then want=-rwxr-xr-x; fi
  [ "$perms" = "$want" ] || note "$rel is $perms, expected $want"
done <"$listing"

for required in git-worktree-client install.sh uninstall.sh app/GitWorktreeClient README.txt \
                share/applications/git-worktree-client.desktop; do
  [ -f "$x/$root/$required" ] || note "missing $required"
done
[ -x "$x/$root/app/GitWorktreeClient" ] || note "app/GitWorktreeClient is not executable after extraction"

echo "ELF files:"
find "$x/$root" -type f | LC_ALL=C sort | while IFS= read -r f; do
  if [ "$(head -c 4 "$f" | od -An -tx1 | tr -d ' ')" = 7f454c46 ]; then
    printf '  %-48s %s\n' "${f#"$x/$root/"}" "$(file -b "$f" | sed 's/BuildID\[[^]]*\]=[0-9a-f]*, //')"
  fi
done
rm -rf "$x" "$listing"
if [ "$problems" -ne 0 ]; then echo "archive check: $problems problem(s)"; exit 1; fi
echo "archive check: OK (owners 0/0; executables, launcher, scripts and ELF files 0755; other files 0644)"
