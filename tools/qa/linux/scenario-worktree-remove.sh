#!/bin/bash
# Worktree removal with real input (Xvfb + openbox, xdotool), compared with `git worktree remove` on a twin copy:
# the open linked worktree (3 runs), another linked worktree (2 runs), a locked and a dirty worktree (must be refused),
# and Core's fallback path: `.git/worktrees` made non-writable (chmod 555) so `git worktree remove` deletes the folder
# and then fails on the entry, released after ~1.5 s (once) or not released at all (once).
#   docker exec -u qa <container> bash /qa/scenario-worktree-remove.sh
. /qa/lib.sh
RESULTS=/evidence/results-worktree-remove.txt; : >"$RESULTS"
gitsetup
# Worktree flyout: chip at x 391; with a filter that leaves one row, the row centre is y 107, delete at x 731.
names() { git -C "$1" worktree list --porcelain | awk '/^worktree /{n=$2; sub(".*/", "", n)} /^branch /{print n, $2}' | sort | tr '\n' ';'; }
entries() { ls "$1/.git/worktrees" 2>/dev/null | sort | tr '\n' ' '; }
setup() {
  rm -rf ~/wr; mkdir ~/wr; cd ~/wr; git init -q w; cd w; echo a >a.txt; git add .; git commit -qm init
  for n in "$@"; do git worktree add -q "../w-$n" -b "$n"; done; cd
  rm -rf ~/twin; cp -a ~/wr ~/twin
  # the twin's worktree metadata points at ~/wr; rewrite it to ~/twin so the CLI acts on the copy
  for f in ~/twin/w/.git/worktrees/*/gitdir; do sed -i 's#/home/qa/wr/#/home/qa/twin/#' "$f"; done
  for f in ~/twin/w-*/.git; do sed -i 's#/home/qa/wr/#/home/qa/twin/#' "$f"; done
}
delete_via_flyout() {  # $1 = worktree folder name
  key ctrl+shift+t; sleep 1.5; typetext "$1"; sleep 1; move 600 107; sleep 0.5; click 731 107; sleep 2
}
confirm_delete() { click 771 476; sleep 6; }

# --- the open linked worktree, 3 runs
for r in 1 2 3; do
  stopapp; export SETTINGS=/home/qa/s-open-$r.json; rm -f "$SETTINGS"
  setup a b; launch ~/wr/w-a; waitwin
  delete_via_flyout w-a; shot "wr-open-$r-confirm"; confirm_delete; shot "wr-open-$r-after"
  git -C ~/twin/w worktree remove ../w-a
  check "WR-open-$r-list: worktree list = git worktree remove on the twin" "$(names ~/twin/w)" "$(names ~/wr/w)"
  check "WR-open-$r-entries: .git/worktrees entries = twin" "$(entries ~/twin/w)" "$(entries ~/wr/w)"
  checktrue "WR-open-$r-folder: folder removed" test ! -e ~/wr/w-a
  check "WR-open-$r-branch: branch kept" "$(git -C ~/twin/w branch --list a | tr -d ' *')" "$(git -C ~/wr/w branch --list a | tr -d ' *')"
  check "WR-open-$r-fallback: the app now shows the main checkout" "w · Git Worktree Client" "$(xdotool getwindowname "$(win)")"
done

# --- another linked worktree (not the open one), 2 runs
for r in 1 2; do
  stopapp; export SETTINGS=/home/qa/s-other-$r.json; rm -f "$SETTINGS"
  setup a b; launch ~/wr/w; waitwin
  delete_via_flyout w-b; confirm_delete; shot "wr-other-$r-after"
  git -C ~/twin/w worktree remove ../w-b
  check "WR-other-$r-list: worktree list = twin" "$(names ~/twin/w)" "$(names ~/wr/w)"
  check "WR-other-$r-entries: .git/worktrees entries = twin" "$(entries ~/twin/w)" "$(entries ~/wr/w)"
  checktrue "WR-other-$r-folder: folder removed" test ! -e ~/wr/w-b
  check "WR-other-$r-still-main: the main checkout stays open" "w · Git Worktree Client" "$(xdotool getwindowname "$(win)")"
done

