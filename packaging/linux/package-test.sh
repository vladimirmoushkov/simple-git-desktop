#!/bin/sh
# Install test of a Linux installer package in a clean distribution container (started by
# packaging/test-linux-packages.ps1):
#   package-test.sh <distro-key> <package file> <package manifest | -> [lint] [display] [refuse=<dependency>]
# Without a manifest ("-", for a downloaded release, which publishes none) the package database's file list stands in
# for it, and the files' sizes, SHA-256 and modes are not checked.
# With refuse=<dependency> the distribution cannot satisfy that dependency (e.g. its Git is too old): the install
# must fail on it and leave nothing installed, and the test ends there.
# 1. installs the package with the distribution's package manager, which must resolve every dependency from the
#    distribution's own repositories; lists what it pulled in;
# 2. before any test tool is installed: the package manager's own file check (dpkg --verify, rpm -V, pacman -Qkk);
#    every file of the manifest on disk with its size, SHA-256 and mode, and the package database lists exactly
#    those; ldd on every ELF file; the libraries the app loads at run time (ICU, OpenSSL, X11, fontconfig) resolve;
#    the runtime packages runtime-packages.txt lists for this distribution are installed;
# 3. as an unprivileged user, through /usr/bin/simple-git-desktop: --selfcheck --area settings and --selfcheck
#    --area shell on a disposable repository with a linked worktree (headless); with "display", one start on Xvfb
#    (SIMPLE_GIT_DESKTOP_BENCH=cold-launch, the trace must reach "usable" and "end");
# 4. desktop-file-validate on the installed menu entry; the man page;
# 5. reinstall in place (desktop and icon cache triggers/hooks shown), then the file checks again;
# 6. with "lint": the format's linter (lintian, rpmlint, namcap); its findings are printed, not judged here;
# 7. removal: the package database forgets it and nothing of it remains under /opt and /usr.
# Prints PASS/FAIL/INFO/LINT lines; exit code 0 only when nothing failed.
set -u
key=$1; pkg_in=$2; manifest=$3; shift 3
lint=""; display=""; refuse=""
for option in "$@"; do case "$option" in lint) lint=1 ;; display) display=1 ;; refuse=*) refuse=${option#refuse=} ;; esac; done
here=$(cd "$(dirname "$0")" && pwd)
name=simple-git-desktop
failures=0
pass() { echo "PASS  $*"; }
fail() { echo "FAIL  $*"; failures=$((failures + 1)); }
info() { echo "INFO  $*"; }
step() { echo "=== $*"; }
logs=/tmp/simplegit-test; mkdir -p "$logs"

. /etc/os-release
info "system: $PRETTY_NAME ($(uname -m)); package $(basename "$pkg_in")"
# A world-readable copy (apt reads local packages as its _apt user).
mkdir -p /tmp/simplegit-pkg && cp "$pkg_in" /tmp/simplegit-pkg/ && chmod 0755 /tmp/simplegit-pkg && chmod 0644 /tmp/simplegit-pkg/*
pkg=/tmp/simplegit-pkg/$(basename "$pkg_in")
[ ! -e /opt/simple-git-desktop ] || { fail "/opt/simple-git-desktop exists before the install"; }

case "$pkg" in
  *.deb) format=deb ;;
  *.rpm) if command -v zypper >/dev/null 2>&1; then format=zypper; else format=dnf; fi ;;
  *.pkg.tar.zst) format=pacman ;;
  *) echo "unknown package type: $pkg" >&2; exit 2 ;;
esac

# ---------------------------------------------------------------- package manager verbs
pacman_flags=""
case "$format" in
  deb)
    export DEBIAN_FRONTEND=noninteractive
    # Downloads from archive.ubuntu.com were cut off mid-file in this environment; let apt retry.
    printf 'Acquire::Retries "5";\n' >/etc/apt/apt.conf.d/80-package-test-retries
    refresh() { apt-get update -qq; }
    installed_list() { dpkg-query -W -f '${db:Status-Abbrev}${Package}\n' | sed -n 's/^ii *//p' | LC_ALL=C sort; }
    install_package() { apt-get install -y "$pkg"; }
    reinstall_package() { apt-get install -y --reinstall "$pkg"; }
    remove_package() { apt-get purge -y "$name"; }
    tools() { apt-get install -y -qq --no-install-recommends "$@" >"$logs/tools.log" 2>&1; }
    verify_package() { dpkg --verify "$name"; }
    owned_paths() { dpkg -L "$name"; }
    known() { dpkg-query -W -f '${db:Status-Abbrev}' "$name" 2>/dev/null | grep -q '^ii'; }
    owner_of() { dpkg -S "$1" 2>/dev/null | cut -d: -f1; }
    test_tools="desktop-file-utils hicolor-icon-theme gtk-update-icon-cache xvfb xauth passwd util-linux groff-base"
    lint_tools=lintian
    font_tool=fonts-dejavu-core
    # Container images leave documentation out (Ubuntu's are "minimized"); a desktop system installs it.
    undo_nodocs() { for f in $(grep -l '^path-exclude' /etc/dpkg/dpkg.cfg.d/* 2>/dev/null); do mv "$f" "$logs/"; echo "$f"; done; } ;;
  dnf)
    refresh() { dnf -y -q makecache; }
    installed_list() { rpm -qa --qf '%{NAME}\n' | LC_ALL=C sort -u; }
    install_package() { dnf -y install "$pkg"; }
    reinstall_package() { dnf -y reinstall "$pkg"; }
    remove_package() { dnf -y remove "$name"; }
    tools() { dnf -y -q install --setopt=install_weak_deps=False "$@" >"$logs/tools.log" 2>&1; }
    verify_package() { rpm -V "$name"; }
    owned_paths() { rpm -ql "$name"; }
    known() { rpm -q "$name" >/dev/null 2>&1; }
    owner_of() { rpm -qf --qf '%{NAME}\n' "$1" 2>/dev/null; }
    test_tools="desktop-file-utils hicolor-icon-theme gtk-update-icon-cache xorg-x11-server-Xvfb shadow-utils util-linux groff-base findutils"
    lint_tools=rpmlint
    font_tool=dejavu-sans-fonts
    undo_nodocs() { for f in /etc/dnf/dnf.conf /etc/dnf/libdnf5.conf.d/*.conf /usr/share/dnf5/libdnf.conf.d/*.conf; do
      [ -f "$f" ] && grep -q '^tsflags *= *nodocs' "$f" && { sed -i 's/^tsflags *= *nodocs/# &/' "$f"; echo "$f"; }; done; } ;;
  zypper)
    refresh() { zypper -n -q refresh; }
    installed_list() { rpm -qa --qf '%{NAME}\n' | LC_ALL=C sort -u; }
    install_package() { zypper -n install --allow-unsigned-rpm "$pkg"; }
    reinstall_package() { zypper -n install -f --allow-unsigned-rpm "$pkg"; }
    remove_package() { zypper -n remove "$name"; }
    # --force-resolution: the install may have chosen busybox-gawk for "awk", which desktop-file-utils' gawk replaces.
    tools() { zypper -n -q install --no-recommends --force-resolution "$@" >"$logs/tools.log" 2>&1; }
    verify_package() { rpm -V "$name"; }
    owned_paths() { rpm -ql "$name"; }
    known() { rpm -q "$name" >/dev/null 2>&1; }
    owner_of() { rpm -qf --qf '%{NAME}\n' "$1" 2>/dev/null; }
    test_tools="desktop-file-utils hicolor-icon-theme gtk3-tools xorg-x11-server-Xvfb shadow util-linux groff findutils"
    lint_tools=rpmlint
    font_tool=dejavu-fonts
    undo_nodocs() { for f in /etc/zypp/zypp.conf /etc/zypp/zypp.conf.d/*.conf /usr/etc/zypp/zypp.conf /usr/etc/zypp/zypp.conf.d/*.conf; do
      [ -f "$f" ] && grep -q '^rpm.install.excludedocs *= *yes' "$f" && { sed -i 's/^rpm.install.excludedocs/# &/' "$f"; echo "$f"; }; done; } ;;
  pacman)
    refresh() { pacman -Syu --noconfirm $pacman_flags; }
    installed_list() { pacman -Qq | LC_ALL=C sort; }
    install_package() { pacman -U --noconfirm $pacman_flags "$pkg"; }
    reinstall_package() { pacman -U --noconfirm $pacman_flags "$pkg"; }
    remove_package() { pacman -R --noconfirm "$name"; }
    tools() { pacman -S --noconfirm --needed $pacman_flags "$@" >"$logs/tools.log" 2>&1; }
    verify_package() { pacman -Qkk "$name" >"$logs/qkk.log" 2>&1; s=$?; grep -v ' 0 altered files' "$logs/qkk.log" | grep -v '^$' || true; return $s; }
    owned_paths() { pacman -Qlq "$name"; }
    known() { pacman -Q "$name" >/dev/null 2>&1; }
    owner_of() { pacman -Qqo "$1" 2>/dev/null; }
    test_tools="desktop-file-utils hicolor-icon-theme gtk-update-icon-cache xorg-server-xvfb util-linux shadow groff"
    lint_tools=namcap
    font_tool=ttf-dejavu
    undo_nodocs() { grep -q '^NoExtract' /etc/pacman.conf && { sed -i 's/^NoExtract/# &/' /etc/pacman.conf; echo /etc/pacman.conf; }; } ;;
esac
changed=$(undo_nodocs | tr '\n' ' ')
[ -n "$changed" ] && info "the image leaves documentation out; restored the default (as on a desktop install) in: $changed"

# ---------------------------------------------------------------- 1. install
step "refresh the package lists"
if ! refresh >"$logs/refresh.log" 2>&1; then
  if [ "$format" = pacman ] && grep -qiE 'sandbox|landlock' "$logs/refresh.log"; then
    pacman_flags=--disable-sandbox
    info "pacman's download sandbox is not available in this container: using --disable-sandbox"
    refresh >"$logs/refresh.log" 2>&1 || { tail -n 20 "$logs/refresh.log"; fail "refresh"; }
  else
    tail -n 20 "$logs/refresh.log"; fail "refresh the package lists"
  fi
fi
installed_list >"$logs/before.txt"

step "install $(basename "$pkg")"
if [ -n "$refuse" ]; then
  install_package >"$logs/install.log" 2>&1; code=$?
  reason=$(grep -iE "(depends|requires|nothing provides|unresolvable|could not satisfy|conflict).*$refuse|$refuse.*(not|cannot|unable)" "$logs/install.log" | head -n 3 | tr '\n' ' ')
  available=$(case "$format" in
    deb) apt-cache policy "$refuse" 2>/dev/null | sed -n 's/^ *Candidate: //p' ;;
    dnf) dnf -q repoquery --qf '%{version}' "$refuse" 2>/dev/null | tail -n 1 ;;
    zypper) zypper -n info "$refuse" 2>/dev/null | sed -n 's/^Version *: //p' ;;
    pacman) pacman -Si "$refuse" 2>/dev/null | sed -n 's/^Version *: //p' ;;
  esac)
  if [ "$code" -ne 0 ] && ! known && [ -n "$reason" ] && [ ! -e /opt/simple-git-desktop ]; then
    pass "install refused as expected ($refuse $available in the repositories): $reason"
  else
    tail -n 20 "$logs/install.log" | sed 's/^/  | /'; fail "expected the install to be refused for $refuse (exit $code)"
  fi
  echo "=== $key: $(if [ "$failures" -eq 0 ]; then echo PASSED; else echo "FAILED ($failures)"; fi)"
  [ "$failures" -eq 0 ]; exit
fi
if install_package >"$logs/install.log" 2>&1 && known; then
  installed_list >"$logs/after.txt"
  pulled=$(LC_ALL=C comm -13 "$logs/before.txt" "$logs/after.txt" | grep -vx "$name" | tr '\n' ' ')
  pass "installed with its dependencies from the distribution's repositories ($(echo "$pulled" | wc -w) packages pulled in)"
  info "pulled in: $pulled"
  case "$format" in
    deb) info "installed: $(dpkg-query -W -f '${Package} ${Version}' "$name")" ;;
    dnf|zypper) info "installed: $(rpm -q "$name")" ;;
    pacman) info "installed: $(pacman -Q "$name")" ;;
  esac
else
  tail -n 40 "$logs/install.log" | sed 's/^/  | /'
  fail "install"; echo "=== $key: FAILED"; exit 1
fi
# Weak dependencies the package manager installed (Recommends): shown, not required.
case "$format" in
  deb) info "Recommends/Suggests: $(dpkg-query -W -f '${Recommends} / ${Suggests}' "$name")" ;;
  dnf|zypper) info "Recommends: $(rpm -q --recommends "$name" | tr '\n' ' ')/ Suggests: $(rpm -q --suggests "$name" | tr '\n' ' ')" ;;
  pacman) info "optional: $(pacman -Qi "$name" | sed -n 's/^Optional Deps *: //p')" ;;
esac

# ---------------------------------------------------------------- 2. files (before any test tool is installed)
step "files"
if out=$(verify_package 2>&1) && [ -z "$out" ]; then pass "package manager's file check ($(case $format in deb) echo 'dpkg --verify' ;; pacman) echo 'pacman -Qkk' ;; *) echo 'rpm -V' ;; esac)): no changes"
else echo "$out" | head -n 20 | sed 's/^/  | /'; fail "package manager's file check"; fi

owned_paths | while IFS= read -r p; do [ -d "$p" ] && [ ! -L "$p" ] || echo "$p"; done | LC_ALL=C sort >"$logs/owned-files.txt"
if [ "$manifest" = - ]; then
  # A downloaded release publishes no manifest: the package database's file list stands in for it.
  cp "$logs/owned-files.txt" "$logs/expected-paths.txt"
  expected=$(wc -l <"$logs/expected-paths.txt")
  if [ "$expected" -gt 200 ]; then info "no manifest: the $expected files the package database lists are not checked for size, SHA-256 and mode"
  else fail "the package database lists only $expected files"; fi
else
  # Manifest lines: {"path":"/opt/...","size":N,"sha256":"...","mode":"0755"[,"kind":"symlink","target":"..."]}
  sed -n 's/^ *{"path":"\([^"]*\)","size":\([0-9]*\),"sha256":"\([0-9a-f]*\)","mode":"\([0-7]*\)"\(,"kind":"\([a-z]*\)","target":"\([^"]*\)"\)\{0,1\}}.*/\1|\2|\3|\4|\6|\7/p' "$manifest" >"$logs/expected.txt"
  expected=$(wc -l <"$logs/expected.txt")
  bad=0
  while IFS='|' read -r path size sha mode kind target; do
    if [ "$kind" = symlink ]; then
      [ -L "$path" ] && [ "$(readlink "$path")" = "$target" ] || { echo "  symlink wrong: $path"; bad=$((bad + 1)); }
      continue
    fi
    [ -f "$path" ] && [ ! -L "$path" ] || { echo "  missing: $path"; bad=$((bad + 1)); continue; }
    [ "$(stat -c %s "$path")" = "$size" ] || { echo "  size differs: $path"; bad=$((bad + 1)); continue; }
    [ "$(sha256sum "$path" | cut -d' ' -f1)" = "$sha" ] || { echo "  SHA-256 differs: $path"; bad=$((bad + 1)); }
    [ "$(printf '%04o' "0$(stat -c %a "$path")")" = "$mode" ] || { echo "  mode $(stat -c %a "$path") (manifest $mode): $path"; bad=$((bad + 1)); }
    [ "$(stat -c %u:%g "$path")" = 0:0 ] || { echo "  owner $(stat -c %U:%G "$path"): $path"; bad=$((bad + 1)); }
  done <"$logs/expected.txt"
  if [ "$expected" -gt 200 ] && [ "$bad" -eq 0 ]; then pass "$expected manifest entries on disk (size, SHA-256, mode, owner root; symlink target)"
  else fail "$bad problem(s) with the $expected manifest entries"; fi

  # The package database lists exactly the manifest's files (directories aside).
  cut -d'|' -f1 "$logs/expected.txt" | LC_ALL=C sort >"$logs/expected-paths.txt"
  if [ "$(sha256sum <"$logs/owned-files.txt")" = "$(sha256sum <"$logs/expected-paths.txt")" ]; then pass "the package database lists exactly the manifest's $expected files"
  else
    LC_ALL=C comm -3 "$logs/expected-paths.txt" "$logs/owned-files.txt" | head -n 20 | sed 's/^\t/  | database only: /; s/^\([^ ]\)/  | manifest only: \1/'
    fail "package database and manifest differ"
  fi
fi
owned_dirs=$(owned_paths | while IFS= read -r p; do [ -d "$p" ] && [ ! -L "$p" ] && echo "$p"; done | grep -E '^/opt/|/simple-git-desktop' | tr '\n' ' ')
info "directories of its own: $owned_dirs"
[ "$(owner_of /opt/simple-git-desktop)" = "$name" ] && pass "/opt/simple-git-desktop belongs to the package" || fail "/opt/simple-git-desktop is not owned by the package"
# (Fedora 42 and Arch merged /usr/sbin into /usr/bin, so PATH may find it as /usr/sbin/simple-git-desktop.)
found=$(command -v simple-git-desktop)
if [ -L /usr/bin/simple-git-desktop ] && [ "$(readlink /usr/bin/simple-git-desktop)" = /opt/simple-git-desktop/simple-git-desktop ] &&
   [ -n "$found" ] && [ "$(readlink -f "$found")" = /opt/simple-git-desktop/simple-git-desktop ]; then
  pass "/usr/bin/simple-git-desktop -> /opt/simple-git-desktop/simple-git-desktop; on PATH as $found"
else
  fail "simple-git-desktop: /usr/bin/simple-git-desktop -> $(readlink /usr/bin/simple-git-desktop 2>&1); on PATH: ${found:-not found}"
fi

step "libraries"
missing=0; elfs=0
for f in $(grep '^/opt/' "$logs/expected-paths.txt"); do
  [ -f "$f" ] && [ "$(head -c 4 "$f" | od -An -tx1 | tr -d ' ')" = 7f454c46 ] || continue
  elfs=$((elfs + 1))
  out=$(ldd "$f" 2>&1 || true)
  echo "$out" | grep -q 'not found' && { echo "  ${f}:"; echo "$out" | grep 'not found' | sed 's/^/    /'; missing=$((missing + 1)); }
done
[ "$missing" -eq 0 ] && pass "ldd: $elfs ELF files, no missing libraries" || fail "ldd: $missing ELF file(s) with missing libraries"
# Loaded with dlopen at run time, so ldd cannot see them: in the loader cache or a default library directory.
cache=$(ldconfig -p 2>/dev/null)
has_lib() {
  echo "$cache" | grep -q "^[[:space:]]*$1 " && return 0
  for d in /lib64 /usr/lib64 /lib/x86_64-linux-gnu /usr/lib/x86_64-linux-gnu /usr/lib /lib; do [ -e "$d/$1" ] && return 0; done
  return 1
}
absent=""
for soname in libfontconfig.so.1 libX11.so.6 libICE.so.6 libSM.so.6 libXext.so.6 libXi.so.6 libXrandr.so.2 libXcursor.so.1; do
  has_lib "$soname" || absent="$absent $soname"
done
# .NET 10 loads OpenSSL 3 or 4 (its shim lists libssl.so.3 and libssl.so.4).
openssl=""
for v in 4 3; do has_lib "libssl.so.$v" && has_lib "libcrypto.so.$v" && { openssl="OpenSSL $v (libssl.so.$v)"; break; }; done
[ -n "$openssl" ] || absent="$absent libssl.so.3/4"
icu=""
for d in /lib64 /usr/lib64 /lib/x86_64-linux-gnu /usr/lib/x86_64-linux-gnu /usr/lib; do
  [ -z "$icu" ] && icu=$(ls "$d" 2>/dev/null | grep -E '^libicuuc\.so\.[0-9]+$' | head -n 1)
done
[ -n "$icu" ] || absent="$absent libicuuc.so.N"
[ -z "$absent" ] && pass "libraries loaded at run time resolve: $icu, $openssl, fontconfig, X11 (libX11, libICE, libSM, libXext, libXi, libXrandr, libXcursor)" \
  || fail "libraries loaded at run time are missing:$absent"
info "git: $(git --version 2>&1)"
runtime=$(sed -n "s/^$key: //p" "$here/runtime-packages.txt")
if [ -n "$runtime" ]; then
  notinstalled=""
  for p in $runtime; do grep -qx "$p" "$logs/after.txt" || notinstalled="$notinstalled $p"; done
  [ -z "$notinstalled" ] && pass "runtime-packages.txt ($key): all $(echo "$runtime" | wc -w) installed as dependencies" || fail "runtime-packages.txt ($key) lists packages the install did not bring:$notinstalled"
else
  info "runtime-packages.txt has no line for $key"
fi

# ---------------------------------------------------------------- 3. the installed command
step "test-only tools"
# shellcheck disable=SC2086
tools $test_tools || { tail -n 20 "$logs/tools.log"; fail "installing test tools ($test_tools)"; }
info "test-only tools: $test_tools"
id simplegit >/dev/null 2>&1 || useradd -m simplegit
home=$(getent passwd simplegit | cut -d: -f6)
cat >"$home/fixture.sh" <<'EOF'
set -eu
fx=$HOME/fixture; rm -rf "$fx"; mkdir -p "$fx"
export GIT_CONFIG_GLOBAL="$fx/gitconfig" GIT_CONFIG_NOSYSTEM=1
git config --global user.name "Package Test"
git config --global user.email "package-test@example.invalid"
git config --global init.defaultBranch main
git init -q "$fx/repo"; cd "$fx/repo"
printf 'one\n' >README.md; mkdir -p src; printf 'int main(void) { return 0; }\n' >src/main.c
git add -A; git commit -q -m "First commit"
printf 'two\n' >>README.md; git commit -q -am "Second commit"
git worktree add -q -b feature "$fx/feature"
printf 'three\n' >>README.md; printf 'notes\n' >notes.txt
echo "$fx/repo"
EOF
chown simplegit "$home/fixture.sh"
as_user() { su simplegit -s /bin/sh -c "cd && $1"; }
checkout=$(as_user 'sh ./fixture.sh' 2>"$logs/fixture.err" | tail -n 1)
[ -d "$checkout/.git" ] || { cat "$logs/fixture.err"; fail "fixture repository"; }
env_fx="GIT_CONFIG_GLOBAL=\$HOME/fixture/gitconfig GIT_CONFIG_NOSYSTEM=1 GIT_TERMINAL_PROMPT=0"

# fc-list is in the fontconfig tools package, which Debian and Ubuntu do not pull in with libfontconfig1.
if command -v fc-list >/dev/null 2>&1; then fonts=$(fc-list 2>/dev/null | wc -l)
else fonts=$(find /usr/share/fonts /usr/local/share/fonts -type f \( -name '*.ttf' -o -name '*.otf' -o -name '*.ttc' -o -name '*.pcf.gz' -o -name '*.pfb' \) 2>/dev/null | wc -l); fi
if [ -n "$display" ]; then
  # Before any font is added for the self-checks below: the app itself must start with the fonts the system has.
  step "start on Xvfb through /usr/bin/simple-git-desktop"
  info "system fonts: $fonts"
  n=91; Xvfb ":$n" -screen 0 1920x1080x24 -nolisten tcp >"$logs/xvfb.log" 2>&1 & xvfb=$!
  for i in $(seq 1 100); do [ -e "/tmp/.X11-unix/X$n" ] && break; sleep 0.1; done
  as_user "rm -f \$HOME/trace.jsonl; env $env_fx DISPLAY=:$n SIMPLE_GIT_DESKTOP_BENCH=cold-launch SIMPLE_GIT_DESKTOP_PERF_TRACE=\$HOME/trace.jsonl SIMPLE_GIT_DESKTOP_SETTINGS_PATH=\$HOME/bench-settings.json timeout 300 simple-git-desktop '$checkout'" >"$logs/display.log" 2>&1
  code=$?
  trace="$home/trace.jsonl"
  if [ "$code" -eq 0 ] && grep -q '"ev":"usable"' "$trace" 2>/dev/null && grep -q '"ev":"end"' "$trace"; then
    pass "window on Xvfb: SIMPLE_GIT_DESKTOP_BENCH=cold-launch exits 0, trace reaches usable and end"
  else
    tail -n 20 "$logs/display.log" | sed 's/^/  | /'; fail "start on Xvfb (exit $code; trace: $(grep -o '"ev":"[a-z-]*"' "$trace" 2>/dev/null | sort -u | tr '\n' ' '))"
  fi
  kill "$xvfb" 2>/dev/null; wait "$xvfb" 2>/dev/null
fi

step "self-checks through /usr/bin/simple-git-desktop (headless, unprivileged user)"
# The headless checks (not the app) need a system font: Avalonia's headless setup has no default family without one.
# Arch and openSUSE images (and their fontconfig) come without any.
if [ "$fonts" -eq 0 ]; then
  if tools "$font_tool"; then info "no system font: installed $font_tool for the self-checks (test-only)"; else tail -n 10 "$logs/tools.log"; fail "installing $font_tool"; fi
fi
start=$(date +%s)
if as_user "timeout 900 simple-git-desktop --selfcheck --area settings" >"$logs/selfcheck-settings.log" 2>&1; then
  pass "simple-git-desktop --selfcheck --area settings ($(( $(date +%s) - start )) s, $(grep -c '^PASS' "$logs/selfcheck-settings.log") checks)"
else
  grep -vE '^PASS' "$logs/selfcheck-settings.log" | tail -n 20 | sed 's/^/  | /'; fail "--selfcheck --area settings"
fi
attempt=1
while :; do
  start=$(date +%s)
  if as_user "env $env_fx timeout 900 simple-git-desktop --selfcheck --area shell --repo '$checkout'" >"$logs/selfcheck-shell.log" 2>&1; then
    pass "simple-git-desktop --selfcheck --area shell --repo <fixture with a linked worktree> ($(( $(date +%s) - start )) s, $(grep -c '^PASS' "$logs/selfcheck-shell.log") checks)$( [ $attempt -gt 1 ] && echo ", attempt $attempt")"
    break
  fi
  grep -vE '^PASS' "$logs/selfcheck-shell.log" | tail -n 20 | sed 's/^/  | /'
  if [ $attempt -ge 2 ]; then fail "--selfcheck --area shell (2 attempts)"; break; fi
  info "--selfcheck --area shell failed on attempt $attempt; one more attempt"
  attempt=$((attempt + 1))
done

# ---------------------------------------------------------------- 4. menu entry and man page
step "menu entry and man page"
if desktop-file-validate /usr/share/applications/simple-git-desktop.desktop >"$logs/dfv.log" 2>&1; then
  pass "desktop-file-validate /usr/share/applications/simple-git-desktop.desktop$( [ -s "$logs/dfv.log" ] && echo ' (messages below)' || echo ': no messages')"
  sed 's/^/  | /' "$logs/dfv.log"
else
  sed 's/^/  | /' "$logs/dfv.log"; fail "desktop-file-validate"
fi
info "$(grep -E '^(Exec|TryExec|Icon|StartupWMClass)=' /usr/share/applications/simple-git-desktop.desktop | tr '\n' ' ')"
manpage=/usr/share/man/man1/simple-git-desktop.1.gz
if zcat "$manpage" | groff -man -Tutf8 -ww -z 2>"$logs/man.err" && [ ! -s "$logs/man.err" ] &&
   zcat "$manpage" | groff -man -Tutf8 2>/dev/null | grep -q 'simple-git-desktop'; then
  pass "man page $manpage renders (groff -man -ww) without warnings"
else
  sed 's/^/  | /' "$logs/man.err"; fail "man page $manpage"
fi

# ---------------------------------------------------------------- 5. reinstall
step "reinstall in place"
if reinstall_package >"$logs/reinstall.log" 2>&1 && known; then
  pass "reinstall of the same version"
  grep -iE 'trigger|desktop|icon|mime|hook' "$logs/reinstall.log" | grep -viE 'warning: .*up to date' | sed 's/^/  | /' | head -n 12
else
  tail -n 30 "$logs/reinstall.log" | sed 's/^/  | /'; fail "reinstall"
fi
if out=$(verify_package 2>&1) && [ -z "$out" ]; then pass "file check after the reinstall: no changes"; else echo "$out" | head | sed 's/^/  | /'; fail "file check after the reinstall"; fi
[ -f /usr/share/icons/hicolor/icon-theme.cache ] && info "icon cache: /usr/share/icons/hicolor/icon-theme.cache $(stat -c '%s bytes, %y' /usr/share/icons/hicolor/icon-theme.cache)"
# RPM file triggers that refresh the menu and icon caches (dnf and zypper do not print them when they run).
case "$format" in
  dnf|zypper)
    for p in desktop-file-utils hicolor-icon-theme gtk-update-icon-cache gtk3-tools; do
      rpm -q "$p" >/dev/null 2>&1 || continue
      conds=$(rpm -q --filetriggers "$p" 2>/dev/null | sed -n 's/^\([a-z]*filetrigger[a-z]*\) scriptlet.* -- \(.*\)$/\1 \2;/p' | sort -u | tr '\n' ' ')
      [ -n "$conds" ] && info "file triggers of $p: $conds"
    done ;;
esac

# ---------------------------------------------------------------- 6. linter
if [ -n "$lint" ]; then
  step "linter: $lint_tools"
  if tools "$lint_tools"; then
    case "$lint_tools" in
      lintian) version=$(lintian --version)
               as_user "lintian --display-info --display-experimental --pedantic --tag-display-limit 0 '$pkg'" >"$logs/lint.log" 2>&1 ;;
      rpmlint) version=$(rpmlint --version 2>&1 | head -n 1); rpmlint "$pkg" >"$logs/lint.log" 2>&1 ;;
      namcap) version="namcap $(pacman -Q namcap | cut -d' ' -f2)"; namcap -i "$pkg" >"$logs/lint.log" 2>&1 ;;
    esac
    info "linter: $version"
    sed 's/^/LINT  /' "$logs/lint.log"
  else
    tail -n 10 "$logs/tools.log"; fail "installing $lint_tools"
  fi
