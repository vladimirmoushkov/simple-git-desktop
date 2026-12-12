#!/bin/sh
# Packaged-app smoke test for the macOS packages, run on a Mac with Apple silicon. Exit code 0 only when every step
# passes. The release workflow (.github/workflows/release-smoke.yml) runs it on GitHub's macOS runners.
#
#   smoke-macos.sh <SimpleGitDesktop-<version>-osx-arm64.zip | .dmg> [options]
#     --manifest FILE        default: <package without .zip>.manifest.json, or <package>.manifest.json for the .dmg;
#                            its package SHA-256 and size are checked
#     --sha256sums FILE      used when the manifest does not exist (a downloaded release): the package's SHA-256
#                            against this SHA256SUMS instead
#     --work DIR             fresh working folder (default: mktemp); must not exist or be empty
#     --fixture-script FILE  New-ChangesFixture.ps1 (default: ../src/SimpleGit.Desktop/Shots/ next to this script)
#     --no-start             skip the start on the desktop (step 5)
#     --edition NAME         csharp, rust or auto (default: rust when the bundle has Contents/Resources/licenses/
#                            THIRD-PARTY-LICENSES.txt). The Rust edition runs the bundle's executable with `--version`
#                            (a bundle that does not start was shipped twice: 0.33.0 and 0.34.0) instead of the
#                            self-check and a render of the shell area (--selfcheck --area all and --shots, headless:
#                            the bundle's executable runs the view tests' own steps and draws windows that are never
#                            shown), and needs no pwsh: its repository is made with git alone. --with-selfcheck is
#                            accepted and does nothing (the self-check always runs).
#     --keep                 keep the working folder
#
# Steps:
#   1. the package's SHA-256 (and size) against the manifest or SHA256SUMS;
#   2. zip: unpacked with ditto. DMG: hdiutil imageinfo and verify; attached read-only and hidden from Finder; the
#      Applications link, the volume icon (.VolumeIcon.icns equal to the app's icon) and the root folder's custom-icon
#      flag; the app copied out with ditto; detached;
#   3. the bundle: the version in Info.plist, an arm64 executable, codesign --verify --deep --strict, the signature
#      (codesign -dv) and Gatekeeper's verdict (spctl --assess). The verdict is reported, not judged: the app is
#      ad-hoc signed and not notarized, so Gatekeeper is expected to reject it;
#   4. --selfcheck --area all from the copied bundle (headless). Its fixture script, a test-only file, is copied
#      into Contents/MacOS/Shots after the signature checks;
#   5. one start on the desktop (SIMPLE_GIT_DESKTOP_BENCH=cold-launch, private settings and Git configuration) on a
#      fixture repository: the app must exit 0 and its trace reach "usable" and "end".
# Needs: ditto, hdiutil, codesign, spctl, lipo, shasum, git, pwsh (PowerShell 7, for the fixture script).
set -u

usage() { sed -n '2,32p' "$0" | sed 's/^# \{0,1\}//'; }
[ $# -ge 1 ] || { usage >&2; exit 2; }
case "$1" in -h|--help) usage; exit 0 ;; esac
pkg=$(cd "$(dirname "$1")" && pwd)/$(basename "$1"); shift
here=$(cd "$(dirname "$0")" && pwd)
name=$(basename "$pkg")
case "$name" in
  *.zip) kind=zip; manifest=${pkg%.zip}.manifest.json ;;
  *.dmg) kind=dmg; manifest=$pkg.manifest.json ;;
  *) echo "smoke-macos.sh: expected a .zip or a .dmg: $name" >&2; exit 2 ;;
esac
version=${name#SimpleGitDesktop-}; version=${version%-osx-arm64.*}
sha256sums=""
work=""
fixture_script="$here/../src/SimpleGit.Desktop/Shots/New-ChangesFixture.ps1"
start_app=1
edition=auto
keep=0
while [ $# -gt 0 ]; do
  case "$1" in
    --manifest) manifest=$2; shift 2 ;;
    --sha256sums) sha256sums=$2; shift 2 ;;
    --work) work=$2; shift 2 ;;
    --fixture-script) fixture_script=$2; shift 2 ;;
    --no-start) start_app=0; shift ;;
    --edition) edition=$2; shift 2 ;;
    --with-selfcheck) shift ;;   # the Rust self-check always runs now
    --keep) keep=1; shift ;;
    *) echo "smoke-macos.sh: unknown option $1" >&2; exit 2 ;;
  esac
