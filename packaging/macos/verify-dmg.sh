#!/bin/sh
# Reads the disk image back with tools that did not write it and compares everything with the signed zip (run by
# packaging/installers/macos.ps1 in the simplegit-dmg image, in a fresh container after make-dmg.sh):
#   1. read-dmg.py (this folder; standard-library Python): UDIF structure and checksums, the partition map, the HFS+
#      volume (B-trees, catalog, allocation bitmap); extracts the tree and the raw HFS+ partition;
#   2. dmg2img decompresses the image on its own: its HFS+ partition must be byte-identical to read-dmg's, and
#      fsck.hfsplus (Apple's fsck_hfs, Linux port) must find that volume OK;
#   3. 7-Zip tests every checksum, lists the volume and extracts it;
#   4. check-dmg.py compares the zip with read-dmg's listing, 7-Zip's listing and both extracted trees;
#   5. check-seal.py verifies the bundle's signature and seal in both extracted trees; rcodesign must parse the main
#      executable's signature.
#
#   verify-dmg.sh <dmg> <zip> <epoch> <volume-name> <listing-json-out> <report-file>
set -eu
dmg=$1; zip=$2; epoch=$3; volname=$4; listing=$5; report=$6
here=$(cd "$(dirname "$0")" && pwd)
app_name='Simple Git Desktop.app'

: >"$report"
log() { printf '%s\n' "$*" | tee -a "$report"; }
fail() { log "FAIL: $*"; exit 1; }
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

log "readers: read-dmg.py (Python $(python3 -c 'import platform; print(platform.python_version())')); $(7z i | sed -n 's/^\(7-Zip [^ ]*\).*/\1/p' | head -n 1);" \
    "$(dpkg-query -W -f '${Package} ${Version}' dmg2img); $(dpkg-query -W -f '${Package} ${Version}' hfsprogs) (fsck.hfsplus);" \
    "$(rcodesign --version)"
log "image: $(basename "$dmg") $(wc -c <"$dmg") bytes, sha256 $(sha256sum "$dmg" | cut -d' ' -f1)"
log "zip:   $(basename "$zip") $(wc -c <"$zip") bytes, sha256 $(sha256sum "$zip" | cut -d' ' -f1)"

# 1. independent reader
log '--- read-dmg.py'
if python3 -I "$here/read-dmg.py" "$dmg" --json "$listing" --extract "$work/read" --volume-out "$work/read.hfs" >"$work/read.txt" 2>&1; then
  cat "$work/read.txt" | tee -a "$report"
else
  cat "$work/read.txt" | tee -a "$report"; fail "read-dmg.py"
fi
partition_sha=$(python3 -I -c 'import json, sys; print(json.load(open(sys.argv[1]))["partitionSha256"])' "$listing")

# 2. dmg2img + fsck.hfsplus
log '--- dmg2img, fsck.hfsplus'
dmg2img -s "$dmg" "$work/disk.img" >"$work/dmg2img.txt" 2>&1 || { cat "$work/dmg2img.txt" >>"$report"; fail "dmg2img"; }
python3 -I - "$listing" "$work/disk.img" "$work/dmg2img.hfs" <<'EOF'
import json, sys
listing = json.load(open(sys.argv[1]))
(start, length), = [(p[2], p[3]) for p in listing['partitionMap'] if p[0] in ('Apple_HFS', 'Apple_HFSX')]
with open(sys.argv[2], 'rb') as disk, open(sys.argv[3], 'wb') as out:
    disk.seek(start * 512)
    out.write(disk.read(length * 512))
