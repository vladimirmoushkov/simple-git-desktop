#!/bin/bash
# The rules that must hold (drafts, undo with staging, squash, force-with-lease rewrite, close during a write), with
# real input on the packaged app and the result compared with the Git command line.
#   docker exec -u qa <container> bash /qa/scenario-rules.sh
. /qa/lib.sh
RESULTS=/evidence/results-rules.txt; : >"$RESULTS"
gitsetup
rm -rf ~/r && mkdir -p ~/r && cd ~/r
git init -q --bare remote.git
git clone -q remote.git w 2>/dev/null; cd w
for i in 1 2 3 4 5 6; do echo "c$i" >>"f$i.txt"; git add .; git commit -qm "commit $i"; done
git push -q origin main 2>/dev/null
git worktree add -q ../w-linked -b linked 2>/dev/null
git clone -q ~/r/remote.git ~/r/other 2>/dev/null
echo undo >u.txt; git add u.txt; git commit -qm "undo me"
echo staged >s.txt; git add s.txt; echo unstaged >>f1.txt
launch ~/r/w; waitwin || exit 1
key ctrl+1; sleep 1; shot ru-01-open
# Message box: y=685 with the unpushed strip (HEAD "undo me" is not pushed).
MSG_Y=708

# ---------------------------------------------------------------- drafts
click 190 $MSG_Y; typetext "Draft one"; key ctrl+2; sleep 2; key ctrl+1; sleep 2
shot ru-02-draft-after-view-switch
key ctrl+shift+t; sleep 1.5; typetext w-linked; key Return; sleep 5
key ctrl+1; sleep 1; shot ru-03-linked-worktree
click 190 708; typetext "Linked draft"; sleep 1
key ctrl+shift+t; sleep 1.5; key Up; key Up; key Return; sleep 5; key ctrl+1; sleep 2
shot ru-04-draft-back-in-main
sleep 3
check "R-draft-file: drafts on disk for both checkouts" "Draft one|Linked draft" \
  "$(jq -r '[.[] .Text] | sort | join("|")' ~/settings.drafts.json 2>/dev/null)"
printf '#!/bin/sh\necho "pre-commit hook refused this commit" >&2\nexit 1\n' >~/r/w/.git/hooks/pre-commit; chmod +x ~/r/w/.git/hooks/pre-commit
head_before=$(git -C ~/r/w rev-parse HEAD)
click 190 $MSG_Y; key ctrl+Return; sleep 4
shot ru-05-failed-commit
check "R-failed-commit-head: a refused commit leaves HEAD" "$head_before" "$(git -C ~/r/w rev-parse HEAD)"
check "R-failed-commit-index: s.txt still staged" "s.txt" "$(git -C ~/r/w diff --cached --name-only)"
sleep 3
check "R-failed-commit-draft: draft kept after the failed commit" "Draft one" \
  "$(jq -r '.["/home/qa/r/w/.git"].Text' ~/settings.drafts.json 2>/dev/null)"
rm ~/r/w/.git/hooks/pre-commit

# ---------------------------------------------------------------- undo with other changes staged
cp -a ~/r/w ~/r/twin; git -C ~/r/twin reset -q --soft HEAD~1
key ctrl+2; sleep 3; click 60 161; sleep 1; move 60 165; click 359 170; sleep 2; shot ru-06-undo-confirm
click 779 500; sleep 4
shot ru-07-after-undo
check "R-undo-head: HEAD moves back to commit 6" "commit 6" "$(git -C ~/r/w log -1 --format=%s)"
check "R-undo-staging: index = git reset --soft HEAD~1 (s.txt stays staged, u.txt staged)" "$(index_of ~/r/twin)" "$(index_of ~/r/w)"
check "R-undo-worktree: unstaged change kept" "$(git -C ~/r/twin diff | sha256sum)" "$(git -C ~/r/w diff | sha256sum)"

