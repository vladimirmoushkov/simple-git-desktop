#!/bin/sh
# Installs a Linux package of the Rust edition in a clean container, checks it, starts it and removes it. Run inside
# a container of the package's own distribution as root (the package's own tools install it and pull in its
# dependencies, which is what the dependency lists are for):
#   docker run --rm -v <packages>:/pkg:ro -v <repo>/packaging:/scripts:ro ubuntu:24.04 \
#       sh /scripts/rust/linux-package-test.sh deb /pkg/simple-git-desktop_0.34.3_amd64.deb 0.34.3
#   formats: deb (ubuntu, debian), rpm (fedora), archlinux (archlinux)
# Checks: the install succeeds; the files (executable, command link, menu entry, icons, man page, licences) are where
# the package says; `ldd` finds every library the executable links; `simple-git-desktop --version` runs through the
# command and prints the package's version; the menu entry names a command and an icon that exist; the removal
# leaves nothing of the package behind. It does not start the window (no display or GPU in a container): that is
# smoke-linux.sh's job (the start-up check on Xvfb).
#   <version> is the product version (the --version output contains it); a pre-release keeps its -suffix.
set -u
format=$1; package=$2; version=$3
failures=0
pass() { echo "PASS  $*"; }
fail() { echo "FAIL  $*"; failures=$((failures + 1)); }
info() { echo "INFO  $*"; }
. /etc/os-release 2>/dev/null || true
info "system: ${PRETTY_NAME:-unknown}, $(uname -m); package: $package"

# Container images leave documentation (the man page) out of what a package installs: Ubuntu's and Debian's through
# dpkg's path-exclude, Fedora's through tsflags=nodocs, Arch's through NoExtract. A desktop system installs it, so the
# test undoes that first.
case "$format" in
  deb) for f in $(grep -l '^path-exclude' /etc/dpkg/dpkg.cfg.d/* 2>/dev/null); do mv "$f" /tmp/; info "dpkg exclusion removed: $f"; done ;;
  rpm) for f in /etc/dnf/dnf.conf /etc/dnf/libdnf5.conf.d/*.conf /usr/share/dnf5/libdnf.conf.d/*.conf; do
         [ -f "$f" ] && grep -q '^tsflags *= *nodocs' "$f" && { sed -i 's/^tsflags *= *nodocs/# &/' "$f"; info "nodocs removed: $f"; }
       done ;;
  archlinux) grep -q '^NoExtract' /etc/pacman.conf && { sed -i 's/^NoExtract/# &/' /etc/pacman.conf; info "NoExtract removed: /etc/pacman.conf"; } ;;
esac

case "$format" in
  deb)
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq >/dev/null 2>&1 || fail "apt-get update"
    if apt-get install -y -qq "$package" >/tmp/install.log 2>&1; then pass "apt-get install: $(grep -c '^Setting up' /tmp/install.log) packages set up"
    else tail -n 20 /tmp/install.log; fail "apt-get install"; echo "=== install failed"; exit 1; fi ;;
  rpm)
    if dnf install -y -q "$package" >/tmp/install.log 2>&1; then pass "dnf install"
    else tail -n 20 /tmp/install.log; fail "dnf install"; echo "=== install failed"; exit 1; fi ;;
  archlinux)
    pacman -Syu --noconfirm >/tmp/sync.log 2>&1 || { tail -n 5 /tmp/sync.log; fail "pacman -Syu"; }
    if pacman -U --noconfirm "$package" >/tmp/install.log 2>&1; then pass "pacman -U"
    else tail -n 20 /tmp/install.log; fail "pacman -U"; echo "=== install failed"; exit 1; fi ;;
  *) echo "unknown format $format" >&2; exit 2 ;;
esac

app=/opt/simple-git-desktop/app/SimpleGitDesktop
[ -x "$app" ] && pass "$app is executable" || fail "$app is missing or not executable"
[ -L /usr/bin/simple-git-desktop ] && [ "$(readlink /usr/bin/simple-git-desktop)" = /opt/simple-git-desktop/simple-git-desktop ] &&
  pass "/usr/bin/simple-git-desktop links to the launcher" || fail "/usr/bin/simple-git-desktop is not the launcher's link"
desktop=/usr/share/applications/simple-git-desktop.desktop
[ -f "$desktop" ] && pass "menu entry $desktop" || fail "$desktop is missing"
for size in 16 32 48 64 128 256; do
  [ -f "/usr/share/icons/hicolor/${size}x${size}/apps/simple-git-desktop.png" ] || fail "icon ${size}x${size} is missing"
done
[ -f /usr/share/icons/hicolor/256x256/apps/simple-git-desktop.png ] && pass "hicolor icons"
[ -f /usr/share/man/man1/simple-git-desktop.1.gz ] && pass "man page" || fail "man page is missing"
case "$format" in
  deb) licence=/usr/share/doc/simple-git-desktop/copyright ;;
  *) licence=/usr/share/licenses/simple-git-desktop/LICENSE ;;
esac
[ -s "$licence" ] && pass "licence $licence" || fail "$licence is missing"
for f in THIRD-PARTY-LICENSES.txt Inter-OFL.txt JetBrainsMono-OFL.txt Lucide-LICENSE.txt; do [ -s "/opt/simple-git-desktop/app/licenses/$f" ] || fail "app/licenses/$f is missing"; done
grep -q '^StartupWMClass=simple-git-desktop$' "$desktop" && pass "StartupWMClass matches the app id (simple-git-desktop)" || fail "StartupWMClass is not simple-git-desktop"
grep -q '^Icon=simple-git-desktop$' "$desktop" && grep -q '^Exec=simple-git-desktop ' "$desktop" && pass "menu entry names the command and the icon" || fail "menu entry Exec or Icon"

# Every library the executable links must resolve (dlopened ones, Vulkan and Wayland, are not in this list).
ldd "$app" >/tmp/ldd.txt 2>&1
if grep -q 'not found' /tmp/ldd.txt; then
  grep 'not found' /tmp/ldd.txt | sed 's/^/  /'; fail "ldd: libraries missing after the install"
  # Which package has each of them: the reason is mostly a dependency that names the wrong one. Debian's tools know
  # the installed packages only; Arch's list of files is fetched here, on a failure alone.
  [ "$format" = archlinux ] && pacman -Fy >/tmp/files.log 2>&1
  for lib in $(awk '/not found/ {print $1}' /tmp/ldd.txt); do
    case "$format" in
      deb) who=$(dpkg -S "*/$lib" 2>/dev/null) ;;
      rpm) who=$(dnf -q provides "*/$lib" 2>/dev/null | head -n 12) ;;
      archlinux) who=$(pacman -Fq "$lib" 2>/dev/null) ;;
    esac
    info "$lib is in: $(printf '%s' "${who:-no package found}" | tr '\n' ' ')"
  done