done
if [ -z "$work" ]; then work=$(mktemp -d "${TMPDIR:-/tmp}/simplegit-smoke.XXXXXX"); else
  if [ -e "$work" ] && [ -n "$(ls -A "$work" 2>/dev/null)" ]; then echo "smoke-macos.sh: $work is not empty" >&2; exit 2; fi
  mkdir -p "$work"
fi
# Resolved (no /var -> /private/var symbolic link): Git reports resolved paths for the fixture repositories.
work=$(cd "$work" && pwd -P)

failures=0
volume=""
cleanup() {
  if [ -n "$volume" ] && [ -d "$volume" ]; then hdiutil detach "$volume" -quiet 2>/dev/null || hdiutil detach "$volume" -force -quiet 2>/dev/null || true; fi
  if [ "$keep" -eq 0 ] && [ "$failures" -eq 0 ]; then rm -rf "$work"; else echo "working folder kept: $work"; fi
}
trap cleanup EXIT
pass() { echo "PASS  $*"; }
fail() { echo "FAIL  $*"; failures=$((failures + 1)); }
info() { echo "INFO  $*"; }
finish() {
  echo "=== $(if [ "$failures" -eq 0 ]; then echo "smoke test passed"; else echo "smoke test FAILED ($failures)"; fi) ==="
  [ "$failures" -eq 0 ] && exit 0 || exit 1
}
indent() { sed 's/^/  | /'; }

info "system: macOS $(sw_vers -productVersion) ($(sw_vers -buildVersion)), $(uname -m)"
info "git: $(git --version 2>/dev/null || echo 'not found') at $(command -v git || echo '-')"
info "package: $pkg"

# ---------------------------------------------------------------- 1. package against the manifest (or SHA256SUMS)
have_sha=$(shasum -a 256 "$pkg" | cut -d' ' -f1)
have_size=$(wc -c <"$pkg" | tr -d ' ')
if [ -f "$manifest" ]; then
  want_sha=$(awk '/"package": \{/{p=1} p&&/"sha256"/{gsub(/[",]/,"",$2); print $2; exit}' "$manifest")
  want_size=$(awk '/"package": \{/{p=1} p&&/"size"/{gsub(/[",]/,"",$2); print $2; exit}' "$manifest")
  if [ "$have_sha" = "$want_sha" ] && [ "$have_size" = "$want_size" ]; then pass "package SHA-256 $have_sha, $have_size bytes"
  else fail "package SHA-256/size $have_sha/$have_size, manifest $want_sha/$want_size"; finish; fi
elif [ -n "$sha256sums" ]; then
  want_sha=$(awk -v n="$name" '$2 == n || $2 == "*" n { print $1; exit }' "$sha256sums" 2>/dev/null || true)
  if [ -n "$want_sha" ] && [ "$have_sha" = "$want_sha" ]; then pass "package SHA-256 $have_sha, $have_size bytes (as in SHA256SUMS; no manifest)"
  else fail "package SHA-256 $have_sha; SHA256SUMS: ${want_sha:-no line for $name}"; finish; fi
else
  fail "manifest not found: $manifest"; finish
fi

# ---------------------------------------------------------------- 2. unpack, or attach the image
mkdir -p "$work/unpacked"
if [ "$kind" = zip ]; then
  if ditto -x -k "$pkg" "$work/unpacked" 2>"$work/ditto.err"; then pass "unpacked with ditto"
  else indent <"$work/ditto.err"; fail "ditto -x -k"; finish; fi
  app=$(find "$work/unpacked" -maxdepth 2 -name '*.app' -type d | head -n 1)
