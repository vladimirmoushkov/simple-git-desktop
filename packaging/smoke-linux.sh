#!/bin/sh
# Packaged-app smoke test for the Linux package. Exit code 0 only when every step passes.
#
#   smoke-linux.sh <SimpleGitDesktop-<version>-linux-x64.tar.gz> [options]
#     --manifest FILE        default: <package without .tar.gz>.manifest.json
#     --sha256sums FILE      used when the manifest does not exist (a downloaded release): the package's SHA-256
#                            against this SHA256SUMS instead, and no per-file check
#     --work DIR            fresh working folder (default: mktemp under /tmp); must not exist or be empty
#     --fixture-script FILE  New-ChangesFixture.ps1 (default: ../src/SimpleGit.Desktop/Shots/ next to this script)
#     --display MODE         xvfb (start Xvfb), weston (start weston --backend=headless with Xwayland),
#                            existing (use $DISPLAY). Default: existing when DISPLAY is set, else xvfb.
#     --render MODE          default (the app's own choice) or software (SIMPLE_GIT_DESKTOP_RENDER=software). Default: default.
#     --scenario NAME        bench scenario for the start-up run (default: cold-launch)
#     --keep                 keep the working folder
#     --quick                skip --selfcheck and --shots (for a second display server run)
#     --edition NAME         csharp, rust or auto (default: the manifest's "edition", else rust when the package has
#                            app/licenses/THIRD-PARTY-LICENSES.txt). The Rust edition runs `--version` and the
#                            self-check (the view tests' own steps on GPUI's test platform: no display needed), has no
#                            render step (GPUI at its pin cannot read a Linux window back as an image) and starts on a
#                            disposable repository made with git alone (no pwsh). Its start-up run needs a GPU or a
#                            software Vulkan driver (mesa-vulkan-drivers). --with-selfcheck is accepted and does nothing:
#                            the self-check always runs unless --quick.
#
# Steps: package SHA-256 and size against the manifest (or SHA256SUMS); unpack into a fresh folder; every file's size,
# SHA-256 and mode against the manifest, no extra files; ldd on every ELF file (no "not found"); --selfcheck --area all;
# a --shots render; one bench scenario through the launcher on the display, with a trace that reaches "usable" and
# "end". Needs: sh, tar, gzip, sha256sum, stat, ldd, file, git, pwsh (PowerShell 7, for the checks' fixture
# script), and Xvfb or weston+Xwayland for the display modes that start one.
set -eu

usage() { sed -n '2,26p' "$0" | sed 's/^# \{0,1\}//'; }
[ $# -ge 1 ] || { usage >&2; exit 2; }
case "$1" in -h|--help) usage; exit 0 ;; esac
pkg=$(cd "$(dirname "$1")" && pwd)/$(basename "$1"); shift
here=$(cd "$(dirname "$0")" && pwd)
manifest=${pkg%.tar.gz}.manifest.json
sha256sums=""
work=""
fixture_script="$here/../src/SimpleGit.Desktop/Shots/New-ChangesFixture.ps1"
display_mode=""
render=default
scenario=cold-launch
keep=0
quick=0
edition=auto
while [ $# -gt 0 ]; do
  case "$1" in
    --manifest) manifest=$2; shift 2 ;;
    --sha256sums) sha256sums=$2; shift 2 ;;
    --work) work=$2; shift 2 ;;
    --fixture-script) fixture_script=$2; shift 2 ;;
    --display) display_mode=$2; shift 2 ;;
    --render) render=$2; shift 2 ;;
    --scenario) scenario=$2; shift 2 ;;
    --keep) keep=1; shift ;;
    --quick) quick=1; shift ;;
    --edition) edition=$2; shift 2 ;;
    --with-selfcheck) shift ;;   # the Rust self-check always runs now
    *) echo "smoke-linux.sh: unknown option $1" >&2; exit 2 ;;
  esac
done
[ -n "$display_mode" ] || { if [ -n "${DISPLAY:-}" ]; then display_mode=existing; else display_mode=xvfb; fi; }
if [ -z "$work" ]; then work=$(mktemp -d /tmp/simplegit-smoke.XXXXXX); else
  if [ -e "$work" ] && [ -n "$(ls -A "$work" 2>/dev/null)" ]; then echo "smoke-linux.sh: $work is not empty" >&2; exit 2; fi
  mkdir -p "$work"; work=$(cd "$work" && pwd)
