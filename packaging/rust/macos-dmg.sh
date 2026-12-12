#!/bin/sh
# Builds the disk image of the Rust edition's macOS package on a Mac, with hdiutil (run by packaging/build.ps1
# -Edition rust on macOS): an HFS+ volume holding "Simple Git Desktop.app" exactly as in the signed zip, an
# Applications link and the app icon as the volume icon, compressed into a read-only image (UDZO, zlib level 9).
# Then attaches the image read-only, verifies the bundle inside and starts it with --version.
# (The C# edition's image is built without mounting, on Linux, with a window layout: packaging/macos/make-dmg.sh. A
# window layout needs Finder's scripting, which a build should not depend on, so this image opens as a plain list.)
#
#   macos-dmg.sh <signed-zip> <out-dmg> <epoch> <volume-name> <report-file>
set -eu
# SGD_TRACE=1 (build.ps1 sets it) writes every command to the log, which build.ps1 prints when the script fails.
[ -z "${SGD_TRACE:-}" ] || set -x
# Say how the script ended, whatever the way: a script that stops silently once left no zip behind and no message.
trap 'status=$?; echo "$(basename "$0"): exit status $status" >&2; exit $status' EXIT
zip=$1; out=$2; epoch=$3; volume=$4; report=$5

: >"$report"
log() { printf '%s\n' "$*" | tee -a "$report"; }
fail() { log "FAIL: $*"; exit 1; }

work=$(mktemp -d)
mount="$work/mnt"
attached=""
cleanup() {
  if [ -n "$attached" ]; then hdiutil detach "$attached" -quiet 2>/dev/null || hdiutil detach "$attached" -force -quiet 2>/dev/null || true; fi
  rm -rf "$work"
}
trap 'status=$?; cleanup; echo "$(basename "$0"): exit status $status" >&2; exit $status' EXIT

detach() {
  n=0
  until hdiutil detach "$attached" -quiet 2>/dev/null; do
    n=$((n + 1)); [ "$n" -lt 8 ] || { hdiutil detach "$attached" -force -quiet || fail "cannot detach $attached"; break; }
    sleep 2
  done
  attached=""
}

mkdir "$work/unzipped" "$work/vol" "$mount"
ditto -x -k "$zip" "$work/unzipped"
root=$(ls "$work/unzipped")
app="$work/unzipped/$root/Simple Git Desktop.app"
[ -d "$app" ] || fail "no app in $zip"
ditto "$app" "$work/vol/Simple Git Desktop.app"
ln -s /Applications "$work/vol/Applications"
cp "$app/Contents/Resources/SimpleGitDesktop.icns" "$work/vol/.VolumeIcon.icns"
stamp=$(TZ=UTC date -r "$epoch" +%Y%m%d%H%M.%S)
find "$work/vol" -exec env TZ=UTC touch -h -t "$stamp" {} +

rw="$work/rw.dmg"
hdiutil create -quiet -srcfolder "$work/vol" -volname "$volume" -fs HFS+ -format UDRW -ov "$rw" || fail "hdiutil create"
hdiutil attach "$rw" -quiet -nobrowse -noautoopen -mountpoint "$mount" || fail "hdiutil attach (read-write)"
attached="$mount"
# The root folder's custom-icon flag (kHasCustomIcon) makes Finder show .VolumeIcon.icns.
if command -v SetFile >/dev/null 2>&1; then SetFile -a C "$mount" || fail "SetFile -a C"; else
  log "SetFile is not installed (Xcode Command Line Tools): the volume icon flag is set with xattr instead"
  # FinderInfo is 32 bytes; the big-endian Finder flags at offset 8 get kHasCustomIcon (0x0400).
  xattr -wx com.apple.FinderInfo 0000000000000000040000000000000000000000000000000000000000000000 "$mount" || fail "could not set the custom-icon flag"
fi
detach

rm -f "$out"
mkdir -p "$(dirname "$out")"
hdiutil convert "$rw" -quiet -format UDZO -imagekey zlib-level=9 -o "$out" || fail "hdiutil convert"
log "image: $(basename "$out") $(wc -c <"$out" | tr -d ' ') bytes"
hdiutil verify "$out" >"$work/verify.log" 2>&1 || { cat "$work/verify.log"; fail "hdiutil verify"; }
log "hdiutil verify: $(grep -i checksum "$work/verify.log" | tail -n 1)"

# Read it back the way a user does: attached read-only, the app inside verified and started.
hdiutil attach "$out" -quiet -readonly -nobrowse -noautoopen -mountpoint "$mount" || fail "hdiutil attach (read-only)"
attached="$mount"
log "volume: $(find "$mount" -mindepth 1 -maxdepth 1 -exec basename {} \; | sort | tr '\n' ' ')"
[ -L "$mount/Applications" ] && [ "$(readlink "$mount/Applications")" = /Applications ] || fail "the Applications link is wrong"
cmp -s "$mount/.VolumeIcon.icns" "$app/Contents/Resources/SimpleGitDesktop.icns" || fail ".VolumeIcon.icns differs from the app icon"
codesign --verify --deep --strict --verbose=2 "$mount/Simple Git Desktop.app" 2>&1 | tee -a "$report"
started=$("$mount/Simple Git Desktop.app/Contents/MacOS/SimpleGitDesktop" --version) || fail "--version from the image failed"
log "from the image, --version: $started"
detach
