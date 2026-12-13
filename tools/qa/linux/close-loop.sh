#!/bin/bash
# Close-leaves-process check: N rounds of launch, minimize, restore, edit a file, Alt+F4; the process must exit.
#   docker exec -u qa <container> bash /qa/close-loop.sh <rounds> [csd]
. /qa/lib.sh
RESULTS=/evidence/results-close-loop.txt
rounds=${1:-8}; mode=${2:-wm}
gitsetup; rm -rf ~/cl && git init -q ~/cl && cd ~/cl && echo a >a.txt && git add . && git commit -qm init && cd ~
for r in $(seq 1 "$rounds"); do
  export SETTINGS=/home/qa/settings-cl-$r.json; rm -f "$SETTINGS"
  if [ "$mode" = csd ]; then launch ~/cl; else SIMPLE_GIT_DESKTOP_LINUX_SYSTEM_FRAME=1 launch ~/cl; fi
  waitwin; pid=$(apppid); w=$(win)
  xdotool windowminimize "$w"; sleep 2; xdotool windowactivate "$w"; sleep 2
  echo "edit $r" >>~/cl/a.txt; sleep 2; shot "cl-$mode-$r-before-close"
  if [ "$mode" = csd ]; then ww=$(xwininfo -id "$w" | sed -n 's/.*Width: *//p'); click $((ww - 32)) 31; else xdotool key alt+F4; fi
  for i in $(seq 1 60); do running "$pid" || break; sleep 0.5; done
  if running "$pid"; then
    st=$(grep -E '^(State|Threads)' /proc/$pid/status | tr -s '\t\n' '  ')
    maps=$(for x in $(xdotool search --pid "$pid" 2>/dev/null); do xwininfo -id "$x" | grep -o 'Map State: [A-Za-z]*'; done | sort | uniq -c | tr '\n' ' ')
    echo "FAIL  close-$mode round $r: process $pid still running 30 s after the close ($st; windows: ${maps:-none})" | tee -a "$RESULTS"
    kill "$pid"; sleep 2; running "$pid" && kill -9 "$pid"
  else echo "PASS  close-$mode round $r: exited" | tee -a "$RESULTS"; fi
done