EOF
dmg2img_sha=$(sha256sum "$work/dmg2img.hfs" | cut -d' ' -f1)
[ "$dmg2img_sha" = "$partition_sha" ] || fail "dmg2img's HFS+ partition ($dmg2img_sha) differs from read-dmg's ($partition_sha)"
log "dmg2img: disk image $(wc -c <"$work/disk.img") bytes; HFS+ partition identical to read-dmg's (sha256 $dmg2img_sha)"
fsck.hfsplus -n -f "$work/dmg2img.hfs" >"$work/fsck.txt" 2>&1 || { cat "$work/fsck.txt" | tee -a "$report"; fail "fsck.hfsplus"; }
grep -q 'appears to be OK' "$work/fsck.txt" || { cat "$work/fsck.txt" | tee -a "$report"; fail "fsck.hfsplus did not report the volume OK"; }
sed -n 's/^\*\* \(Checking .*\)/  fsck.hfsplus: \1/p; s/^\*\* \(The volume .*\)/  fsck.hfsplus: \1/p' "$work/fsck.txt" | tee -a "$report"

# 3. 7-Zip
log '--- 7-Zip'
7z t "$dmg" >"$work/7z-test.txt" 2>&1 || { tail -n 20 "$work/7z-test.txt" >>"$report"; fail "7z t"; }
grep -q '^Everything is Ok' "$work/7z-test.txt" || { tail -n 20 "$work/7z-test.txt" >>"$report"; fail "7z t: not OK"; }
log "7z t: $(grep -E '^(Files|Folders|Size):' "$work/7z-test.txt" | tr '\n' ' ')- Everything is Ok"
7z l -slt "$dmg" >"$work/7z-list.txt" 2>&1 || fail "7z l"
sed -n '/^--$/,/^----------$/{/^-*$/d;p;}' "$work/7z-list.txt" | sed 's/^/  7z l: /' | tee -a "$report"
# 7-Zip refuses to write a link to an absolute path: extract everything else, read that link's target as data.
# -snld: 7-Zip also calls the links in Contents/Resources/app "dangerous" (../../MacOS/<library>: they climb two
# levels, though they stay inside the bundle); check-dmg.py compares every link with the zip.
7z x -snl -snld -o"$work/7z" "$dmg" "-x!$volname/Applications" >"$work/7z-x.txt" 2>&1 || { tail -n 20 "$work/7z-x.txt" >>"$report"; fail "7z x"; }
applications=$(7z e -so "$dmg" "$volname/Applications" 2>/dev/null) || fail "7z e: cannot read the Applications link"

# 4. compare with the zip
log '--- comparison with the zip'
python3 -I "$here/check-dmg.py" --zip "$zip" --listing "$listing" --sevenzip-listing "$work/7z-list.txt" \
    --tree "read-dmg=$work/read" --tree "7-Zip=$work/7z/$volname" --epoch "$epoch" --volume-name "$volname" \
    --app-name "$app_name" --applications-target "$applications" >"$work/check.txt" 2>&1 \
  && cat "$work/check.txt" | tee -a "$report" \
  || { cat "$work/check.txt" | tee -a "$report"; fail "check-dmg.py"; }

# 5. signature and seal of the bundle as it comes out of the image
log '--- signature and seal'
for tree in "read-dmg=$work/read" "7-Zip=$work/7z/$volname"; do
  name=${tree%%=*}; bundle="${tree#*=}/$app_name"
  if python3 -I "$here/check-seal.py" "$bundle" >"$work/seal.txt" 2>&1; then
    log "check-seal.py ($name tree): $(tail -n 1 "$work/seal.txt")"
  else
    cat "$work/seal.txt" | tee -a "$report"; fail "check-seal.py on the $name tree"
  fi
done
exe=$(python3 -I -c "import plistlib,sys;print(plistlib.load(open(sys.argv[1],'rb'))['CFBundleExecutable'])" "$work/7z/$volname/$app_name/Contents/Info.plist")
rcodesign print-signature-info "$work/7z/$volname/$app_name/Contents/MacOS/$exe" >"$work/siginfo.txt" 2>&1 || fail "rcodesign cannot read the main executable's signature"
grep -E 'identifier|flags|cdhash' "$work/siginfo.txt" | head -n 8 | sed 's/^/  rcodesign: /' | tee -a "$report"
log "verified: $(basename "$dmg")"
