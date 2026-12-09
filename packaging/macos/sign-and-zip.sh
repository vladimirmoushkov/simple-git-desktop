#!/bin/sh
# Finishes the macOS package on Linux (run by packaging/build.ps1 inside the simplegit-packager image, or natively where
# rcodesign, llvm-lipo, llvm-otool, file, zip, unzip and python3 are on PATH):
#   1. thins universal Mach-O files to arm64 and fails unless every Mach-O is arm64-only;
#   2. sets LSMinimumSystemVersion to the highest minos of all Mach-O files;
#   3. sets modes (dirs and Mach-O 0755, other files 0644), ad-hoc signs the bundle with rcodesign
#      (every Mach-O, then the bundle seal: _CodeSignature/CodeResources and the main executable);
#   4. verifies, zips with Info-ZIP (ordered entries, Unix modes and symlinks kept, every mtime = epoch),
#      unzips into a fresh folder and verifies again.
#
#   sign-and-zip.sh <stage-dir> <out-zip> <epoch> <report-file>
# <stage-dir> holds exactly one folder, which holds "Simple Git Desktop.app" (and README.txt).
set -eu
stage=$1; out=$2; epoch=$3; report=$4
here=$(cd "$(dirname "$0")" && pwd)

: >"$report"
log() { printf '%s\n' "$*" | tee -a "$report"; }
fail() { log "FAIL: $*"; exit 1; }

# Work on the container's own filesystem: modes on a Windows bind mount are not real.
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp -R "$stage"/. "$work"/
root=$(ls "$work")
[ "$(printf '%s\n' "$root" | wc -l)" -eq 1 ] || fail "stage must hold one folder, found: $root"
app="$work/$root/Simple Git Desktop.app"
[ -d "$app/Contents/MacOS" ] || fail "no bundle at $app"
log "rcodesign: $(rcodesign --version)"
log "bundle: $root/Simple Git Desktop.app"

machos="$work/machos.txt"
: >"$machos"
find "$app" -type f | LC_ALL=C sort | while IFS= read -r f; do
  case "$(file -b "$f")" in
    *Mach-O*) printf '%s\n' "$f" >>"$machos" ;;
  esac
done
count=$(wc -l <"$machos")
log "Mach-O files: $count"
[ "$count" -gt 0 ] || fail "no Mach-O files found"

minos=0.0
while IFS= read -r f; do
  rel=${f#"$app/"}
  archs=$(llvm-lipo -archs "$f" | tr -s " \t" " " | sed "s/^ //; s/ $//")
  if [ "$archs" != "arm64" ]; then
    case " $archs " in
      *" arm64 "*) llvm-lipo "$f" -thin arm64 -output "$f.thin" && mv "$f.thin" "$f"
                   log "thinned to arm64 (was: $archs): $rel" ;;
      *) fail "$rel has no arm64 code (archs: $archs)" ;;
    esac
  fi
  archs=$(llvm-lipo -archs "$f" | tr -s " \t" " " | sed "s/^ //; s/ $//")
  [ "$archs" = "arm64" ] || fail "$rel is not arm64-only after thinning: $archs"
  fileinfo=$(file -b "$f")
  case "$fileinfo" in *arm64*) ;; *) fail "file(1) does not report arm64 for $rel: $fileinfo" ;; esac
  # minos from LC_BUILD_VERSION (or LC_VERSION_MIN_MACOSX "version")
  this=$(llvm-otool -l "$f" | awk '/cmd LC_BUILD_VERSION/{b=1} b&&/minos/{print $2; exit} /cmd LC_VERSION_MIN_MACOSX/{v=1} v&&/version/{print $2; exit}')
  [ -n "$this" ] || this=0.0
  minos=$(printf '%s\n%s\n' "$minos" "$this" | sort -t. -k1,1n -k2,2n -k3,3n | tail -n1)
  printf '  %-60s %s minos %s\n' "$rel" "$archs" "$this" >>"$report"
done <"$machos"
log "every Mach-O is arm64-only; highest minos: $minos"

plist="$app/Contents/Info.plist"
for f in "$plist" "$work/$root"/README.txt; do [ -f "$f" ] && sed -i "s/@MIN_MACOS@/$minos/g" "$f"; done
! grep -q '@MIN_MACOS@' "$plist" || fail "LSMinimumSystemVersion was not set"
python3 - "$plist" <<'EOF' | tee -a "$report"
import plistlib, sys
with open(sys.argv[1], 'rb') as f:
    p = plistlib.load(f)
for key in ('CFBundleIdentifier', 'CFBundleExecutable', 'CFBundleShortVersionString', 'CFBundleVersion',
            'LSMinimumSystemVersion', 'NSHighResolutionCapable', 'CFBundleIconFile'):
    print(f"Info.plist {key} = {p[key]}")
for key in ('CFBundleDocumentTypes', 'CFBundleURLTypes'):
    assert key not in p, key
print("Info.plist: no document or URL types")
EOF
exe=$(python3 -c "import plistlib,sys;print(plistlib.load(open(sys.argv[1],'rb'))['CFBundleExecutable'])" "$plist")
[ -f "$app/Contents/MacOS/$exe" ] || fail "CFBundleExecutable $exe is missing"
[ -f "$app/Contents/Resources/SimpleGitDesktop.icns" ] || fail "icon missing"