# ---------------------------------------------------------------- squash commits 3, 4, 5 (commit 6 stays on top)
w=~/r/w
old_head_tree=$(git -C $w rev-parse HEAD^{tree}); old_c5_tree=$(git -C $w rev-parse HEAD~1^{tree}); old_c2=$(git -C $w rev-parse HEAD~4)
old_count=$(git -C $w rev-list --count HEAD); old_index=$(index_of $w); old_diff=$(git -C $w diff | sha256sum)
key ctrl+2; sleep 3; click 60 207; key shift+Down shift+Down; sleep 1.5; shot ru-08-squash-selection
click 266 476; sleep 3; shot ru-09-squash-dialog
click 849 588; sleep 6; shot ru-10-after-squash
check "R-squash-count: three commits become one" "$((old_count - 2))" "$(git -C $w rev-list --count HEAD)"
check "R-squash-tree: HEAD tree unchanged" "$old_head_tree" "$(git -C $w rev-parse HEAD^{tree})"
check "R-squash-squashed-tree: squashed commit has commit 5's tree" "$old_c5_tree" "$(git -C $w rev-parse HEAD~1^{tree})"
check "R-squash-base: parent of the squashed commit is commit 2" "$old_c2" "$(git -C $w rev-parse HEAD~2)"
check "R-squash-later: commit 6 kept on top" "commit 6" "$(git -C $w log -1 --format=%s)"
check "R-squash-message: messages joined oldest first" "$(printf 'commit 3\n\ncommit 4\n\ncommit 5')" "$(git -C $w log -1 --skip=1 --format=%B | sed -e :a -e '/^\n*$/{$d;N;ba' -e '}')"
check "R-squash-staged: index kept" "$old_index" "$(index_of $w)"
check "R-squash-unstaged: unstaged change kept" "$old_diff" "$(git -C $w diff | sha256sum)"

# ---------------------------------------------------------------- rewrite remote branch, remote moved after the fetch
key F5; sleep 3
note "status before rewrite: $(git -C $w status -sb | head -n 1)"
local_before=$(git -C $w rev-parse main)
click 1216 22; sleep 1.5; shot ru-11-sync-menu
click 1042 149; sleep 3; shot ru-12-rewrite-dialog
( cd ~/r/other && git pull -q 2>/dev/null; echo moved >moved.txt; git add moved.txt; git commit -qm "remote moved"; git push -q origin main 2>/dev/null )
remote_moved=$(git -C ~/r/remote.git rev-parse main)
click 634 444; typetext main; click 750 500; sleep 6
shot ru-13-rewrite-rejected
check "R-rewrite-lease-remote: remote keeps the commit pushed after the last fetch" "$remote_moved" "$(git -C ~/r/remote.git rev-parse main)"
check "R-rewrite-lease-local: local branch left as it was" "$local_before" "$(git -C $w rev-parse main)"
# The same with an up-to-date fetch succeeds (git push --force-with-lease semantics).
key ctrl+shift+f; sleep 5
note "status after fetch: $(git -C $w status -sb | head -n 1)"
click 1216 22; sleep 1.5; shot ru-14-sync-menu-2
click 1042 149; sleep 3; click 634 444; typetext main; click 750 500; sleep 6
shot ru-15-rewrite-done
check "R-rewrite-after-fetch: remote replaced by the local branch" "$local_before" "$(git -C ~/r/remote.git rev-parse main)"

# ---------------------------------------------------------------- close the window while a commit is being written
printf '#!/bin/sh\nsleep 12\nexit 0\n' >$w/.git/hooks/pre-commit; chmod +x $w/.git/hooks/pre-commit
key ctrl+1; sleep 2
click 190 708; key ctrl+a BackSpace; typetext "slow commit"; key ctrl+Return; sleep 3
shot ru-16-commit-running
pid=$(apppid); xdotool key alt+F4; sleep 1.5; shot ru-17-close-requested
note "after Alt+F4 during the commit: app $(kill -0 "$pid" 2>/dev/null && echo still running || echo exited)"
for i in $(seq 1 60); do kill -0 "$pid" 2>/dev/null || break; sleep 0.5; done
[ -n "$(win)" ] && shot ru-18-after-wait
note "30 s later: app $(kill -0 "$pid" 2>/dev/null && echo 'still running (window open)' || echo exited)"
check "R-close-write-commit: the commit completed" "slow commit" "$(git -C $w log -1 --format=%s)"
checktrue "R-close-write-lock: no index.lock left" test ! -e $w/.git/index.lock
check "R-close-write-index: nothing left staged" "" "$(git -C $w diff --cached --name-only)"
checktrue "R-close-write-fsck: git fsck clean" git -C $w fsck --no-progress
rm -f $w/.git/hooks/pre-commit
if kill -0 "$pid" 2>/dev/null; then xdotool key alt+F4; sleep 3; note "second Alt+F4: app $(kill -0 "$pid" 2>/dev/null && echo still running || echo exited)"; fi
