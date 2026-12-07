#!/bin/bash
# Window placement at scale factors under the current display + window manager, fresh settings each time:
# client geometry right after mapping and 1 s / 4 s later, _NET_FRAME_EXTENTS, minimum-size hint, and whether the
# whole frame is inside the screen. Root screenshots /evidence/fit-<label>.png.
#   docker exec -u qa <c> bash /qa/scale-fit.sh
. /qa/lib.sh
gitsetup
rm -rf ~/fit; git init -q ~/fit; cd ~/fit; printf 'a\nb\n' >a.txt; git add .; git commit -qm init; echo c >>a.txt; cd
screen=$(xdpyinfo | sed -n 's/.*dimensions: *\([0-9]*\)x\([0-9]*\).*/\1 \2/p'); set -- $screen; SW=$1; SH=$2
geo() { xwininfo -id "$1" | awk '/Absolute upper-left X/{x=$NF} /Absolute upper-left Y/{y=$NF} /Width:/{w=$NF} /Height:/{h=$NF} END{print x, y, w, h}'; }
run() {
  local label=$1; shift
  stopapp; export SETTINGS=/home/qa/settings-fit-$label.json; rm -f "$SETTINGS"
  env "$@" bash -c '. /qa/lib.sh; launch ~/fit'
  local w=""; for i in $(seq 1 400); do w=$(win); [ -n "$w" ] && break; sleep 0.05; done
  [ -n "$w" ] || { echo "$label: no window"; return; }
  local g0 g1 g4; g0=$(geo "$w"); sleep 1; g1=$(geo "$w"); sleep 3; g4=$(geo "$w")
  local fe; fe=$(xprop -id "$w" _NET_FRAME_EXTENTS | sed 's/.*= *//')
  local min; min=$(xprop -id "$w" WM_NORMAL_HINTS | sed -n 's/.*minimum size: *//p')
  set -- $g4; local x=$1 y=$2 cw=$3 ch=$4
  local l r t b; IFS=', ' read -r l r t b <<<"$fe"
  local inside=no
  [ $((x - l)) -ge 0 ] && [ $((y - t)) -ge 0 ] && [ $((x + cw + r)) -le "$SW" ] && [ $((y + ch + b)) -le "$SH" ] && inside=yes
  echo "$label: client after map [$g0] after 1 s [$g1] after 4 s [$g4] (x y w h); frame extents l,r,t,b = $fe; min $min; frame inside ${SW}x${SH}: $inside"
  shotroot "fit-$label"
}
run scale2.0 AVALONIA_GLOBAL_SCALE_FACTOR=2
run scale1.5 AVALONIA_GLOBAL_SCALE_FACTOR=1.5
echo "Xft.dpi: 144" | xrdb -merge; run xftdpi144 SIMPLE_GIT_DESKTOP_DUMMY=1; echo "Xft.dpi: 96" | xrdb -merge
run scale1.0 SIMPLE_GIT_DESKTOP_DUMMY=1
stopapp