else
  info "hdiutil imageinfo: $(hdiutil imageinfo "$pkg" 2>&1 | grep -E '^(Format|Format Description|Checksum Type|Total Bytes):' | tr '\n' ';' | sed 's/;$//')"
  if hdiutil verify "$pkg" >"$work/verify.log" 2>&1; then pass "hdiutil verify: $(grep -i 'checksum' "$work/verify.log" | tail -n 1)"
  else tail -n 10 "$work/verify.log" | indent; fail "hdiutil verify"; fi
  volume="$work/volume"
  mkdir -p "$volume"
  if hdiutil attach "$pkg" -readonly -nobrowse -noautoopen -mountpoint "$volume" >"$work/attach.log" 2>&1; then
    pass "attached read-only at the working folder (hidden from Finder): $(grep -o 'Apple_HFS[A-Z]*' "$work/attach.log" | head -n 1)"
  else
    indent <"$work/attach.log"; volume=""; fail "hdiutil attach"; finish
  fi
  info "volume: $(diskutil info "$volume" 2>/dev/null | grep -E '^ *(Volume Name|File System Personality|Volume Read-Only):' | sed 's/^ *//; s/  */ /g' | tr '\n' ';' | sed 's/;$//')"
  info "volume root: $(find "$volume" -mindepth 1 -maxdepth 1 -exec basename {} \; | sort | tr '\n' ' ')"
  if [ -L "$volume/Applications" ] && [ "$(readlink "$volume/Applications")" = /Applications ]; then pass "Applications is a link to /Applications"
  else fail "Applications link: $(ls -ld "$volume/Applications" 2>&1)"; fi
  icon=$(find "$volume" -maxdepth 4 -path '*.app/Contents/Resources/SimpleGitDesktop.icns' | head -n 1)
  if [ -f "$volume/.VolumeIcon.icns" ] && [ -n "$icon" ] && cmp -s "$volume/.VolumeIcon.icns" "$icon"; then pass "volume icon .VolumeIcon.icns is the app's icon"
  else fail "volume icon: .VolumeIcon.icns $( [ -f "$volume/.VolumeIcon.icns" ] && echo 'differs from the app icon' || echo 'missing')"; fi
  # The root folder's Finder flags (kHasCustomIcon, 0x0400) make Finder show the volume icon.
  if command -v GetFileInfo >/dev/null 2>&1 && flag=$(GetFileInfo -aC "$volume" 2>/dev/null); then
    if [ "$flag" = 1 ]; then pass "the volume root has the custom-icon flag (GetFileInfo -aC: 1)"
    else fail "the volume root has no custom-icon flag (GetFileInfo -aC: $flag)"; fi
  elif finder=$(xattr -px com.apple.FinderInfo "$volume" 2>/dev/null | tr -d ' \n'); then
    flags=$(printf '%s' "$finder" | cut -c17-20)
    if [ $(( 0x${flags:-0} & 0x0400 )) -ne 0 ]; then pass "the volume root has the custom-icon flag (Finder flags 0x$flags)"
    else fail "the volume root has no custom-icon flag (Finder flags 0x${flags:-none})"; fi
  else
    fail "the volume root has no Finder information (no custom-icon flag)"
  fi
  mkdir -p "$work/unpacked/copy"
  if source_app=$(find "$volume" -maxdepth 1 -name '*.app' -type d | head -n 1) && [ -n "$source_app" ] &&
     ditto "$source_app" "$work/unpacked/copy/$(basename "$source_app")" 2>"$work/ditto.err"; then
    pass "copied $(basename "$source_app") out of the image with ditto"
  else indent <"$work/ditto.err"; fail "copy the app out of the image"; fi
  if hdiutil detach "$volume" -quiet; then pass "detached"; volume=""; else fail "hdiutil detach"; fi
  app=$(find "$work/unpacked/copy" -maxdepth 1 -name '*.app' -type d | head -n 1)
fi
[ -n "$app" ] && [ -d "$app" ] || { fail "no .app bundle in the package"; finish; }
exe="$app/Contents/MacOS/SimpleGitDesktop"
if [ "$edition" = auto ]; then
  if [ -f "$app/Contents/Resources/licenses/THIRD-PARTY-LICENSES.txt" ]; then edition=rust; else edition=csharp; fi
fi
info "edition: $edition"

# ---------------------------------------------------------------- 3. the bundle and its signature
plist="$app/Contents/Info.plist"
bundle_version=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$plist" 2>/dev/null || echo '?')
identifier=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$plist" 2>/dev/null || echo '?')
minimum=$(/usr/libexec/PlistBuddy -c 'Print :LSMinimumSystemVersion' "$plist" 2>/dev/null || echo '?')
if [ "$bundle_version" = "${version%%-*}" ]; then pass "Info.plist: $identifier $bundle_version, macOS $minimum or later"
else fail "Info.plist: version $bundle_version, package $version"; fi
archs=$(lipo -archs "$exe" 2>/dev/null || echo '?')
if [ "$archs" = arm64 ] && [ -x "$exe" ]; then pass "Contents/MacOS/SimpleGitDesktop: executable, $archs"
else fail "Contents/MacOS/SimpleGitDesktop: architectures '$archs', executable bit $( [ -x "$exe" ] && echo set || echo missing)"; fi
if codesign --verify --deep --strict --verbose=2 "$app" >"$work/codesign.log" 2>&1; then
  pass "codesign --verify --deep --strict: $(grep -E 'valid on disk|satisfies' "$work/codesign.log" | tr '\n' ';' | sed 's/;$//')"
else
  indent <"$work/codesign.log"; fail "codesign --verify --deep --strict"