fi

failures=0
server_pid=""
cleanup() {
  [ -n "$server_pid" ] && kill "$server_pid" 2>/dev/null || true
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

. /etc/os-release 2>/dev/null || true
info "system: ${PRETTY_NAME:-unknown}, kernel $(uname -r), $(uname -m)"
info "git: $(git --version 2>/dev/null || echo 'not found')"
info "package: $pkg"

# ---------------------------------------------------------------- 1. package against the manifest (or SHA256SUMS)
have_sha=$(sha256sum "$pkg" | cut -d' ' -f1)
have_size=$(stat -c %s "$pkg")
if [ -f "$manifest" ]; then
  want_sha=$(awk '/"package": \{/{p=1} p&&/"sha256"/{gsub(/[",]/,"",$2); print $2; exit}' "$manifest")
  want_size=$(awk '/"package": \{/{p=1} p&&/"size"/{gsub(/[",]/,"",$2); print $2; exit}' "$manifest")
  if [ "$have_sha" = "$want_sha" ] && [ "$have_size" = "$want_size" ]; then pass "package SHA-256 $have_sha, $have_size bytes"
  else fail "package SHA-256/size $have_sha/$have_size, manifest $want_sha/$want_size"; finish; fi
elif [ -n "$sha256sums" ]; then
  name=$(basename "$pkg")
  want_sha=$(awk -v n="$name" '$2 == n || $2 == "*" n { print $1; exit }' "$sha256sums" 2>/dev/null || true)
  if [ -n "$want_sha" ] && [ "$have_sha" = "$want_sha" ]; then pass "package SHA-256 $have_sha, $have_size bytes (as in SHA256SUMS; no manifest)"
  else fail "package SHA-256 $have_sha; SHA256SUMS: ${want_sha:-no line for $name}"; finish; fi
else
  fail "manifest not found: $manifest"; finish
fi

# ---------------------------------------------------------------- 2. unpack and check every file
mkdir -p "$work/pkg"
tar -xzf "$pkg" -C "$work/pkg"
root=$(ls "$work/pkg")
base="$work/pkg/$root"
app="$base/app"
if [ "$edition" = auto ]; then
  if [ -f "$manifest" ] && grep -q '"edition": "rust"' "$manifest"; then edition=rust
  elif [ -f "$app/licenses/THIRD-PARTY-LICENSES.txt" ]; then edition=rust
  else edition=csharp; fi
fi
info "edition: $edition"
if [ ! -f "$manifest" ]; then
  info "no manifest: the $(cd "$work/pkg" && find . -type f | wc -l) unpacked files' sizes, SHA-256 and modes are not checked"
else
  sed -n 's/^ *{"path":"\([^"]*\)","size":\([0-9]*\),"sha256":"\([0-9a-f]*\)"\(,"mode":"\([0-7]*\)"\)\{0,1\}.*/\1|\2|\3|\5/p' "$manifest" >"$work/expected.txt"
  expected=$(wc -l <"$work/expected.txt")
  bad=0
  while IFS='|' read -r path size sha mode; do
    f="$work/pkg/$path"
    if [ ! -f "$f" ]; then echo "  missing: $path"; bad=$((bad + 1)); continue; fi
    [ "$(stat -c %s "$f")" = "$size" ] || { echo "  size differs: $path"; bad=$((bad + 1)); continue; }
    [ "$(sha256sum "$f" | cut -d' ' -f1)" = "$sha" ] || { echo "  SHA-256 differs: $path"; bad=$((bad + 1)); }
    if [ -n "$mode" ] && [ "$(stat -c %a "$f")" != "${mode#0}" ]; then echo "  mode $(stat -c %a "$f") (manifest $mode): $path"; bad=$((bad + 1)); fi
  done <"$work/expected.txt"
  (cd "$work/pkg" && find . -type f | sed 's|^\./||' | LC_ALL=C sort) >"$work/actual.txt"
  cut -d'|' -f1 "$work/expected.txt" | LC_ALL=C sort >"$work/expected-paths.txt"
  extra=$(comm -13 "$work/expected-paths.txt" "$work/actual.txt" | wc -l)
  [ "$extra" -eq 0 ] || { comm -13 "$work/expected-paths.txt" "$work/actual.txt" | sed 's/^/  not in manifest: /'; bad=$((bad + extra)); }
  if [ "$expected" -gt 0 ] && [ "$bad" -eq 0 ]; then pass "$expected files match the manifest (size, SHA-256, mode); no extra files"
  else fail "$bad file problem(s) against the manifest ($expected listed)"; fi
fi
[ -x "$base/simple-git-desktop" ] && [ -x "$app/SimpleGitDesktop" ] && pass "launcher and executable are executable" || fail "executable bit missing"

# ---------------------------------------------------------------- 3. native dependencies
missing=0
for f in $(find "$app" -type f | LC_ALL=C sort); do
  [ "$(head -c 4 "$f" | od -An -tx1 | tr -d ' ')" = 7f454c46 ] || continue
  out=$(ldd "$f" 2>&1 || true)
  echo "$out" | grep -q 'not found' && { echo "  ${f#"$app/"}:"; echo "$out" | grep 'not found' | sed 's/^/    /'; missing=$((missing + 1)); }
  echo "== ${f#"$app/"}" >>"$work/ldd.txt"; echo "$out" >>"$work/ldd.txt"
done
elfs=$(grep -c '^== ' "$work/ldd.txt" || true)
if [ "$missing" -eq 0 ]; then pass "ldd: $elfs ELF files, no missing libraries"; else fail "ldd: $missing ELF file(s) with missing libraries"; fi
info "direct shared libraries: $(grep -o '^\s*lib[^ ]*' "$work/ldd.txt" | tr -d '\t ' | LC_ALL=C sort -u | tr '\n' ' ')"

# ---------------------------------------------------------------- 4. headless checks and a render
if [ "$edition" = rust ]; then
  version=$(basename "$base" | sed -n 's/^SimpleGitDesktop-\(.*\)-linux-x64$/\1/p')
  out=$("$base/simple-git-desktop" --version 2>&1); code=$?
  case "$out" in
    "Simple Git Desktop $version"*) [ "$code" -eq 0 ] && pass "simple-git-desktop --version (the launcher): $out" || fail "--version exit $code: $out" ;;
    *) fail "--version (exit $code) printed: $out" ;;
  esac
  for f in LICENSE NOTICE THIRD-PARTY-NOTICES.md THIRD-PARTY-LICENSES.txt Inter-OFL.txt JetBrainsMono-OFL.txt Lucide-LICENSE.txt; do
    [ -s "$app/licenses/$f" ] || fail "app/licenses/$f is missing"
  done
  [ "$(LC_ALL=C ls "$app" | tr '\n' ' ')" = "SimpleGitDesktop licenses " ] && pass "app/ is the executable and licenses/" || fail "app/ holds: $(LC_ALL=C ls "$app" | tr '\n' ' ')"
  if [ "$quick" -eq 0 ]; then
    start=$(date +%s)
    if (cd "$work" && TMPDIR="$work" timeout 1800 "$app/SimpleGitDesktop" --selfcheck --area all) >"$work/selfcheck.log" 2>&1; then
      pass "--selfcheck --area all ($(( $(date +%s) - start )) s): $(grep -E '^(PASS|FAIL)  [a-z]+ +exit' "$work/selfcheck.log" | awk '{printf "%s %s; ", $2, $1}')"
    else
      fail "--selfcheck --area all (exit $?): $(grep -E '^(PASS|FAIL)  [a-z]+ +exit' "$work/selfcheck.log" | awk '{printf "%s %s %s %s; ", $2, $1, $3, $4}')"
      grep -v '^PASS' "$work/selfcheck.log" | tail -n 40 | sed 's/^/  | /'
    fi
    info "--shots: not run on Linux (GPUI at this pin cannot read a Linux window back as an image)"
  else
    info "--quick: --selfcheck skipped"
  fi
  # A disposable repository, fictional names; Git with a private global configuration.
  checkout="$work/fixture/work"
  mkdir -p "$checkout"
  printf '[user]\n\tname = Smoke Test\n\temail = smoke@example.com\n[init]\n\tdefaultBranch = main\n' >"$work/fixture/gitconfig"
  export GIT_CONFIG_GLOBAL="$work/fixture/gitconfig" GIT_CONFIG_NOSYSTEM=1 GIT_TERMINAL_PROMPT=0
  git -C "$checkout" init -q && printf 'smoke\n' >"$checkout/README.md" && git -C "$checkout" add -A && git -C "$checkout" commit -q -m 'Initial commit' &&
    printf 'smoke\nchanged\n' >"$checkout/README.md" || { fail "fixture repository"; finish; }
