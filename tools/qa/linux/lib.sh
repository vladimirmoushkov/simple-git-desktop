#!/bin/bash
# Shared helpers for the scenario scripts (sourced after /tmp/qa-env). Window coordinates assume the app's default
# 1270x810 client area under openbox on a 1920x1080 Xvfb screen.
. /tmp/qa-env
RESULTS=${RESULTS:-/evidence/results.txt}
shot() {
  # Under weston the X server is a rootless Xwayland: reading the root window crashed it (signal 11) once, so only
  # the app window is captured there (popups, separate windows, are then not in the picture).
  if [ -n "${WAYLAND_DISPLAY:-}" ]; then import -window "$(win)" "/evidence/$1.png" 2>/dev/null; return; fi
  local w; w=$(win); [ -n "$w" ] || { echo "no window for shot $1"; return 1; }
  local info x y wd ht; info=$(xwininfo -id "$w")
  x=$(echo "$info" | sed -n 's/.*Absolute upper-left X: *//p'); y=$(echo "$info" | sed -n 's/.*Absolute upper-left Y: *//p')
  wd=$(echo "$info" | sed -n 's/.*Width: *//p'); ht=$(echo "$info" | sed -n 's/.*Height: *//p')
  import -window root -crop "${wd}x${ht}+${x}+${y}" +repage "/evidence/$1.png" 2>/dev/null
}
shotroot() { if [ -n "${WAYLAND_DISPLAY:-}" ]; then shot "$1"; else import -window root "/evidence/$1.png" 2>/dev/null; fi; }
# The main window: the largest visible GitWorktreeClient window (dialogs and popups are smaller or override-redirect).
win() {
  local best="" area=0 w g
  for w in $(xdotool search --onlyvisible --class GitWorktreeClient 2>/dev/null); do
    g=$(xdotool getwindowgeometry "$w" 2>/dev/null | sed -n 's/.*Geometry: \([0-9]*\)x\([0-9]*\).*/\1 \2/p')
    [ -n "$g" ] || continue
    set -- $g
    [ $(( $1 * $2 )) -gt "$area" ] && { area=$(( $1 * $2 )); best=$w; }
  done
  echo "$best"
}
key() { xdotool key --delay 80 "$@"; sleep 0.6; }
click() { xdotool mousemove --window "$(win)" "$1" "$2"; sleep 0.25; xdotool click "${3:-1}"; sleep 0.6; }
move() { xdotool mousemove --window "$(win)" "$1" "$2"; sleep 0.5; }
typetext() { xdotool type --delay 40 -- "$1"; sleep 0.5; }
# $! is the app itself: nohup execs the launcher, which execs the app.
launch() { pushd "$HOME" >/dev/null; GIT_WORKTREE_CLIENT_SETTINGS_PATH=${SETTINGS:-$HOME/settings.json} nohup "$APP/git-worktree-client" "$@" >>/tmp/app.log 2>&1 & echo $! >/tmp/app.pid; popd >/dev/null; }
# Stop only the app this script started (PID recorded by launch; the launcher execs the app, so the PID is the app).
stopapp() { local p; p=$(cat /tmp/app.pid 2>/dev/null); [ -n "$p" ] || return 0; kill "$p" 2>/dev/null; for i in $(seq 1 20); do running "$p" || break; sleep 0.5; done; rm -f /tmp/app.pid; }
waitwin() { for i in $(seq 1 180); do [ -n "$(win)" ] && { sleep 4; return 0; }; sleep 0.5; done; echo "no window"; return 1; }
# Alive = the process exists and is not a zombie (PID 1 of these containers is `sleep`, which never reaps).
running() { [ -n "$1" ] && [ -e "/proc/$1" ] && ! grep -q "^State:.*Z" "/proc/$1/status" 2>/dev/null; }
apppid() { local p; p=$(cat /tmp/app.pid 2>/dev/null); running "$p" && echo "$p"; }
appalive() { [ -n "$(apppid)" ]; }
# check "<id> <description>" <expected> <actual>
check() {
  local name=$1 want=$2 have=$3
  if [ "$want" = "$have" ]; then echo "PASS  $name" | tee -a "$RESULTS"
  else printf 'FAIL  %s\n      want: %s\n      have: %s\n' "$name" "$want" "$have" | tee -a "$RESULTS"; fi
}
# checktrue "<id> <description>" <command...>
checktrue() { local name=$1; shift; if "$@" >/dev/null 2>&1; then echo "PASS  $name" | tee -a "$RESULTS"; else echo "FAIL  $name" | tee -a "$RESULTS"; fi; }
note() { echo "NOTE  $*" | tee -a "$RESULTS"; }
index_of() { git -C "$1" ls-files -s | sha256sum | cut -c1-16; }
gitsetup() {
  git config --global user.name "QA Tester"; git config --global user.email qa@example.invalid
  git config --global init.defaultBranch main; git config --global advice.detachedHead false
}
# Wait until a command's output equals the expected value (up to N seconds).
waitfor() { local want=$1 secs=$2; shift 2; for i in $(seq 1 $((secs * 2))); do [ "$("$@" 2>/dev/null)" = "$want" ] && return 0; sleep 0.5; done; return 1; }