fi
codesign -dv "$app" >"$work/signature.log" 2>&1
info "signature: $(grep -E '^(Identifier|Format|CodeDirectory|Signature|TeamIdentifier)' "$work/signature.log" | tr '\n' ';' | sed 's/;$//')"
spctl --assess --type execute --verbose "$app" >"$work/spctl.log" 2>&1
code=$?
info "Gatekeeper (spctl --assess --type execute, exit $code; expected to reject an app that is not notarized): $(tr '\n' ' ' <"$work/spctl.log")"

# ---------------------------------------------------------------- 4. headless checks
if [ "$edition" = rust ]; then
  out=$("$exe" --version 2>&1); code=$?
  case "$out" in
    "Simple Git Desktop ${version}"*) [ "$code" -eq 0 ] && pass "Contents/MacOS/SimpleGitDesktop --version: $out" || fail "--version exit $code: $out" ;;
    *) fail "--version (exit $code) printed: $out" ;;
  esac
  for f in LICENSE NOTICE THIRD-PARTY-NOTICES.md THIRD-PARTY-LICENSES.txt Inter-OFL.txt JetBrainsMono-OFL.txt Lucide-LICENSE.txt; do
    [ -s "$app/Contents/Resources/licenses/$f" ] || fail "Contents/Resources/licenses/$f is missing"
  done
  mkdir -p "$work/tmp"; started=$(date +%s)
  if (cd "$work" && TMPDIR="$work/tmp/" "$exe" --selfcheck --area all) >"$work/selfcheck.log" 2>&1; then
    pass "--selfcheck --area all ($(( $(date +%s) - started )) s): $(grep -E '^(PASS|FAIL)  [a-z]+ +exit' "$work/selfcheck.log" | awk '{printf "%s %s; ", $2, $1}')"
  else
    fail "--selfcheck --area all (exit $?)"; grep -v '^PASS' "$work/selfcheck.log" | tail -n 40 | indent
  fi
  if (cd "$work" && TMPDIR="$work/tmp/" timeout 900 "$exe" --shots "$work/shots" --area shell) >"$work/shots.log" 2>&1; then
    count=$(find "$work/shots" -name '*.png' -size +1k | wc -l | tr -d ' ')
    [ "$count" -gt 0 ] && pass "--shots --area shell: $count PNG files" || fail "--shots wrote no PNG files"
  else
    fail "--shots exit $?"; tail -n 15 "$work/shots.log" | indent
  fi
  # A disposable repository (fictional names) made with git alone.
  mkdir -p "$work/tmp" "$work/fixture/work"
  checkout="$work/fixture/work"
  printf '[user]\n\tname = Smoke Test\n\temail = smoke@example.com\n[init]\n\tdefaultBranch = main\n' >"$work/fixture/gitconfig"
  export GIT_CONFIG_GLOBAL="$work/fixture/gitconfig" GIT_CONFIG_NOSYSTEM=1 GIT_TERMINAL_PROMPT=0
  git -C "$checkout" init -q && printf 'smoke\n' >"$checkout/README.md" && git -C "$checkout" add -A && git -C "$checkout" commit -q -m 'Initial commit' &&
    printf 'smoke\nchanged\n' >"$checkout/README.md" || { fail "fixture repository"; finish; }
  if [ "$start_app" -eq 0 ]; then info "--no-start: the start on the desktop was skipped"; finish; fi
  mkdir -p "$work/start"
  trace="$work/start/trace.jsonl"
  SIMPLE_GIT_DESKTOP_BENCH_SCENARIO=cold-launch SIMPLE_GIT_DESKTOP_BENCH_TRACE="$trace" \
    SIMPLE_GIT_DESKTOP_SETTINGS_PATH="$work/start/settings.json" TMPDIR="$work/tmp/" \
    "$exe" "$checkout" >"$work/start/app.log" 2>&1 &
  pid=$!
  waited=0
  while kill -0 "$pid" 2>/dev/null && [ "$waited" -lt 300 ]; do sleep 1; waited=$((waited + 1)); done
  if kill -0 "$pid" 2>/dev/null; then
    kill "$pid" 2>/dev/null; sleep 2; kill -9 "$pid" 2>/dev/null   # only the process this script started
    code='timed out after 300 s'
  else code=0; wait "$pid" || code=$?; fi
  if [ "$code" = 0 ] && grep -q '"ev":"usable"' "$trace" 2>/dev/null && grep -q '"ev":"end"' "$trace"; then
    pass "started on the desktop (cold-launch): exit 0, usable and end in the trace (one run, not a measurement)"
  else
    tail -n 20 "$work/start/app.log" | indent
    fail "start on the desktop: exit $code; trace events: $(grep -o '"ev":"[a-z-]*"' "$trace" 2>/dev/null | sort | uniq -c | tr '\n' ' ')"
  fi
  finish