else
if ! command -v pwsh >/dev/null 2>&1; then fail "pwsh not found: the checks' fixture script needs PowerShell 7"; finish; fi
[ -f "$fixture_script" ] || { fail "fixture script not found: $fixture_script"; finish; }
# --selfcheck --area all makes its fixture with Shots/New-ChangesFixture.ps1 next to the executable (a test-only
# file; it is not part of the package). Added after the manifest check above.
if [ "$quick" -eq 1 ]; then info "--quick: --selfcheck and --shots skipped"; else
mkdir -p "$app/Shots"
cp "$fixture_script" "$app/Shots/New-ChangesFixture.ps1"
start=$(date +%s)
if (cd "$work" && TMPDIR="$work" timeout 1800 "$app/SimpleGitDesktop" --selfcheck --area all) >"$work/selfcheck.log" 2>&1; then
  pass "--selfcheck --area all ($(( $(date +%s) - start )) s): $(grep -E '^(PASS|FAIL)  [a-z]+ +exit' "$work/selfcheck.log" | awk '{printf "%s %s; ", $2, $1}')"
else
  fail "--selfcheck --area all (exit $?): $(grep -E '^(PASS|FAIL)  [a-z]+ +exit' "$work/selfcheck.log" | awk '{printf "%s %s %s %s; ", $2, $1, $3, $4}')"
  # Each failing area's own output: its FAIL lines and any unhandled exception.
  for area in $(grep -E '^FAIL  [a-z]+ +exit' "$work/selfcheck.log" | awk '{print $2}'); do
    awk -v a="=== $area ===" '$0 == a {on = 1; next} /^=== / {on = 0} on' "$work/selfcheck.log" |
      grep -vE '^PASS' | head -n 40 | sed "s/^/  $area | /"
  done
