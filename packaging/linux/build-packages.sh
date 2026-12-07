#!/bin/sh
# Writes the Linux installer packages with nFPM and checks them (run by packaging/installers/linux.ps1 in the
# gwc-nfpm image, packaging/docker/nfpm.Dockerfile):
#   build-packages.sh <archive.tar.gz> <archive-sha256> <out-dir> <stage-dir> <format>=<file name>=<version> ...
# <stage-dir> holds what linux.ps1 prepared: nfpm-<format>.yaml, changelog.yml, copyright, git-worktree-client.1,
# licence files. <version> is the package version as the format writes it (0.33.0, 0.33.0-1). Per format (deb, rpm,
# archlinux) the script
#   1. builds <out-dir>/<file name> with nFPM from the unpacked portable package;
#   2. reads name, version and architecture back from the package; unpacks it with the format's own tool (dpkg-deb,
#      rpm2cpio + cpio, tar --zstd), checks its own digests (md5sums, rpm -K, .MTREE), and checks that every file of
#      the portable package that is installed is in it with the same SHA-256 and mode, and nothing else but the
#      expected extra files (command symlink, man page, copyright/licences, changelog);
#   3. writes <stage-dir>/<format>.files.tsv (path, size, sha256, mode, kind) and <format>.{depends,recommends,suggests}.txt
#      read back from the package, for the manifest.
# Exits non-zero on the first problem and leaves no package behind for a format that failed.
set -eu
archive=$1; want_sha=$2; out=$3; stage=$4; shift 4
[ $# -gt 0 ] || { echo "no <format>=<file name>=<version> given" >&2; exit 2; }
fail() { echo "FAIL  $*" >&2; exit 1; }

have_sha=$(sha256sum "$archive" | cut -d' ' -f1)
[ "$have_sha" = "$want_sha" ] || fail "$archive: SHA-256 $have_sha, manifest says $want_sha"
echo "source: $(basename "$archive") (SHA-256 $have_sha)"
echo "nfpm $(nfpm --version 2>/dev/null | sed -n 's/^GitVersion: *//p')"

work=/work
rm -rf "$work"; mkdir -p "$work/unpack" "$work/gen"
tar -xzf "$archive" -C "$work/unpack"
[ "$(ls "$work/unpack" | wc -l)" -eq 1 ] || fail "the archive must have exactly one root folder"
mv "$work/unpack"/* "$work/payload"
# Debian policy 8.1: shared libraries are not executable. Same files otherwise.
cp -a "$work/payload" "$work/payload-deb"
find "$work/payload-deb/app" -type f -name '*.so' -exec chmod 0644 {} +
cp -R "$stage"/. "$work/gen/"
gzip -9n -c "$work/gen/git-worktree-client.1" >"$work/gen/git-worktree-client.1.gz"
gzip -9n -c "$work/gen/changelog" >"$work/gen/changelog.gz"

# What each package must contain: install path -> source file in the payload (or in gen/).
expected_files() {
  p=$1
  (cd "$p/app" && find . -type f | sed 's|^\./||' | LC_ALL=C sort) |
    while IFS= read -r f; do printf '/opt/git-worktree-client/app/%s\t%s\n' "$f" "$p/app/$f"; done
  printf '/opt/git-worktree-client/git-worktree-client\t%s\n' "$p/git-worktree-client"
  printf '/usr/share/applications/git-worktree-client.desktop\t%s\n' "$p/share/applications/git-worktree-client.desktop"
  (cd "$p/share/icons" && find . -type f | sed 's|^\./||' | LC_ALL=C sort) |
    while IFS= read -r f; do printf '/usr/share/icons/%s\t%s\n' "$f" "$p/share/icons/$f"; done
  printf '/usr/share/man/man1/git-worktree-client.1.gz\t%s\n' "$work/gen/git-worktree-client.1.gz"
}

# path size sha256 mode kind (symlinks: size and hash of the target text, like the portable package's manifest)
list_tree() {
  (cd "$1" && find . \( -type f -o -type l \) | sed 's|^\.||' | LC_ALL=C sort) | while IFS= read -r p; do
    f="$1$p"
    if [ -L "$f" ]; then
      t=$(readlink "$f")
      printf '%s\t%s\t%s\t%s\tsymlink\t%s\n' "$p" "$(printf '%s' "$t" | wc -c)" "$(printf '%s' "$t" | sha256sum | cut -d' ' -f1)" 0777 "$t"
    else
      printf '%s\t%s\t%s\t%04o\tfile\n' "$p" "$(stat -c %s "$f")" "$(sha256sum "$f" | cut -d' ' -f1)" "0$(stat -c %a "$f")"
    fi
  done
}

for spec in "$@"; do
  format=${spec%%=*}; rest=${spec#*=}; name=${rest%%=*}; version=${rest#*=}
  config="$work/gen/nfpm-$format.yaml"
  [ -f "$config" ] || fail "$config is missing"
  target="$out/$name"
  # Built and checked inside the container; copied to <out-dir> only when every check passed.
  tmp="$work/pkg-$format/$name"
  rm -rf "$work/pkg-$format"; mkdir -p "$work/pkg-$format"
  echo "=== $format: $name"
  (cd "$work" && nfpm package --config "$config" --packager "$format" --target "$tmp") >"$work/nfpm-$format.log" 2>&1 ||
    { cat "$work/nfpm-$format.log" >&2; fail "nfpm $format"; }
  [ -f "$tmp" ] || { cat "$work/nfpm-$format.log" >&2; fail "nfpm wrote no $tmp"; }
  expected="$work/expected-$format.tsv"
  if [ "$format" = deb ]; then expected_files "$work/payload-deb"; else expected_files "$work/payload"; fi >"$expected"

  x="$work/check-$format"; rm -rf "$x"; mkdir -p "$x/root"
  case "$format" in
    deb)
      identity="$(dpkg-deb -f "$tmp" Package) $(dpkg-deb -f "$tmp" Version) $(dpkg-deb -f "$tmp" Architecture)"
      [ "$identity" = "git-worktree-client $version amd64" ] || fail "deb: package says '$identity', expected 'git-worktree-client $version amd64'"
      dpkg-deb --info "$tmp" | sed 's/^/  /'
      dpkg-deb -x "$tmp" "$x/root"
      dpkg-deb -e "$tmp" "$x/control"
      (cd "$x/root" && md5sum --quiet -c "$x/control/md5sums") || fail "deb: md5sums do not match the files"
      for field in Depends Recommends Suggests; do
        dpkg-deb -f "$tmp" "$field" | tr ',' '\n' | sed 's/^ *//; /^$/d' >"$stage/$format.$(echo "$field" | tr 'A-Z' 'a-z').txt"
      done
      ;;
    rpm)
      identity=$(rpm -qp --qf '%{NAME} %{VERSION}-%{RELEASE} %{ARCH}' "$tmp" 2>/dev/null)
      [ "$identity" = "git-worktree-client $version x86_64" ] || fail "rpm: package says '$identity', expected 'git-worktree-client $version x86_64'"
      rpm -qp --info "$tmp" 2>/dev/null | sed 's/^/  /'
      rpm -K --nosignature "$tmp" | sed 's/^/  /'
      (cd "$x/root" && rpm2cpio "$tmp" | cpio -idm --quiet --no-absolute-filenames)
      rpm -qp --requires "$tmp" 2>/dev/null | grep -v '^rpmlib(' >"$stage/$format.depends.txt" || true
      rpm -qp --recommends "$tmp" 2>/dev/null >"$stage/$format.recommends.txt" || true
      rpm -qp --suggests "$tmp" 2>/dev/null >"$stage/$format.suggests.txt" || true
      # Directories the package owns: its own, never shared system ones.
      echo "  owned directories:"; rpm -qp --dump "$tmp" 2>/dev/null | awk '$5 ~ /^040/ {print "    " $1}'
      ;;
    archlinux)
      # nFPM writes .PKGINFO and .MTREE last, files without owner names (namcap: "owned by 0:0") and symlinks with
      # mode 0. Repack the same entries the way makepkg does: metadata first, root:root, symlinks 0777, every
      # mtime the build date, zstd. The .MTREE (paths, modes, sizes, digests) is unchanged.
      r="$work/repack"; rm -rf "$r"; mkdir -p "$r"
      tar --zstd -xpf "$tmp" -C "$r"
      built=$(sed -n 's/^builddate = //p' "$r/.PKGINFO")
      (cd "$r" && { printf '%s\n' .PKGINFO .MTREE; find . -mindepth 1 ! -name .PKGINFO ! -name .MTREE | sed 's|^\./||' | LC_ALL=C sort; }) >"$work/repack.list"
      (cd "$r" && tar --create --format=gnu --no-recursion --owner=root:0 --group=root:0 --mtime="@$built" -T "$work/repack.list") |
        zstd -q -19 -T1 -c >"$tmp.repacked" || fail "archlinux: repacking"
      mv -f "$tmp.repacked" "$tmp"; rm -rf "$r"
      odd=$(tar --zstd -tvf "$tmp" | awk '$2 != "root/root"' | head -n 3)
      [ -z "$odd" ] || fail "archlinux: entries not owned by root/root: $odd"
      [ "$(tar --zstd -tf "$tmp" | head -n 2 | tr '\n' ' ')" = ".PKGINFO .MTREE " ] || fail "archlinux: .PKGINFO and .MTREE are not first"
      tar --zstd -xf "$tmp" -C "$x/root"
      identity="$(sed -n 's/^pkgname = //p' "$x/root/.PKGINFO") $(sed -n 's/^pkgver = //p' "$x/root/.PKGINFO") $(sed -n 's/^arch = //p' "$x/root/.PKGINFO")"
      [ "$identity" = "git-worktree-client $version x86_64" ] || fail "archlinux: .PKGINFO says '$identity', expected 'git-worktree-client $version x86_64'"
      sed 's/^/  /' "$x/root/.PKGINFO"
      sed -n 's/^depend = //p' "$x/root/.PKGINFO" >"$stage/$format.depends.txt"
      : >"$stage/$format.recommends.txt"
      sed -n 's/^optdepend = //p' "$x/root/.PKGINFO" >"$stage/$format.suggests.txt"
      # The .MTREE digests against the files.
      zcat "$x/root/.MTREE" | awk '/sha256digest=/ { for (i = 2; i <= NF; i++) if ($i ~ /^sha256digest=/) { sub(/^sha256digest=/, "", $i); print $i "  " $1 } }' |
        (cd "$x/root" && sha256sum --quiet -c -) || fail "archlinux: .MTREE digests do not match the files"
      rm -f "$x/root/.PKGINFO" "$x/root/.MTREE" "$x/root/.BUILDINFO" "$x/root/.INSTALL"
      ;;
    *) fail "unknown format $format" ;;
  esac

  list_tree "$x/root" >"$stage/$format.files.tsv"
  # Every expected file with the same content and mode as in the portable package.
  problems=0
  while IFS="$(printf '\t')" read -r path source; do
    line=$(awk -F '\t' -v p="$path" '$1 == p' "$stage/$format.files.tsv")
    if [ -z "$line" ]; then echo "  missing: $path"; problems=$((problems + 1)); continue; fi
    sha=$(printf '%s' "$line" | cut -f3); mode=$(printf '%s' "$line" | cut -f4)
    [ "$sha" = "$(sha256sum "$source" | cut -d' ' -f1)" ] || { echo "  content differs: $path"; problems=$((problems + 1)); }
    [ "$mode" = "$(printf '%04o' "0$(stat -c %a "$source")")" ] || { echo "  mode $mode differs from the source's: $path"; problems=$((problems + 1)); }
  done <"$expected"
  # The command symlink.
  link=$(awk -F '\t' '$1 == "/usr/bin/git-worktree-client" && $5 == "symlink" {print $6}' "$stage/$format.files.tsv")
  [ "$link" = /opt/git-worktree-client/git-worktree-client ] || { echo "  /usr/bin/git-worktree-client is not a symlink to the launcher (${link:-missing})"; problems=$((problems + 1)); }
  # Nothing else but licence files.
  cut -f1 "$expected" | LC_ALL=C sort >"$x/expected-paths"
  extra=$(cut -f1 "$stage/$format.files.tsv" | LC_ALL=C sort | comm -23 - "$x/expected-paths" |
    grep -v -e '^/usr/bin/git-worktree-client$' -e '^/usr/share/doc/git-worktree-client/' -e '^/usr/share/licenses/git-worktree-client/' || true)
  [ -z "$extra" ] || { echo "$extra" | sed 's/^/  unexpected: /'; problems=$((problems + 1)); }
  licences=$(cut -f1 "$stage/$format.files.tsv" | grep -e '^/usr/share/doc/git-worktree-client/' -e '^/usr/share/licenses/git-worktree-client/' | tr '\n' ' ')
  [ -n "$licences" ] || { echo "  no licence files"; problems=$((problems + 1)); }
  [ "$problems" -eq 0 ] || fail "$format: $problems problem(s) in $name"
  echo "  contents: $(($(wc -l <"$expected") - 1)) files of the portable package (same SHA-256 and mode$([ "$format" = deb ] && echo ', shared libraries 0644')), man page, command symlink, $licences"
  echo "  depends: $(tr '\n' ';' <"$stage/$format.depends.txt" | sed 's/;$//; s/;/; /g')"

  sha=$(sha256sum "$tmp" | cut -d' ' -f1)
  rm -f "$target"
  partial="$target.partial"
  trap 'rm -f "$partial"' EXIT
  cp "$tmp" "$partial" && mv -f "$partial" "$target"
  trap - EXIT
  [ "$(sha256sum "$target" | cut -d' ' -f1)" = "$sha" ] || fail "$target: copy differs"
  rm -rf "$work/pkg-$format" "$x"
  echo "  -> $name ($(stat -c %s "$target") bytes, SHA-256 $sha)"
done
