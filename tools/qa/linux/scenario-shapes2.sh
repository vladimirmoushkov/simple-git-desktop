#!/bin/bash
# Follow-up shapes: conflicted-file diffs vs `git diff`, rename with an edit, octopus parents 2 and 3 vs
# `git diff --name-only`, the Changes tab of a bare repository (click and Ctrl+1).
#   docker exec -u qa <container> bash /qa/scenario-shapes2.sh
. /qa/lib.sh
RESULTS=/evidence/results-shapes2.txt; : >"$RESULTS"
gitsetup
rm -rf ~/s && mkdir -p ~/s && cd ~/s
restart() { stopapp; launch "$@"; waitwin; }

# --- conflicts
git init -q conf; cd conf
printf 'base\n' >both.txt; printf 'keep\n' >del.txt; git add .; git commit -qm base
git checkout -q -b theirs; printf 'theirs\n' >both.txt; git rm -q del.txt; printf 'theirs add\n' >added.txt; git add .; git commit -qm theirs
git checkout -q main; printf 'ours\n' >both.txt; printf 'keep changed\n' >del.txt; printf 'ours add\n' >added.txt; git add .; git commit -qm ours
git merge -q theirs >/dev/null 2>&1; cd ~/s
git -C conf diff >/evidence/sh2-conflict-git-diff.txt
restart ~/s/conf; key ctrl+1; sleep 1
for i in 0 1 2; do click 60 $((149 + 26 * i)); sleep 2.5; shot "sh2-0$((i + 1))-conflict-row$i"; done
note "git diff prints $(grep -c '^diff --cc' /evidence/sh2-conflict-git-diff.txt) combined diffs with conflict markers (sh2-conflict-git-diff.txt)"

# --- rename with an edit (staged)
git init -q ren; (cd ren; seq 1 50 >long.txt; git add .; git commit -qm files; git mv long.txt renamed-long.txt; echo 51 >>renamed-long.txt; git add -A)
restart ~/s/ren; key ctrl+1; sleep 1; click 60 149; sleep 2.5; shot sh2-04-rename-with-edit

# --- octopus parents
git init -q mg; cd mg; echo base >base.txt; git add .; git commit -qm base
for b in b1 b2 b3; do git checkout -q -b $b main; echo $b >$b.txt; git add .; git commit -qm "on $b"; done
git checkout -q main; echo main >main.txt; git add .; git commit -qm "on main"
git merge -q --no-ff -m "merge b1" b1; git merge -q --no-ff -m "octopus b2 b3" b2 b3; cd ~/s
for p in 1 2 3; do note "git diff --name-only HEAD^$p HEAD: $(git -C mg diff --name-only HEAD^$p HEAD | tr '\n' ' ')"; done
restart ~/s/mg; key ctrl+2; sleep 3; click 60 161; sleep 2
click 188 538; sleep 1; shot sh2-05-parent-picker-open; key Down; key Return; sleep 2.5; shot sh2-06-parent2
click 188 538; sleep 1; key Down; key Return; sleep 2.5; shot sh2-07-parent3
# merge b1 (two parents)
click 60 207; sleep 2; click 188 538; sleep 1; key Down; key Return; sleep 2.5; shot sh2-08-merge-parent2
note "merge b1: git diff --name-only HEAD~1^2 HEAD~1: $(git -C mg diff --name-only HEAD~1^2 HEAD~1 | tr '\n' ' ')"

# --- bare repository: the Changes tab
git init -q --bare bare.git; git clone -q bare.git tmp 2>/dev/null; (cd tmp; echo b >b.txt; git add .; git commit -qm "bare content"; git push -q origin main 2>/dev/null)
restart ~/s/bare.git; sleep 1; shot sh2-09-bare-open
click 41 88; sleep 2; shot sh2-10-bare-click-changes
key ctrl+2; sleep 1; key ctrl+1; sleep 2; shot sh2-11-bare-ctrl1
checktrue "S2-alive: app running" appalive
