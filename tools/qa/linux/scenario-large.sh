#!/bin/bash
# Large history and very large diff on a copy of the shared `large` fixture (mounted read-only at /fixtures/large.git
# by run-container.ps1 -Mount; copied into the container, Windows worktree metadata dropped in the copy).
#   docker exec -u qa <container> bash /qa/scenario-large.sh
. /qa/lib.sh
RESULTS=/evidence/results-large.txt; : >"$RESULTS"
gitsetup
if [ ! -d ~/large/.git ]; then
  mkdir -p ~/large && cp -a /fixtures/large.git ~/large/.git && rm -rf ~/large/.git/worktrees
  git -C ~/large config core.bare false; git -C ~/large config core.filemode true; git -C ~/large config core.ignorecase false
  git -C ~/large reset -q --hard
fi
cd ~/large
note "fixture copy: $(git rev-list --count HEAD) commits, $(git ls-files | wc -l) paths"
echo "# QA" >>README.md
export SETTINGS=/home/qa/settings-large.json; rm -f "$SETTINGS"
t0=$(date +%s.%N); launch ~/large; waitwin || exit 1
note "window after $(python3 -c "print(round($(date +%s.%N) - $t0 - 4, 1))") s (one run, not a measurement)"
key ctrl+2; sleep 6; shot lg-02-history
click 365 494; sleep 4; shot lg-03-page2
note "page 2 first row should be: $(git log --skip=200 -1 --format='%h %s')"
click 343 494; sleep 3
sel() { key ctrl+f; key ctrl+a; typetext "$1"; key Return; sleep 6; click 60 161; sleep "${2:-5}"; }
id=$(git rev-list HEAD | sed -n 500000p)
key ctrl+f; key ctrl+a; typetext "${id:0:12}"; key Return; sleep 8; shot lg-04-search-id
note "search ${id:0:12}: expect 1 match '$(git log -1 --format=%s "$id")'"
key ctrl+f; key ctrl+a; typetext checkpoint; key Return; sleep 25; shot lg-05-search-checkpoint
note "git log --grep=checkpoint: $(git log --grep=checkpoint --format=%h | wc -l) matches"
wide=$(git log --grep="wide change of 5000" --format=%H -1); sel "${wide:0:12}" 8
click 190 568; typetext M00/D0; sleep 3; shot lg-13-wide-filter-pos
note "filter M00/D0: git finds $(git diff-tree --no-commit-id --name-only -r "$wide" | grep -ic m00/d0) of $(git diff-tree --no-commit-id --name-only -r "$wide" | wc -l)"
key ctrl+a; key BackSpace
mg=$(git log --grep="merge topic/merge-a" --format=%H -1); sel "${mg:0:12}" 6; shot lg-14-merge-p1
click 188 538; sleep 1; key Down; key Return; sleep 4; shot lg-15-merge-p2
note "merge: git p1 $(git diff --name-only "$mg^1" "$mg" | wc -l) files, p2 $(git diff --name-only "$mg^2" "$mg" | wc -l) files"
oc=$(git log --grep="octopus merge" --format=%H -1); sel "${oc:0:12}" 6
click 188 538; sleep 1; key Down; key Down; key Return; sleep 4; shot lg-17-oct-p3
note "octopus: git p1 $(git diff --name-only "$oc^1" "$oc" | wc -l), p3 $(git diff --name-only "$oc^3" "$oc" | wc -l) files"
big=$(git log --grep="rewrite 60k-line" --format=%H -1); sel "${big:0:12}" 15; shot lg-08-60k
note "60k: git numstat $(git diff --numstat "$big~1" "$big" | tr '\t' ' ')"
click 1000 300; key ctrl+End; sleep 4; shot lg-09-60k-end
# the same size in Changes, resized while open
sed -i 's/^\([AB]\) /\1x /' big/rewrite-60k.txt
key ctrl+1; key F5; sleep 6; click 60 175; sleep 12; shot lg-20-changes-60k
w=$(win); for sz in "1040 608" "1600 1000" "1100 650" "1900 1040" "1270 810"; do xdotool windowsize "$w" $sz; sleep 2.5; done; sleep 3
shot lg-21-after-resizes
checktrue "LG-alive: app running after the large-history pass" appalive
# cancel and view switches during a long search
key ctrl+2; sleep 3; key ctrl+f; key ctrl+a; typetext "zzz qa nomatch two"; key Return; sleep 1.5; shot lg-30-search-running
click 242 55; sleep 2; shot lg-31-cancelled; sleep 20; shot lg-32-cancelled-later
key ctrl+f; key ctrl+a; typetext checkpoint; key Return; sleep 1; key ctrl+1; sleep 1; key ctrl+2; sleep 1; key ctrl+1; sleep 25
shot lg-33-changes-after-switch; key ctrl+2; sleep 25; shot lg-34-history-after-switch
checktrue "LG-alive-2: app running after cancel and view switches" appalive
git checkout -q -- big/rewrite-60k.txt README.md
