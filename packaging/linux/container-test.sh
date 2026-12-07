#!/bin/sh
# Runs inside a clean distribution container (started by packaging/test-linux.ps1):
#   container-test.sh <distro-key> <package.tar.gz> <powershell-linux-x64.tar.gz> <fixture-script> [wayland]
# 1. installs exactly the runtime packages listed for <distro-key> in runtime-packages.txt, plus test-only tools
#    (Xvfb, procps, file, libXtst for the bench input injector, desktop-file-utils, PowerShell for the fixture script);
# 2. smoke-linux.sh on Xvfb (all steps) and, with "wayland", again on weston (headless backend) + Xwayland (--quick);
# 3. install.sh / uninstall.sh as an unprivileged user, desktop-file-validate on the installed entry, and the
#    installed command running a headless check.
set -eu
key=$1; pkg=$2; pwsh_tgz=$3; fixture=$4; wayland=${5:-}
here=$(cd "$(dirname "$0")" && pwd)
runtime=$(sed -n "s/^$key: //p" "$here/runtime-packages.txt")
[ -n "$runtime" ] || { echo "no runtime packages for $key" >&2; exit 2; }
status=0

echo "=== install: runtime packages for $key: $runtime"
case "$key" in
  ubuntu*|debian*)
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    # shellcheck disable=SC2086
    apt-get install -y -qq --no-install-recommends $runtime >/dev/null
    tools="xvfb xauth procps file libxtst6 desktop-file-utils ca-certificates x11-utils mesa-utils"
    [ -n "$wayland" ] && tools="$tools weston xwayland"
    # shellcheck disable=SC2086
    apt-get install -y -qq --no-install-recommends $tools >/dev/null
    installed() { dpkg-query -W -f '${db:Status-Abbrev}${Package} ${Version}\n' "$@" 2>/dev/null | sed -n 's/^ii *//p'; }
    servers="xvfb weston xwayland" ;;
  fedora*)
    # shellcheck disable=SC2086
    dnf -y -q install --setopt=install_weak_deps=False $runtime >/dev/null
    tools="xorg-x11-server-Xvfb procps-ng file libXtst desktop-file-utils findutils tar gzip shadow-utils util-linux xdpyinfo glx-utils"
    [ -n "$wayland" ] && tools="$tools weston xorg-x11-server-Xwayland"
    # shellcheck disable=SC2086
    dnf -y -q install --setopt=install_weak_deps=False $tools >/dev/null
    installed() { rpm -q "$@" | grep -v "not installed"; }
    servers="xorg-x11-server-Xvfb weston xorg-x11-server-Xwayland" ;;
  *) echo "unknown distro key $key" >&2; exit 2 ;;
esac
echo "=== test-only tools: $tools"
# shellcheck disable=SC2086
installed $runtime | sed 's/^/  /'
echo "  display servers (test-only):"; installed $servers | sed 's/^/    /'
if [ -e /usr/lib/x86_64-linux-gnu/libGL.so.1 ] || [ -e /usr/lib64/libGL.so.1 ]; then echo "  note: libGL is present (pulled in by a test tool)"; else echo "  libGL: not installed"; fi
mkdir -p /opt/pwsh && tar -xzf "$pwsh_tgz" -C /opt/pwsh && chmod 0755 /opt/pwsh/pwsh && ln -sf /opt/pwsh/pwsh /usr/local/bin/pwsh
echo "  pwsh $(pwsh -NoProfile -Command '$PSVersionTable.PSVersion.ToString()') (test-only)"
echo "  glibc $(ldd --version | head -n 1 | awk '{print $NF}')"

echo "=== smoke test on Xvfb"
sh "$here/../smoke-linux.sh" "$pkg" --display xvfb --fixture-script "$fixture" --work /tmp/smoke-xvfb || status=1
Xvfb :77 -screen 0 640x480x24 -nolisten tcp >/dev/null 2>&1 & probe=$!; sleep 2
echo "INFO  Mesa on Xvfb: $(DISPLAY=:77 glxinfo -B 2>/dev/null | grep 'OpenGL renderer' || echo 'glxinfo unavailable')"
kill $probe 2>/dev/null || true

echo "=== smoke test on Xvfb, SIMPLE_GIT_DESKTOP_RENDER=software"
sh "$here/../smoke-linux.sh" "$pkg" --display xvfb --render software --quick --fixture-script "$fixture" --work /tmp/smoke-soft || status=1

if [ -n "$wayland" ]; then
  echo "=== smoke test on weston (headless backend) + Xwayland"
  sh "$here/../smoke-linux.sh" "$pkg" --display weston --quick --fixture-script "$fixture" --work /tmp/smoke-weston || status=1
fi

echo "=== per-user install as an unprivileged user"
useradd -m simplegit >/dev/null 2>&1 || true
mkdir -p /tmp/install-test && tar -xzf "$pkg" -C /tmp/install-test && chown -R simplegit /tmp/install-test
root=$(ls /tmp/install-test)
cat >/tmp/install-test/run.sh <<EOF
set -eu
cd /tmp/install-test/$root
./install.sh
d=\$HOME/.local/share
for f in "\$d/simple-git-desktop/app/SimpleGitDesktop" "\$d/simple-git-desktop/simple-git-desktop" "\$d/applications/simple-git-desktop.desktop" \
         "\$d/icons/hicolor/48x48/apps/simple-git-desktop.png" "\$d/icons/hicolor/256x256/apps/simple-git-desktop.png"; do
  [ -e "\$f" ] || { echo "FAIL  missing after install: \$f"; exit 1; }
done
[ -L "\$HOME/.local/bin/simple-git-desktop" ] || { echo "FAIL  command link missing"; exit 1; }
desktop-file-validate "\$d/applications/simple-git-desktop.desktop" && echo "PASS  desktop-file-validate" || { echo "FAIL  desktop-file-validate"; exit 1; }
grep -E '^(Exec|TryExec|Icon|StartupWMClass)=' "\$d/applications/simple-git-desktop.desktop" | sed 's/^/  /'
"\$HOME/.local/bin/simple-git-desktop" --selfcheck --area settings >/tmp/install-test/selfcheck.log 2>&1 \
  && echo "PASS  installed command (symlink -> launcher -> app) runs --selfcheck --area settings" \
  || { echo "FAIL  installed command: \$(tail -n 5 /tmp/install-test/selfcheck.log)"; exit 1; }
./install.sh >/dev/null && echo "PASS  install.sh again (upgrade in place)"
"\$d/simple-git-desktop/uninstall.sh"
left=\$(find "\$d" "\$HOME/.local/bin" -name 'simple-git-desktop*' 2>/dev/null | wc -l)
[ "\$left" -eq 0 ] && echo "PASS  uninstall.sh removed every installed file" || { echo "FAIL  left after uninstall:"; find "\$d" "\$HOME/.local/bin" -name 'simple-git-desktop*'; exit 1; }
EOF
if su simplegit -s /bin/sh -c 'sh /tmp/install-test/run.sh'; then echo "PASS  install/uninstall"; else echo "FAIL  install/uninstall"; status=1; fi

echo "=== $key: $(if [ "$status" -eq 0 ]; then echo PASSED; else echo FAILED; fi)"
exit "$status"
