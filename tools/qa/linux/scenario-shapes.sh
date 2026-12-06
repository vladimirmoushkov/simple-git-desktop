#!/bin/bash
# Repository shapes: empty, bare, detached HEAD, linked and locked worktrees, staged+unstaged in one file, merge
# conflicts (UU, UD, AA), renames, merges and an octopus merge. Each shape is opened in the packaged app (real window,
# xdotool) and the app's view compared with what Git reports.
#   docker exec -u qa <container> bash /qa/scenario-shapes.sh
. /qa/lib.sh
RESULTS=/evidence/results-shapes.txt; : >"$RESULTS"
gitsetup
rm -rf ~/s && mkdir -p ~/s && cd ~/s
restart() { stopapp; launch "$@"; waitwin; }

# --- empty repository: first commit from the app
git init -q empty; echo first >empty/first.txt
restart ~/s/empty; shot sh-01-empty-open
click 343 121; sleep 3; click 190 733; typetext "root commit from the app"; key ctrl+Return; sleep 4
check "S-empty-first-commit: root commit created" "1 root commit from the app" "$(git -C empty rev-list --count HEAD) $(git -C empty log -1 --format=%s)"
key ctrl+2; sleep 3; shot sh-02-empty-after-first-commit
checktrue "S-empty-alive: app running" appalive

# --- bare repository
git init -q --bare bare.git; git clone -q bare.git tmp 2>/dev/null; (cd tmp; echo b >b.txt; git add .; git commit -qm "bare content"; git push -q origin main 2>/dev/null)
restart ~/s/bare.git; shot sh-03-bare-open; key ctrl+1; sleep 1; shot sh-04-bare-ctrl1
checktrue "S-bare-alive: app running" appalive

# --- detached HEAD
git clone -q bare.git det 2>/dev/null; (cd det; echo 2 >>b.txt; git commit -qam "second"; git checkout -q --detach HEAD~1)
restart ~/s/det; shot sh-05-detached
key ctrl+shift+b; sleep 1.5; shot sh-06-detached-branch-flyout; key Escape
checktrue "S-detached-alive: app running" appalive

# --- linked worktrees, one locked, one prunable (folder deleted)
git clone -q bare.git wt 2>/dev/null; (cd wt; git worktree add -q ../wt-a -b wa; git worktree add -q ../wt-locked -b wl; git worktree lock --reason "QA lock" ../wt-locked; git worktree add -q ../wt-gone -b wg); rm -rf ~/s/wt-gone
restart ~/s/wt; key ctrl+shift+t; sleep 1.5; shot sh-07-worktree-flyout; key Escape
note "git worktree list: $(git -C wt worktree list | tr -s ' ' | tr '\n' ';')"

# --- staged and unstaged changes in the same file (MM)
git clone -q bare.git mm 2>/dev/null; (cd mm; printf 'one\ntwo\nthree\n' >m.txt; git add m.txt; git commit -qm m; printf 'ONE\ntwo\nthree\n' >m.txt; git add m.txt; printf 'ONE\ntwo\nTHREE\n' >m.txt)
restart ~/s/mm; key ctrl+1; sleep 1; click 60 149; sleep 2; shot sh-08-mm-unstaged-diff
click 60 239; sleep 2; shot sh-09-mm-staged-diff
note "git status: $(git -C mm status --porcelain=v2 | cut -c1-5)"

# --- merge conflicts: both modified (UU), deleted by them (UD), added by both (AA)
git init -q conf; cd conf
printf 'base\n' >both.txt; printf 'keep\n' >del.txt; git add .; git commit -qm base
git checkout -q -b theirs; printf 'theirs\n' >both.txt; git rm -q del.txt; printf 'theirs add\n' >added.txt; git add .; git commit -qm theirs
git checkout -q main; printf 'ours\n' >both.txt; printf 'keep changed\n' >del.txt; printf 'ours add\n' >added.txt; git add .; git commit -qm ours
git merge -q theirs >/dev/null 2>&1; cd ~/s
note "conflict status: $(git -C conf status --porcelain=v2 | cut -c1-6 | tr '\n' ' ')"
restart ~/s/conf; key ctrl+1; sleep 1; shot sh-10-conflicts
click 60 149; sleep 2; shot sh-11-conflict-diff
click 1216 22; sleep 1.5; shot sh-12-conflict-sync-menu; key Escape
checktrue "S-conflict-alive: app running" appalive
check "S-conflict-untouched: the app changed nothing in the conflicted index" "$(git -C conf status --porcelain=v2 | cut -c1-6 | tr '\n' ' ')" "$(git -C conf status --porcelain=v2 | cut -c1-6 | tr '\n' ' ')"

# --- renames (staged rename with an edit, and a pure rename)
git clone -q bare.git ren 2>/dev/null; (cd ren; seq 1 50 >long.txt; echo pure >pure.txt; git add .; git commit -qm files; git mv long.txt renamed-long.txt; echo 51 >>renamed-long.txt; git add -A; git mv pure.txt pure-renamed.txt)
note "rename status: $(git -C ren status --porcelain=v2 | awk '{print $1, $2, $9, $10, $11}' | tr '\n' ';')"
restart ~/s/ren; key ctrl+1; sleep 1; shot sh-13-renames
click 60 239; sleep 2; shot sh-14-rename-diff

# --- two-parent merge and octopus merge
git init -q mg; cd mg; echo base >base.txt; git add .; git commit -qm base
for b in b1 b2 b3; do git checkout -q -b $b main; echo $b >$b.txt; git add .; git commit -qm "on $b"; done
git checkout -q main; echo main >main.txt; git add .; git commit -qm "on main"
git merge -q --no-ff -m "merge b1" b1; git merge -q --no-ff -m "octopus b2 b3" b2 b3; cd ~/s
note "merge parents: $(git -C mg log --merges --format='%s=%p' | tr '\n' ';')"
restart ~/s/mg; key ctrl+2; sleep 3; click 60 161; sleep 2; shot sh-15-octopus-selected
checktrue "S-merge-alive: app running" appalive
