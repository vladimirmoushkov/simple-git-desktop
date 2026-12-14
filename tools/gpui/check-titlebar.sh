#!/usr/bin/env bash
# The app opens native windows on disposable hosted machines only. No desktop credentials or networked Git.
set -euo pipefail
[[ ${GITHUB_ACTIONS:-} == true && ${RUNNER_ENVIRONMENT:-} == github-hosted ]] || exit 2
work=$(mktemp -d "$RUNNER_TEMP/title-XXXXXX")
app=$PWD/target/dev-opt/simple-git-desktop
export HOME="$work" GIT_CONFIG_GLOBAL="$work/gitconfig" GIT_CONFIG_NOSYSTEM=1 GIT_TERMINAL_PROMPT=0
export SIMPLE_GIT_DESKTOP_SETTINGS_PATH="$work/settings.json"
printf '[user]\n name = Test Author\n email = test@example.com\n' >"$GIT_CONFIG_GLOBAL"
printf '{"CheckForUpdates":false}\n' >"$SIMPLE_GIT_DESKTOP_SETTINGS_PATH"
git init -q -b main "$work/repo"
echo test >"$work/repo/README.md"
git -C "$work/repo" add README.md
git -C "$work/repo" commit -qm Initial
echo change >>"$work/repo/README.md"

launch_check() {
  local name=$1
  SIMPLE_GIT_DESKTOP_BENCH_SCENARIO=cold-launch SIMPLE_GIT_DESKTOP_BENCH_TRACE="$work/$name.jsonl" \
    "$app" "$work/repo" || return 1
  grep '"ev":"chrome"' "$work/$name.jsonl" || return 1
  grep -q '"ev":"end"' "$work/$name.jsonl"
}

if [[ $RUNNER_OS == macOS ]]; then
  launch_check macOS
  grep -q '"customClose":false' "$work/macOS.jsonl"
  exit
fi

# Use Xfwm on an isolated Xvfb server. GPUI requires a compositor and _GTK_FRAME_EXTENTS for client frames.
[[ $RUNNER_OS == Linux && -n ${DISPLAY:-} ]]
export XDG_RUNTIME_DIR="$work/runtime"
mkdir -m 700 "$XDG_RUNTIME_DIR"
unset WAYLAND_DISPLAY
app_pid= wm_pid= weston_pid=
cleanup() {
  for pid in "$app_pid" "$wm_pid" "$weston_pid"; do
    if [[ -n $pid ]]; then kill "$pid" 2>/dev/null || true; fi
  done
}
trap cleanup EXIT
wait_for() {
  local i
  for ((i=0;i<100;i++)); do
    if "$@"; then return 0; fi
    sleep 0.1
  done
  echo "Timed out waiting for $*" >&2
  return 1
}
wm_ready() { xprop -root _NET_SUPPORTED | grep -q _GTK_FRAME_EXTENTS; }
xfwm4 --compositor=on --vblank=off >"$work/wm.log" 2>&1 &
wm_pid=$!
wait_for wm_ready || { cat "$work/wm.log"; exit 1; }
launch_check x11
grep -q '"customClose":true' "$work/x11.jsonl"
SIMPLE_GIT_DESKTOP_LINUX_SYSTEM_FRAME=1 launch_check framed
grep -q '"customClose":false' "$work/framed.jsonl"

# Use the welcome window for interaction. Only the repository selector is present on the left.
printf '{"CheckForUpdates":false}\n' >"$work/welcome.json"
SIMPLE_GIT_DESKTOP_SETTINGS_PATH="$work/welcome.json" "$app" &
app_pid=$!
find_app() {
  window=$(xdotool search --onlyvisible --class '^simple-git-desktop$' | head -n 1)
  [[ -n $window ]]
}
position() { xwininfo -id "$window" | awk '/Absolute upper-left/ {print $NF}' | paste -sd,; }
maximized() { xprop -id "$window" _NET_WM_STATE | grep -q MAXIMIZED_HORZ; }
restored() { ! maximized; }
wait_for find_app
# A duplicate launch must return to the same window and exit before any new UI starts.
original=$window
SIMPLE_GIT_DESKTOP_SETTINGS_PATH="$work/welcome.json" timeout 20 "$app"
find_app
[[ $window == "$original" ]]
kill -0 "$app_pid"
echo "Duplicate launch kept the original window"
xdotool windowactivate --sync "$window"
sleep 1
before=$(position)
xdotool mousemove --window "$window" 190 22 mousedown 1 sleep 0.2 \
  mousemove_relative 12 0 sleep 0.3 mousemove_relative 80 50 sleep 0.3 mouseup 1
sleep 1
after=$(position)
echo "Selector drag: $before -> $after"
[[ -n $before && -n $after && $after != "$before" ]]
xdotool mousemove --window "$window" 680 22 sleep 0.5 click --repeat 2 --delay 100 1
wait_for maximized
xdotool mousemove --window "$window" 680 56 sleep 0.6 click --repeat 2 --delay 100 1
wait_for restored
echo "Title maximize and status row restore passed"
sleep 0.6
width=$(xwininfo -id "$window" | awk '/Width:/ {print $2}')
xdotool mousemove --window "$window" "$((width - 23))" 22 sleep 0.3 click 1
exited() { ! kill -0 "$app_pid" 2>/dev/null; }
wait_for exited
wait "$app_pid"
app_pid=

# Nest Weston on the private Xvfb display. The plain headless backend has no wl_seat,
# which GPUI needs even for a cold launch. The app connects to Wayland, not to the outer X server.
weston --backend=x11-backend.so --socket=title-check --idle-time=0 --width=1600 --height=960 >"$work/weston.log" 2>&1 &
weston_pid=$!
wait_for test -S "$XDG_RUNTIME_DIR/title-check" || { cat "$work/weston.log"; exit 1; }
export WAYLAND_DISPLAY=title-check SIMPLE_GIT_DESKTOP_WAYLAND=1
launch_check wayland || { cat "$work/weston.log"; exit 1; }