fi

# ---------------------------------------------------------------- 7. remove
step "remove"
if remove_package >"$logs/remove.log" 2>&1 && ! known; then pass "removed; the package database no longer lists it"
else tail -n 30 "$logs/remove.log" | sed 's/^/  | /'; fail "remove"; fi
left=""
while IFS= read -r p; do [ -e "$p" ] || [ -L "$p" ] && left="$left $p"; done <"$logs/expected-paths.txt"
[ -e /opt/simple-git-desktop ] && left="$left /opt/simple-git-desktop"
[ -e /usr/share/doc/simple-git-desktop ] && left="$left /usr/share/doc/simple-git-desktop"
[ -e /usr/share/licenses/simple-git-desktop ] && left="$left /usr/share/licenses/simple-git-desktop"
stray=$(find /opt /usr /etc /var/lib -xdev \( -iname '*simple-git-desktop*' -o -iname '*SimpleGit*' \) 2>/dev/null | grep -v '^/var/lib/pacman/sync/' | head -n 20 | tr '\n' ' ')
if [ -z "$left" ] && [ -z "$stray" ]; then pass "nothing of the package remains (its $expected files, /opt/simple-git-desktop, doc and licence folders; no *simple-git-desktop* or *SimpleGit* under /opt /usr /etc /var/lib)"
else fail "left after removal:$left $stray"; fi
[ -d "$home/.config/SimpleGitDesktop" ] && info "user settings kept: $home/.config/SimpleGitDesktop/"

echo "=== $key: $(if [ "$failures" -eq 0 ]; then echo PASSED; else echo "FAILED ($failures)"; fi)"
[ "$failures" -eq 0 ]
