#!/bin/sh
# Builds the macOS disk image from the signed portable zip, on Linux, without mounting anything (run by
# packaging/installers/macos.ps1 in the simplegit-dmg image, packaging/docker/dmg.Dockerfile):
#   1. unpacks the zip with Info-ZIP (modes and symlinks kept) and stages the volume: "Simple Git Desktop.app",
#      .VolumeIcon.icns (the app's icon) and .DS_Store (window layout, packaging/macos/dmg-layout.py);
#   2. makes an empty HFS+ volume file (mkfs.hfsplus: case-insensitive, not journaled, root 0755 owned by 0:0);
#   3. adds every folder, file and symlink with libdmg-hfsplus's hfsplus tool, in byte order of the path (so the
#      result does not depend on directory listing order), setting each mode; then the Applications symlink and the
#      root folder's custom-icon flag;
#   4. sets the volume UUID and the symlink modes (packaging/macos/hfs-finish.py), runs fsck.hfsplus;
#   5. compresses the volume into a UDIF image (libdmg-hfsplus's dmg tool, zlib level 9: UDZO).
# The clock is frozen at <epoch> (libfaketime) while the volume is written: every date in it is the commit time.
#
#   make-dmg.sh <zip> <out-dmg> <epoch> <volume-name> <volume-uuid> <report-file>
set -eu
zip=$1; out=$2; epoch=$3; volname=$4; uuid=$5; report=$6
here=$(cd "$(dirname "$0")" && pwd)
app_name='Simple Git Desktop.app'

: >"$report"
log() { printf '%s\n' "$*" | tee -a "$report"; }
fail() { log "FAIL: $*"; exit 1; }

# Work on the container's own filesystem: modes on a Windows bind mount are not real.
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export TZ=UTC
stamp=$(date -u -d "@$epoch" '+%Y-%m-%d %H:%M:%S')
frozen() { FAKETIME="$stamp" LD_PRELOAD=/usr/lib/x86_64-linux-gnu/faketime/libfaketime.so.1 "$@"; }
[ "$(frozen date -u '+%Y-%m-%d %H:%M:%S')" = "$stamp" ] || fail "libfaketime does not freeze the clock"

log "tools: libdmg-hfsplus $(cat /usr/local/share/libdmg-hfsplus.commit) (hfsplus, dmg);" \
    "$(dpkg-query -W -f '${Package} ${Version}' hfsprogs) (mkfs.hfsplus, fsck.hfsplus);" \
    "$(dpkg-query -W -f '${Package} ${Version}' libfaketime);" \
    "ds_store $(python3 -c 'import importlib.metadata as m; print(m.version("ds_store"))');" \
    "$(dpkg-query -W -f '${Package} ${Version}' unzip)"
log "volume: \"$volname\", dates $stamp UTC, UUID $uuid"

# 1. stage
unzip -q "$zip" -d "$work/unzip"
root=$(ls "$work/unzip")
[ "$(printf '%s\n' "$root" | wc -l)" -eq 1 ] || fail "the zip must hold one folder, found: $root"
[ -d "$work/unzip/$root/$app_name/Contents/MacOS" ] || fail "no \"$app_name\" in $root"
stage="$work/stage"
mkdir "$stage"
mv "$work/unzip/$root/$app_name" "$stage/"
log "zip: $(basename "$zip"): $root/$app_name (not carried: $(cd "$work/unzip/$root" && ls -A | tr '\n' ' ' | sed 's/ $//'))"
cp "$stage/$app_name/Contents/Resources/SimpleGitDesktop.icns" "$stage/.VolumeIcon.icns"
python3 "$here/dmg-layout.py" "$stage/.DS_Store" "$app_name"
chmod 0644 "$stage/.VolumeIcon.icns" "$stage/.DS_Store"

# 2. empty volume: the files' blocks (4 KiB), one block per symlink, 2% and 16 MiB for the B-trees and the bitmap.
blocks=$(find "$stage" -type f -printf '%s\n' | awk '{ b += int(($1 + 4095) / 4096) } END { print b + 0 }')
links=$(find "$stage" -type l | wc -l)
mib=$(( ((blocks + links + 1) * 4096 * 102 / 100 + 16 * 1048576 + 1048575) / 1048576 ))
volume="$work/volume.hfs"
truncate -s "${mib}M" "$volume"
frozen mkfs.hfsplus -v "$volname" -b 4096 -U 0 -G 0 -M 755 "$volume" >"$work/mkfs.log" 2>&1 || { cat "$work/mkfs.log" >>"$report"; fail "mkfs.hfsplus"; }
log "HFS+ volume: $mib MiB for $blocks file blocks and $((links + 1)) symlinks"

# 3. fill, in byte order of the path (parents before children)
hfs() { frozen hfsplus "$volume" "$@" >>"$work/hfsplus.log" 2>&1 || fail "hfsplus $*"; }
(cd "$stage" && find . -mindepth 1 | LC_ALL=C sort) >"$work/entries.txt"
dirs=0; files=0; symlinks=0
while IFS= read -r entry; do
  path="$stage/${entry#./}"
  rel="/${entry#./}"
  if [ -L "$path" ]; then
    hfs symlink "$rel" "$(readlink "$path")"; symlinks=$((symlinks + 1))
  elif [ -d "$path" ]; then
    hfs mkdir "$rel"; hfs chmod "$(stat -c %a "$path")" "$rel"; dirs=$((dirs + 1))
  elif [ -f "$path" ]; then
    hfs add "$path" "$rel"; hfs chmod "$(stat -c %a "$path")" "$rel"; files=$((files + 1))
  else
    fail "not a folder, file or symlink: $rel"
  fi
done <"$work/entries.txt"
hfs symlink /Applications /Applications
hfs attr / C
log "added $dirs folders, $files files, $((symlinks + 1)) symlinks (Applications -> /Applications); root: custom icon"
if grep -qiE 'error|not a file|no such|cannot|panic' "$work/hfsplus.log"; then
  grep -iE 'error|not a file|no such|cannot|panic' "$work/hfsplus.log" | head -n 20 >>"$report"; fail "hfsplus reported problems"
fi

# 4. finish and check the volume
python3 "$here/hfs-finish.py" "$volume" --volume-uuid "$uuid" --symlink-mode 0777 | tee -a "$report"
fsck.hfsplus -n -f "$volume" >"$work/fsck.log" 2>&1 || { cat "$work/fsck.log" >>"$report"; fail "fsck.hfsplus"; }
grep -q 'appears to be OK' "$work/fsck.log" || { cat "$work/fsck.log" >>"$report"; fail "fsck.hfsplus did not report the volume OK"; }
log "fsck.hfsplus: $(grep 'appears to be OK' "$work/fsck.log" | sed 's/^\*\* //')"

# 5. compress (UDZO: zlib level 9, 512-sector runs)
frozen dmg -c zlib -l 9 build "$volume" "$work/image.dmg" >"$work/dmg.log" 2>&1 || { tail -n 20 "$work/dmg.log" >>"$report"; fail "dmg build"; }
[ -s "$work/image.dmg" ] || fail "dmg build wrote nothing"
cp "$work/image.dmg" "$out"
log "dmg: $(basename "$out") $(wc -c <"$work/image.dmg") bytes from a $(wc -c <"$volume")-byte volume"