fi
if ! command -v pwsh >/dev/null 2>&1; then fail "pwsh not found: the checks' fixture script needs PowerShell 7"; finish; fi
[ -f "$fixture_script" ] || { fail "fixture script not found: $fixture_script"; finish; }
# The app looks for Shots/ in its base folder, Contents/Resources/app: the .NET launcher resolves the main assembly's
# symlink, so that is the app folder (packaging/macos/sign-and-zip.sh).
mkdir -p "$app/Contents/Resources/app/Shots" "$work/tmp"
cp "$fixture_script" "$app/Contents/Resources/app/Shots/New-ChangesFixture.ps1"
started=$(date +%s)
if (cd "$work" && TMPDIR="$work/tmp/" "$exe" --selfcheck --area all) >"$work/selfcheck.log" 2>&1; then
  pass "--selfcheck --area all ($(( $(date +%s) - started )) s): $(grep -E '^(PASS|FAIL)  [a-z]+ +exit' "$work/selfcheck.log" | awk '{printf "%s %s; ", $2, $1}')"
else
  code=$?
  fail "--selfcheck --area all (exit $code): $(grep -E '^(PASS|FAIL)  [a-z]+ +exit' "$work/selfcheck.log" | awk '{printf "%s %s %s %s; ", $2, $1, $3, $4}')"
  grep -E '^FAIL  [a-z]+ +exit' "$work/selfcheck.log" | awk '{print $2}' | while IFS= read -r area; do
    awk -v a="=== $area ===" '$0 == a {on = 1; next} /^=== / {on = 0} on' "$work/selfcheck.log" | grep -vE '^PASS' | head -n 40 | sed "s/^/  $area | /"
  done
  grep -q '^=== summary ===' "$work/selfcheck.log" || tail -n 40 "$work/selfcheck.log" | indent
fi
rm -rf "$app/Contents/Resources/app/Shots"

# ---------------------------------------------------------------- 5. one start on the desktop
if [ "$start_app" -eq 0 ]; then info "--no-start: the start on the desktop was skipped"; finish; fi
checkout=$(TMPDIR="$work/tmp/" pwsh -NoProfile -NonInteractive -File "$fixture_script" -Root "$work/fixture" 2>"$work/fixture.err" | tail -n 1)
if [ ! -d "$checkout/.git" ]; then indent <"$work/fixture.err"; fail "fixture repository"; finish; fi
mkdir -p "$work/start"
trace="$work/start/trace.jsonl"
GIT_CONFIG_GLOBAL="$work/fixture/gitconfig" GIT_CONFIG_NOSYSTEM=1 GIT_TERMINAL_PROMPT=0 \
  SIMPLE_GIT_DESKTOP_BENCH=cold-launch SIMPLE_GIT_DESKTOP_PERF_TRACE="$trace" \
  SIMPLE_GIT_DESKTOP_SETTINGS_PATH="$work/start/settings.json" TMPDIR="$work/tmp/" \
  "$exe" "$checkout" >"$work/start/app.log" 2>&1 &
pid=$!
waited=0
while kill -0 "$pid" 2>/dev/null && [ "$waited" -lt 300 ]; do sleep 1; waited=$((waited + 1)); done
if kill -0 "$pid" 2>/dev/null; then
  kill "$pid" 2>/dev/null; sleep 2; kill -9 "$pid" 2>/dev/null   # only the process this script started
  code='timed out after 300 s'
else
  code=0; wait "$pid" || code=$?
fi
if [ "$code" = 0 ] && grep -q '"ev":"usable"' "$trace" 2>/dev/null && grep -q '"ev":"end"' "$trace"; then
  started=$(sed -n 's/.*"ev":"start".*"processStartUtc":\([0-9.]*\).*/\1/p' "$trace" | head -n 1)
  usable=$(sed -n 's/^{"utc":\([0-9.]*\),"ev":"usable".*/\1/p' "$trace" | head -n 1)
  ms=$(awk -v a="$started" -v b="$usable" 'BEGIN { if (a != "" && b != "") printf "%.0f", b - a; else print "?" }')
  pass "started on the desktop (cold-launch): exit 0, usable ${ms} ms after process start (one run, not a measurement)"
else
  tail -n 20 "$work/start/app.log" | indent
  fail "start on the desktop: exit $code; trace events: $(grep -o '"ev":"[a-z-]*"' "$trace" 2>/dev/null | sort | uniq -c | tr '\n' ' ')"
fi
finish