else pass "ldd: $(grep -c '=>' /tmp/ldd.txt) libraries, none missing"; fi
info "linked: $(awk '/=>/ {print $1}' /tmp/ldd.txt | sort | tr '\n' ' ')"
# The libraries the app opens at run time must be installed by the dependencies: the Vulkan loader and Wayland client.
for lib in libvulkan.so.1 libwayland-client.so.0; do
  if ldconfig -p 2>/dev/null | grep -q "$lib"; then pass "$lib is installed (loaded at run time)"; else fail "$lib is not installed"; fi
done

out=$(simple-git-desktop --version 2>&1)
code=$?
case "$out" in
  "Simple Git Desktop $version"*) [ "$code" -eq 0 ] && pass "simple-git-desktop --version: $out" || fail "--version exit $code: $out" ;;
  *) fail "simple-git-desktop --version (exit $code) printed: $out" ;;
esac

case "$format" in
  deb) apt-get remove -y -qq simple-git-desktop >/tmp/remove.log 2>&1 ;;
  rpm) dnf remove -y -q simple-git-desktop >/tmp/remove.log 2>&1 ;;
  archlinux) pacman -R --noconfirm simple-git-desktop >/tmp/remove.log 2>&1 ;;
esac
left=$(ls -d /opt/simple-git-desktop /usr/bin/simple-git-desktop "$desktop" /usr/share/man/man1/simple-git-desktop.1.gz 2>/dev/null)
[ -z "$left" ] && pass "removal leaves no files of the package" || fail "left after the removal: $left"

echo "=== $(if [ "$failures" -eq 0 ]; then echo "package test passed"; else echo "package test FAILED ($failures)"; fi) ==="
[ "$failures" -eq 0 ]
