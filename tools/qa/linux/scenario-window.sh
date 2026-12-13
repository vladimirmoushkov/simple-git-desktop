#!/bin/bash
# Window management under openbox on Xvfb (real X11 window, xdotool): size hints, minimum size, 1040x608, maximize,
# restore, minimize, drag, close under the system frame (SIMPLE_GIT_DESKTOP_LINUX_SYSTEM_FRAME=1); then the same with
# the app's own title-bar controls (the default).
#   docker exec -u qa <container> bash /qa/scenario-window.sh
. /qa/lib.sh
RESULTS=/evidence/results-window.txt; : >"$RESULTS"
gitsetup
rm -rf ~/x && mkdir -p ~/x && cd ~/x
longrepo="a-repository-with-a-really-long-folder-name-for-the-title"
git init -q "$longrepo"; cd "$longrepo"; echo a >a.txt; git add .; git commit -qm init
git switch -q -c feature/an-extremely-long-branch-name-that-keeps-going-and-going
git worktree add -q "../$longrepo-worktree-with-long-name" -b another/very-long-branch-name-for-the-worktree-chip
echo change >>a.txt
cd ~
abs() { xwininfo -id "$(win)" | sed -n 's/.*Absolute upper-left \([XY]\): *\(-*[0-9]*\).*/\2/p' | tr '\n' ' '; }
size() { xwininfo -id "$(win)" | sed -n 's/.*\(Width\|Height\): *\([0-9]*\)/\2/p' | tr '\n' 'x' | sed 's/x$//'; }
wmstate() { xprop -id "$(win)" _NET_WM_STATE | sed 's/.*= *//'; }

export SETTINGS=/home/qa/settings-wn.json; rm -f "$SETTINGS"
SIMPLE_GIT_DESKTOP_LINUX_SYSTEM_FRAME=1 launch ~/x/$longrepo; waitwin || exit 1
w=$(win)
note "WM_CLASS: $(xprop -id $w WM_CLASS | sed 's/.*= //'); title: $(xdotool getwindowname $w)"
note "WM_NORMAL_HINTS: $(xprop -id $w WM_NORMAL_HINTS | tr -s ' \n' ' ' | cut -c1-220)"
note "_MOTIF_WM_HINTS: $(xprop -id $w _MOTIF_WM_HINTS | sed 's/.*= *//')"
shotroot wn-01-default-root
check "WN-default-size: default client size" "1270x810" "$(size)"

# minimum size
xdotool windowsize $w 700 400; sleep 2
s=$(size); check "WN-min-size: a smaller request is held at 1040x608" "1040x608" "$s"
shot wn-02-minimum
xdotool windowsize $w 1040 608; sleep 2; shot wn-03-1040x608
key ctrl+2; sleep 2; shot wn-04-1040x608-history; key ctrl+1; sleep 1

# maximize and restore (double-click on the openbox title bar)
set -- $(abs); x=$1; y=$2
xdotool mousemove $((x + 200)) $((y - 9)); sleep 0.3; xdotool click --repeat 2 --delay 120 1; sleep 3
note "after title double-click: size $(size), state $(wmstate)"
check "WN-maximize: maximized state" "yes" "$(wmstate | grep -q MAXIMIZED_HORZ && wmstate | grep -q MAXIMIZED_VERT && echo yes || echo no)"
shotroot wn-05-maximized-root
set -- $(abs); x=$1; y=$2
xdotool mousemove $((x + 200)) 9; sleep 0.3; xdotool click --repeat 2 --delay 120 1; sleep 3
check "WN-restore: restored to 1040x608" "1040x608" "$(size)"

# drag by the frame title
set -- $(abs); x0=$1; y0=$2
xdotool mousemove $((x0 + 300)) $((y0 - 9)) mousedown 1; sleep 0.3
xdotool mousemove $((x0 + 400)) $((y0 + 50)); sleep 0.3; xdotool mousemove $((x0 + 500)) $((y0 + 91)); sleep 0.3; xdotool mouseup 1; sleep 1.5
set -- $(abs); check "WN-drag-frame: dragged by 200,100" "$((x0 + 200)) $((y0 + 100))" "$1 $2"

# minimize and restore
xdotool windowminimize $w; sleep 2
note "after minimize: WM_STATE $(xprop -id $w WM_STATE | sed -n 's/.*window state: //p'); _NET_WM_STATE $(wmstate)"
check "WN-minimize: iconic" "Iconic" "$(xprop -id $w WM_STATE | sed -n 's/.*window state: //p')"
xdotool windowactivate $w; sleep 2.5
check "WN-unminimize: normal again" "Normal" "$(xprop -id $w WM_STATE | sed -n 's/.*window state: //p')"
echo more >>~/x/$longrepo/a.txt; sleep 2; shot wn-06-after-restore

# close through the window manager (WM_DELETE_WINDOW)
pid=$(apppid); xdotool key alt+F4; for i in $(seq 1 40); do running "$pid" || break; sleep 0.5; done
check "WN-close-wm: Alt+F4 (WM_DELETE_WINDOW) closes the app" "exited" "$(running "$pid" && echo running || echo exited)"
note "saved window: $(jq -c .Window ~/settings.json 2>/dev/null)"

# client-side decorations (the default): the X window has a 9 px transparent border around the 1270x810 content,
# the app's minimize, maximize and close sit at window x = width-124, -78, -32, y = 31.
export SETTINGS=/home/qa/settings-wn-csd.json; rm -f "$SETTINGS"
launch ~/x/$longrepo; waitwin
w=$(win)
note "CSD: _MOTIF_WM_HINTS $(xprop -id $w _MOTIF_WM_HINTS | sed 's/.*= *//'); X window $(size)"
shotroot wn-07-csd-root; shot wn-08-csd
cw=$(size | cut -dx -f1)
click $((cw - 78)) 31; sleep 2.5
check "WN-csd-maximize: app maximize button" "yes" "$(wmstate | grep -q MAXIMIZED_HORZ && echo yes || echo no)"
shotroot wn-09-csd-maximized
cw=$(size | cut -dx -f1); click $((cw - 78)) 22; sleep 2.5
check "WN-csd-restore: app restore button" "no 1288x828" "$(wmstate | grep -q MAXIMIZED_HORZ && echo yes || echo no) $(size)"
set -- $(abs); x0=$1; y0=$2
# empty title area between the branch chip and the sync button (window x 930)
xdotool mousemove --window $w 930 31 mousedown 1; sleep 0.3; xdotool mousemove $((x0 + 980)) $((y0 + 80)); sleep 0.3; xdotool mousemove $((x0 + 1030)) $((y0 + 131)); sleep 0.3; xdotool mouseup 1; sleep 1.5
set -- $(abs); check "WN-csd-drag: drag by the empty title area moves the window by 100,100" "$((x0 + 100)) $((y0 + 100))" "$1 $2"
shotroot wn-10-csd-dragged
cw=$(size | cut -dx -f1); click $((cw - 124)) 31; sleep 2
check "WN-csd-minimize: app minimize button" "Iconic" "$(xprop -id $w WM_STATE | sed -n 's/.*window state: //p')"
xdotool windowactivate $w; sleep 2
pid=$(apppid); cw=$(size | cut -dx -f1); click $((cw - 32)) 31
for i in $(seq 1 40); do running "$pid" || break; sleep 0.5; done
check "WN-csd-close: app close button closes" "exited" "$(running "$pid" && echo running || echo exited)"