#!/bin/bash
# Inside a QA container (started by run-container.ps1): unpack the package (checking its SHA-256 against the manifest),
# start a display server with a window manager, a D-Bus session and the AT-SPI bus, and write /tmp/qa-env for later
# `docker exec` calls (source it).
#   session.sh <package.tar.gz> [xvfb|weston] [WxH] [dpi]
set -eu
pkg=$1; mode=${2:-xvfb}; geometry=${3:-1920x1080}; dpi=${4:-96}
manifest=${pkg%.tar.gz}.manifest.json
want=$(awk '/"package": \{/{p=1} p&&/"sha256"/{gsub(/[",]/,"",$2); print $2; exit}' "$manifest")
have=$(sha256sum "$pkg" | cut -d' ' -f1)
[ "$want" = "$have" ] || { echo "package SHA-256 $have does not match the manifest ($want)"; exit 1; }
echo "package SHA-256 $have (matches the manifest)"
mkdir -p /opt/simplegit && tar -xzf "$pkg" -C /opt/simplegit
root=$(ls /opt/simplegit); app=/opt/simplegit/$root
chown -R qa:qa /opt/simplegit
mkdir -p /tmp/runtime-qa && chown qa /tmp/runtime-qa && chmod 700 /tmp/runtime-qa
mkdir -p /tmp/.X11-unix && chmod 1777 /tmp/.X11-unix

if [ "$mode" = xvfb ]; then
  su qa -c "Xvfb :1 -screen 0 ${geometry}x24 -dpi $dpi -nolisten tcp >/tmp/xserver.log 2>&1 &"
  for i in $(seq 1 100); do [ -e /tmp/.X11-unix/X1 ] && break; sleep 0.1; done
  display=:1
else
  su qa -c "XDG_RUNTIME_DIR=/tmp/runtime-qa weston --backend=headless --xwayland --socket=qa-wl --width=${geometry%x*} --height=${geometry#*x} --idle-time=0 >/tmp/xserver.log 2>&1 &"
  display=""
  for i in $(seq 1 150); do for s in /tmp/.X11-unix/X*; do [ -e "$s" ] && display=":${s#/tmp/.X11-unix/X}"; done; [ -n "$display" ] && break; sleep 0.1; done
fi
[ -n "$display" ] || { echo "no display"; cat /tmp/xserver.log; exit 1; }
cat >/tmp/qa-env <<EOF
export DISPLAY=$display
export HOME=/home/qa
export XDG_RUNTIME_DIR=/tmp/runtime-qa
export APP=$app
export GIT_TERMINAL_PROMPT=0
EOF
[ "$mode" = weston ] && echo "export WAYLAND_DISPLAY=qa-wl" >>/tmp/qa-env
chmod 644 /tmp/qa-env
# D-Bus session and the accessibility bus for the qa user.
su qa -c ". /tmp/qa-env; dbus-launch --sh-syntax" | grep -E '^DBUS_SESSION_BUS_(ADDRESS|PID)=' | sed 's/^/export /' >>/tmp/qa-env
su qa -c ". /tmp/qa-env; /usr/libexec/at-spi-bus-launcher --launch-immediately >/tmp/atspi.log 2>&1 &" || true
if [ "$mode" = xvfb ]; then
  su qa -c ". /tmp/qa-env; echo 'Xft.dpi: $dpi' | xrdb -merge; openbox >/tmp/openbox.log 2>&1 &"
  sleep 1
fi
echo "display $display ($mode, $geometry, dpi $dpi); app $app"
