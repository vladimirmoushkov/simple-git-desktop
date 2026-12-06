#!/bin/bash
# Run a command as the qa user's session inside a QA container: docker exec -u qa <name> bash /qa/q.sh '<command>'
. /tmp/qa-env
cd "$HOME"
# Helpers available to the command (coordinates are relative to the app window's client area, so they match
# the pixels of `shot`):
#   shot NAME          screenshot of the app window (client area) to /evidence/NAME.png
#   shotroot NAME      screenshot of the whole screen (window manager frame included)
#   win                window id of the app's main window
#   key KEYS...        xdotool key, with a short pause
#   click X Y [BTN]    click at window coordinates
#   typetext TEXT      type text
#   launch [ARGS...]   start the packaged app through the launcher (settings in ~/settings.json, log /tmp/app.log)
#   waitwin            wait up to 90 s for the main window
# Popups (flyouts, menus, tooltips) are separate override-redirect windows, so capture the screen and crop it
# to the main window's client rectangle.
shot() {
  local w; w=$(win); [ -n "$w" ] || { echo "no window for shot $1"; return 1; }
  local info; info=$(xwininfo -id "$w")
  local x y wd ht
  x=$(echo "$info" | sed -n 's/.*Absolute upper-left X: *//p'); y=$(echo "$info" | sed -n 's/.*Absolute upper-left Y: *//p')
  wd=$(echo "$info" | sed -n 's/.*Width: *//p'); ht=$(echo "$info" | sed -n 's/.*Height: *//p')
  import -window root -crop "${wd}x${ht}+${x}+${y}" +repage "/evidence/$1.png" 2>/dev/null; echo "/evidence/$1.png"
}
shotroot() { import -window root "/evidence/$1.png" 2>/dev/null; echo "/evidence/$1.png"; }
win() { xdotool search --onlyvisible --class GitWorktreeClient 2>/dev/null | head -n 1; }
key() { xdotool key --delay 80 "$@"; sleep 0.5; }
click() { xdotool mousemove --window "$(win)" "$1" "$2"; sleep 0.2; xdotool click "${3:-1}"; sleep 0.5; }
dclick() { xdotool mousemove --window "$(win)" "$1" "$2"; sleep 0.2; xdotool click --repeat 2 --delay 80 1; sleep 0.5; }
move() { xdotool mousemove --window "$(win)" "$1" "$2"; sleep 0.4; }
typetext() { xdotool type --delay 40 -- "$1"; sleep 0.4; }
geom() { xdotool getwindowgeometry "$(win)"; }
launch() { (GIT_WORKTREE_CLIENT_SETTINGS_PATH=${SETTINGS:-$HOME/settings.json} nohup "$APP/git-worktree-client" "$@" >>/tmp/app.log 2>&1 &); }
waitwin() { for i in $(seq 1 180); do [ -n "$(win)" ] && { sleep 3; return 0; }; sleep 0.5; done; echo "no window"; return 1; }
appalive() { pgrep -f "$APP/app/GitWorktreeClient" >/dev/null && echo alive || echo "NOT RUNNING"; }
eval "$1"