# Contents/MacOS is a nested-code location: Apple's sealing rules (and rcodesign) expect only Mach-O code there.
# The .NET assemblies, .json files and licenses move to Contents/Resources/app (sealed as resources) and are
# reached through relative symlinks in MacOS/, so the runtime still finds everything next to the executable.
mkdir -p "$app/Contents/Resources/app"
moved=0
for f in "$app/Contents/MacOS"/* "$app/Contents/MacOS"/.[!.]*; do
  [ -e "$f" ] || continue
  name=$(basename "$f")
  if [ -f "$f" ] && grep -qxF "$f" "$machos"; then continue; fi
  mv "$f" "$app/Contents/Resources/app/$name"
  ln -s "../Resources/app/$name" "$app/Contents/MacOS/$name"
  moved=$((moved + 1))
done
log "moved $moved non-code entries to Contents/Resources/app (symlinked from Contents/MacOS)"

# The .NET app host resolves the main assembly's path through its symlink (realpath), so the runtime takes
# Contents/Resources/app as the app folder and looks there for libhostfxr, libhostpolicy, libcoreclr and every native
# library. Without these links the app stopped at once on a Mac: "You must install .NET to run this application"
# (found by the 0.34.0 release smoke test, the first start of the package on a Mac). Each Mach-O in MacOS except the
# executable gets a relative symlink in Resources/app, sealed as a symlink like the ones in MacOS.
linked=0
while IFS= read -r f; do
  case "$f" in "$app/Contents/MacOS/"*) ;; *) continue ;; esac
  rel=${f#"$app/Contents/MacOS/"}
  case "$rel" in */*) fail "Mach-O in a subfolder of Contents/MacOS: $rel" ;; esac
  [ "$rel" = "$exe" ] && continue
  [ ! -e "$app/Contents/Resources/app/$rel" ] && [ ! -L "$app/Contents/Resources/app/$rel" ] ||
    fail "Contents/Resources/app/$rel already exists"
  ln -s "../../MacOS/$rel" "$app/Contents/Resources/app/$rel"
  linked=$((linked + 1))
done <"$machos"
for lib in libhostfxr.dylib libhostpolicy.dylib libcoreclr.dylib; do
  [ -f "$app/Contents/Resources/app/$lib" ] || fail "Contents/Resources/app/$lib does not lead to the library"
done
log "linked $linked Mach-O files into Contents/Resources/app (the app host's app folder)"

find "$app" -type d -exec chmod 0755 {} +
find "$app" -type f -exec chmod 0644 {} +
while IFS= read -r f; do chmod 0755 "$f"; done <"$machos"
find "$work/$root" -maxdepth 1 -type f -exec chmod 0644 {} +

log "signing (ad-hoc)"
rcodesign sign "$app" >"$work/sign.log" 2>&1 || { cat "$work/sign.log" >>"$report"; fail "rcodesign sign"; }
if grep -qiE 'do not know how to handle|error' "$work/sign.log"; then cat "$work/sign.log" >>"$report"; fail "rcodesign reported problems while signing"; fi

# Verification. `rcodesign verify` cannot be used: it fails on every ad-hoc signature ("CMS error: missing further
# values" for the empty CMS blob) and itself warns that it is unreliable. check-seal.py recomputes what macOS checks
# statically instead: every code-page hash of every Mach-O, the ad-hoc flag, the main executable's bindings of
# Info.plist and CodeResources, every resource hash and every nested Mach-O cdhash in CodeResources.
verify_tree() {   # $1 = bundle path
  bundle=$1
  if python3 "$here/check-seal.py" "$bundle" >"$work/seal.txt" 2>&1; then cat "$work/seal.txt" >>"$report"; tail -n 1 "$work/seal.txt"
  else cat "$work/seal.txt" >>"$report"; cat "$work/seal.txt"; fail "signature verification ($bundle)"; fi
  rcodesign print-signature-info "$bundle/Contents/MacOS/$exe" >"$work/siginfo.txt" 2>&1 || fail "rcodesign cannot read the main executable's signature"
  grep -E 'identifier|flags|cdhash' "$work/siginfo.txt" | head -n 8 | sed 's/^/  rcodesign: /' >>"$report"
}
verify_tree "$app"
log "signatures verified: every Mach-O, bundle seal"

find "$work/$root" -exec touch -h -d "@$epoch" {} +
tmpzip="$work/package.zip"
(cd "$work" && find "$root" | LC_ALL=C sort | zip -X -y -9 -q "$tmpzip" -@)
cp "$tmpzip" "$out"
log "zip: $(basename "$out") $(wc -c <"$tmpzip") bytes"

# Round trip: unzip into a fresh folder and verify again (modes, symlinks, signatures).
check="$work/unzipped"
mkdir "$check"
unzip -q "$tmpzip" -d "$check"
capp="$check/$root/Simple Git Desktop.app"
[ -x "$capp/Contents/MacOS/$exe" ] || fail "executable bit lost in the zip"
zipinfo "$tmpzip" "$root/Simple Git Desktop.app/Contents/MacOS/$exe" | tee -a "$report"
links=$(cd "$work/$root" && find . -type l | wc -l)
clinks=$(cd "$check/$root" && find . -type l | wc -l)
[ "$links" -eq "$clinks" ] || fail "symlinks: $links before zip, $clinks after"
log "symlinks in bundle: $links (all kept)"
verify_tree "$capp"
log "round trip verified"