# --- locked and dirty worktrees are refused
stopapp; export SETTINGS=/home/qa/s-refuse.json; rm -f "$SETTINGS"
setup lk dt; git -C ~/wr/w worktree lock --reason qa ../w-lk; echo dirty >>~/wr/w-dt/a.txt
before=$(names ~/wr/w)
launch ~/wr/w; waitwin
key ctrl+shift+t; sleep 1.5; typetext w-lk; sleep 1; move 600 107; sleep 0.5; shot wr-locked-row
click 731 107; sleep 2; shot wr-locked-after-click   # the action at this position is Unlock for a locked row
note "locked row: worktree list after a click on the row action position: $(git -C ~/wr/w worktree list --porcelain | grep -c '^locked') locked"
git -C ~/wr/w worktree lock --reason qa ../w-lk 2>/dev/null   # re-lock in case the click unlocked it
key Escape; sleep 1
delete_via_flyout w-dt; shot wr-dirty-dialog
click 793 455; sleep 2
check "WR-refuse: locked and dirty worktrees still listed, folders intact" "$before yes yes" \
  "$(names ~/wr/w) $(test -d ~/wr/w-lk && echo yes) $(grep -q dirty ~/wr/w-dt/a.txt && echo yes)"
git -C ~/twin/w worktree lock ../w-lk 2>/dev/null; echo dirty >>~/twin/w-dt/a.txt
note "CLI on the twin: locked -> $(git -C ~/twin/w worktree remove ../w-lk 2>&1 | head -1); dirty -> $(git -C ~/twin/w worktree remove ../w-dt 2>&1 | head -1)"

# --- Core's fallback: remove fails after the folder is deleted. A second worktree (w-moved) has its folder moved away
# (not deleted on purpose): it must still be listed afterwards and keep its entry.
moved_state() { echo "listed=$(git -C ~/wr/w worktree list --porcelain | grep -c '^worktree .*/w-moved$') entry=$(test -d ~/wr/w/.git/worktrees/w-moved && echo yes || echo no)"; }
stopapp; export SETTINGS=/home/qa/s-fallback.json; rm -f "$SETTINGS"
setup c moved; mkdir -p ~/away; mv ~/wr/w-moved ~/away/; launch ~/wr/w; waitwin
delete_via_flyout w-c; shot wr-fallback-confirm
chmod 555 ~/wr/w/.git/worktrees
( sleep 1.5; chmod 755 ~/wr/w/.git/worktrees ) &
confirm_delete; sleep 4; shot wr-fallback-after
check "WR-fallback-list: w-c gone from git worktree list" "" "$(git -C ~/wr/w worktree list --porcelain | grep '^worktree .*/w-c$')"
check "WR-fallback-entry: .git/worktrees/w-c removed" "no" "$(test -d ~/wr/w/.git/worktrees/w-c && echo yes || echo no)"
check "WR-fallback-prune: git worktree prune -v --dry-run mentions nothing about w-c" "" "$(git -C ~/wr/w worktree prune -v --dry-run 2>&1 | grep w-c)"
note "fallback (released): prune dry-run says: $(git -C ~/wr/w worktree prune -v --dry-run 2>&1 | tr '\n' ' ')"
checktrue "WR-fallback-folder: folder removed" test ! -e ~/wr/w-c
check "WR-fallback-branch: branch c kept" "c" "$(git -C ~/wr/w branch --list c | tr -d ' *')"
check "WR-fallback-moved: the moved-away worktree is still listed and keeps its entry" "listed=1 entry=yes" "$(moved_state)"

# --- the same, never released: success reported, the entry stays (stated limit), the moved worktree untouched
stopapp; export SETTINGS=/home/qa/s-fallback2.json; rm -f "$SETTINGS"
setup d moved; rm -rf ~/away; mkdir -p ~/away; mv ~/wr/w-moved ~/away/; launch ~/wr/w; waitwin
delete_via_flyout w-d
chmod 555 ~/wr/w/.git/worktrees
confirm_delete; sleep 10; shot wr-fallback-unreleased
note "unreleased: git worktree list now: $(names ~/wr/w); entries: $(entries ~/wr/w); folder $(test -e ~/wr/w-d && echo present || echo gone)"
chmod 755 ~/wr/w/.git/worktrees
check "WR-unreleased-list: w-d gone from git worktree list" "" "$(git -C ~/wr/w worktree list --porcelain | grep '^worktree .*/w-d$')"
check "WR-unreleased-entry: the w-d entry stays (stated limit)" "yes" "$(test -d ~/wr/w/.git/worktrees/w-d && echo yes || echo no)"
check "WR-unreleased-moved: the moved-away worktree is still listed and keeps its entry" "listed=1 entry=yes" "$(moved_state)"
checktrue "WR-alive: app running" appalive