fi
rm -rf "$app/Shots"
fi

checkout=$(pwsh -NoProfile -NonInteractive -File "$fixture_script" -Root "$work/fixture" 2>"$work/fixture.err" | tail -n 1)
if [ ! -d "$checkout/.git" ]; then fail "fixture repository: $(cat "$work/fixture.err")"; finish; fi
export GIT_CONFIG_GLOBAL="$work/fixture/gitconfig" GIT_CONFIG_NOSYSTEM=1 GIT_TERMINAL_PROMPT=0
if [ "$quick" -eq 1 ]; then :
elif timeout 600 "$app/SimpleGitDesktop" --shots "$work/shots" --area shell --repo "$checkout" >"$work/shots.log" 2>&1; then
  count=$(find "$work/shots" -name '*.png' -size +1k | wc -l)
  [ "$count" -gt 0 ] && pass "--shots --area shell: $count PNG files" || fail "--shots wrote no PNG files"
else
  fail "--shots exit $?"; tail -n 15 "$work/shots.log" | sed 's/^/  | /'
fi
fi

# ---------------------------------------------------------------- 5. display server
mkdir -p "$work/runtime"; chmod 700 "$work/runtime"
case "$display_mode" in
  existing)
    [ -n "${DISPLAY:-}" ] || { fail "--display existing but DISPLAY is not set"; finish; }
    info "display: existing DISPLAY=$DISPLAY" ;;
  xvfb)
    n=99; while [ -e "/tmp/.X11-unix/X$n" ] || [ -e "/tmp/.X$n-lock" ]; do n=$((n + 1)); done
    Xvfb ":$n" -screen 0 1920x1080x24 -nolisten tcp >"$work/xserver.log" 2>&1 &
    server_pid=$!
    for i in $(seq 1 100); do [ -e "/tmp/.X11-unix/X$n" ] && break; sleep 0.1; done
    [ -e "/tmp/.X11-unix/X$n" ] || { fail "Xvfb did not start: $(cat "$work/xserver.log")"; finish; }
    export DISPLAY=":$n"
    info "display: Xvfb :$n 1920x1080x24$(command -v xdpyinfo >/dev/null 2>&1 && xdpyinfo 2>/dev/null | sed -n 's/^vendor release number: *\(.*\)/, X server release \1/p')" ;;
  weston)
    export XDG_RUNTIME_DIR="$work/runtime"
    before=$(ls /tmp/.X11-unix 2>/dev/null | LC_ALL=C sort | tr '\n' ' ')
    weston --backend=headless --xwayland --socket=simplegit-smoke --width=1920 --height=1080 --idle-time=0 \
      >"$work/xserver.log" 2>&1 &
    server_pid=$!
    n=""
    for i in $(seq 1 150); do
      for s in /tmp/.X11-unix/X*; do
        [ -e "$s" ] || continue
        case " $before " in *" $(basename "$s") "*) continue ;; esac
        n=${s#/tmp/.X11-unix/X}; break
      done
      [ -n "$n" ] && break; sleep 0.1
    done
    [ -n "$n" ] || { fail "weston/Xwayland did not provide an X display: $(tail -n 20 "$work/xserver.log")"; finish; }
    export DISPLAY=":$n" WAYLAND_DISPLAY=simplegit-smoke
    info "display: weston $(weston --version 2>&1 | head -n 1) headless backend, Xwayland on :$n (the app is an X11 client of Xwayland)" ;;
  *) fail "unknown --display $display_mode"; finish ;;
