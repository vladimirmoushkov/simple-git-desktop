#!/bin/sh
# Finishes the macOS package of the Rust edition on a Mac, with the Mac's own tools (run by packaging/build.ps1
# -Edition rust on macOS; no Docker, no rcodesign). The Rust app is one arm64 Mach-O, so there is nothing to thin or
# to move, unlike the .NET bundle (packaging/macos/sign-and-zip.sh).
#   1. checks that the bundle holds exactly one Mach-O, the executable, and that it is arm64-only;
#   2. sets LSMinimumSystemVersion to that executable's minos, sets modes (directories and the executable 0755, other
#      files 0644);
#   3. ad-hoc signs the bundle with codesign and verifies it (--deep --strict);
#   4. zips with Info-ZIP (ordered entries, Unix modes and symlinks kept, every mtime = epoch), unzips into a fresh
#      folder, verifies the signature again and starts the unzipped executable with --version.
#
#   macos-sign-and-zip.sh <stage-dir> <out-zip> <epoch> <report-file>
# <stage-dir> holds exactly one folder, which holds "Simple Git Desktop.app" (and README.txt).
set -eu
# SGD_TRACE=1 (build.ps1 sets it) writes every command to the log, which build.ps1 prints when the script fails.
[ -z "${SGD_TRACE:-}" ] || set -x
# Say how the script ended, whatever the way: a script that stops silently once left no zip behind and no message.
trap 'status=$?; echo "$(basename "$0"): exit status $status" >&2; exit $status' EXIT
stage=$1; out=$2; epoch=$3; report=$4

: >"$report"
log() { printf '%s\n' "$*" | tee -a "$report"; }
fail() { log "FAIL: $*"; exit 1; }

work=$(mktemp -d)
trap 'status=$?; rm -rf "$work"; echo "$(basename "$0"): exit status $status" >&2; exit $status' EXIT
ditto "$stage" "$work"
root=$(ls "$work")
[ "$(printf '%s\n' "$root" | wc -l | tr -d ' ')" -eq 1 ] || fail "stage must hold one folder, found: $root"
app="$work/$root/Simple Git Desktop.app"
[ -d "$app/Contents/MacOS" ] || fail "no bundle at $app"
log "bundle: $root/Simple Git Desktop.app, macOS $(sw_vers -productVersion), $(codesign --version 2>&1 | head -n 1)"

exe=SimpleGitDesktop
machos=$(find "$app" -type f | while IFS= read -r f; do
  # (*Mach-O*) with its own opening parenthesis: macOS's bash 3.2 cannot parse a bare `pattern)` inside $( ).
  case "$(file -b "$f")" in (*Mach-O*) printf '%s\n' "$f" ;; esac
done)
[ "$machos" = "$app/Contents/MacOS/$exe" ] || fail "the bundle must hold exactly one Mach-O, Contents/MacOS/$exe; found: $machos"
archs=$(lipo -archs "$app/Contents/MacOS/$exe")
[ "$archs" = arm64 ] || fail "$exe is not arm64-only (archs: $archs)"
minos=$(otool -l "$app/Contents/MacOS/$exe" | awk '/cmd LC_BUILD_VERSION/{b=1} b&&/minos/{print $2; exit} /cmd LC_VERSION_MIN_MACOSX/{v=1} v&&/version/{print $2; exit}')
[ -n "$minos" ] || fail "no minimum macOS version in $exe"
log "Mach-O: $exe $archs, minos $minos; linked libraries:"
otool -L "$app/Contents/MacOS/$exe" | tail -n +2 | sed 's/^[[:space:]]*/  /; s/ (compatibility.*//' | tee -a "$report"

plist="$app/Contents/Info.plist"
for f in "$plist" "$work/$root/README.txt"; do
  [ -f "$f" ] || continue
  sed "s/@MIN_MACOS@/$minos/g" "$f" >"$f.new" && mv "$f.new" "$f"
done
! grep -q '@MIN_MACOS@' "$plist" || fail "LSMinimumSystemVersion was not set"
plutil -lint "$plist" | tee -a "$report"
for key in CFBundleIdentifier CFBundleExecutable CFBundleShortVersionString CFBundleVersion LSMinimumSystemVersion CFBundleIconFile; do
  log "Info.plist $key = $(/usr/libexec/PlistBuddy -c "Print :$key" "$plist")"
done
[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$plist")" = "$exe" ] || fail "CFBundleExecutable is not $exe"
[ -f "$app/Contents/Resources/SimpleGitDesktop.icns" ] || fail "icon missing"
[ -f "$app/Contents/Resources/licenses/LICENSE" ] || fail "licenses missing"

find "$app" -type d -exec chmod 0755 {} +
find "$app" -type f -exec chmod 0644 {} +
chmod 0755 "$app/Contents/MacOS/$exe"
find "$work/$root" -maxdepth 1 -type f -exec chmod 0644 {} +

log "signing (ad-hoc)"
codesign --force --sign - --timestamp=none "$app" >"$work/sign.log" 2>&1 || { cat "$work/sign.log" >>"$report"; cat "$work/sign.log"; fail "codesign"; }
codesign --verify --deep --strict --verbose=2 "$app" >"$work/verify.log" 2>&1 || { cat "$work/verify.log" >>"$report"; cat "$work/verify.log"; fail "codesign --verify"; }
codesign -dvv "$app" 2>&1 | grep -E '^(Identifier|Format|CodeDirectory|Signature|TeamIdentifier|Sealed Resources)' | sed 's/^/  /' | tee -a "$report"
log "signature verified: $(grep -E 'valid on disk|satisfies' "$work/verify.log" | tr '\n' ';')"

stamp=$(TZ=UTC date -r "$epoch" +%Y%m%d%H%M.%S)
find "$work/$root" -exec env TZ=UTC touch -h -t "$stamp" {} +
tmpzip="$work/package.zip"
(cd "$work" && find "$root" | LC_ALL=C sort | zip -X -y -9 -q "$tmpzip" -@)
mkdir -p "$(dirname "$out")"
cp "$tmpzip" "$out"
log "zip: $(basename "$out") $(wc -c <"$tmpzip" | tr -d ' ') bytes"

# Round trip: the zip as a user gets it, unpacked with ditto (what Finder does), verified and started.
check="$work/unzipped"
mkdir "$check"
ditto -x -k "$tmpzip" "$check"
capp="$check/$root/Simple Git Desktop.app"
[ -x "$capp/Contents/MacOS/$exe" ] || fail "executable bit lost in the zip"
codesign --verify --deep --strict --verbose=2 "$capp" >"$work/verify2.log" 2>&1 || { cat "$work/verify2.log"; fail "the unzipped bundle does not verify"; }
log "unzipped bundle verifies"
started=$("$capp/Contents/MacOS/$exe" --version) || fail "the unzipped $exe --version failed (exit $?)"
log "unzipped $exe --version: $started"
case "$started" in "Simple Git Desktop "*) ;; *) fail "unexpected --version output: $started" ;; esac