esac

# ---------------------------------------------------------------- 6. one bench scenario through the launcher
mkdir -p "$work/bench"
[ "$render" = software ] && export SIMPLE_GIT_DESKTOP_RENDER=software
# The C# app reads SIMPLE_GIT_DESKTOP_BENCH and _PERF_TRACE; the Rust app, SIMPLE_GIT_DESKTOP_BENCH_SCENARIO and _TRACE.
if [ "$edition" = rust ]; then bench_scenario=SIMPLE_GIT_DESKTOP_BENCH_SCENARIO; bench_trace=SIMPLE_GIT_DESKTOP_BENCH_TRACE
else bench_scenario=SIMPLE_GIT_DESKTOP_BENCH; bench_trace=SIMPLE_GIT_DESKTOP_PERF_TRACE; fi
env "$bench_scenario=$scenario" "$bench_trace=$work/bench/trace.jsonl" SIMPLE_GIT_DESKTOP_SETTINGS_PATH="$work/bench/settings.json" \
  timeout 300 "$base/simple-git-desktop" "$checkout" >"$work/bench/app.log" 2>&1 &
app_pid=$!
# Which OpenGL libraries the app maps (timeout runs the app as its child; the launcher execs it).
gl=""
while kill -0 "$app_pid" 2>/dev/null; do
  for p in $(pgrep -P "$app_pid" 2>/dev/null) ; do
    found=$(grep -oE '[^/ ]*(libGLX_[a-z]*|libEGL_[a-z]*|libGL|_dri|swrast)[^/ ]*\.so[^ ]*' "/proc/$p/maps" 2>/dev/null | sort -u | tr '\n' ' ')
    if [ -n "$found" ]; then gl=$found; fi
  done
  sleep 0.2
done
command -v pgrep >/dev/null 2>&1 || gl="unknown (pgrep missing)"
code=0; wait "$app_pid" || code=$?
trace="$work/bench/trace.jsonl"
if [ "$code" -eq 0 ] && grep -q '"ev":"usable"' "$trace" 2>/dev/null && grep -q '"ev":"end"' "$trace"; then
  started=$(sed -n 's/.*"ev":"start".*"processStartUtc":\([0-9.]*\).*/\1/p' "$trace" | head -n 1)
  usable=$(sed -n 's/^{"utc":\([0-9.]*\),"ev":"usable".*/\1/p' "$trace" | head -n 1)
  ms=$(awk -v a="$started" -v b="$usable" 'BEGIN { if (a != "" && b != "") printf "%.0f", b - a; else print "?" }')
  pass "bench $scenario through the launcher: exit 0, usable ${ms} ms after process start (one run, not a measurement)"
else
  fail "bench $scenario: exit $code; trace events: $(grep -o '"ev":"[a-z-]*"' "$trace" 2>/dev/null | sort | uniq -c | tr '\n' ' ')"
  tail -n 20 "$work/bench/app.log" | sed 's/^/  | /'
fi
info "rendering: SIMPLE_GIT_DESKTOP_RENDER=${SIMPLE_GIT_DESKTOP_RENDER:-unset}; OpenGL libraries mapped by the app: ${gl:-none (Skia software rendering)}"
command -v glxinfo >/dev/null 2>&1 && info "glxinfo: $(glxinfo -B 2>/dev/null | grep -E 'OpenGL renderer' | head -n 1)"
finish
