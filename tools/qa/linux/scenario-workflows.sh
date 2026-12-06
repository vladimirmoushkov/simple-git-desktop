#!/bin/bash
# Workflow scenario: real input on the packaged app (Xvfb + openbox, xdotool), each write compared with the same
# Git commands run on a twin copy of the repository. Run as the qa user inside a QA container:
#   docker exec -u qa <container> bash /qa/scenario-workflows.sh
. /qa/lib.sh
RESULTS=/evidence/results-workflows.txt; : >"$RESULTS"
gitsetup
rm -rf ~/r && mkdir -p ~/r && cd ~/r
git init -q --bare remote.git
git clone -q remote.git work 2>/dev/null; cd work
printf 'line1\nline2\nline3\n' >a.txt; echo hello >b.txt; git add -A; git commit -qm "c1: first"
echo more >>b.txt; git commit -qam "c2: second"; echo again >>b.txt; git commit -qam "c3: third"
git push -q origin main 2>/dev/null
git clone -q ~/r/remote.git ~/r/other 2>/dev/null
printf 'line1\nline2 changed\nline3\n' >a.txt; echo n1 >n1.txt; echo n2 >n2.txt; echo n3 >n3.txt
cp -a ~/r/work ~/r/twin
note "git $(git --version | cut -d' ' -f3); repository ~/r/work with 3 commits, remote ~/r/remote.git (bare, local folder)"

launch ~/r/work; waitwin || exit 1
shot wf-01-open

# --- several files: Shift+Down and the context menu's exact count
click 60 149; key shift+Down shift+Down
click 60 175 3; sleep 1; shot wf-02-context-menu
click 130 193; sleep 3
git -C ~/r/twin add a.txt n1.txt n2.txt
check "W-stage-several: context menu 'Stage 3 files' = git add a n1 n2" "$(index_of ~/r/twin)" "$(index_of ~/r/work)"
shot wf-03-staged-three

# --- one staged file unstaged from the keyboard (Enter)
click 60 239; key Return; sleep 3
git -C ~/r/twin restore --staged a.txt
check "W-unstage-key: Enter on staged a.txt = git restore --staged a.txt" "$(index_of ~/r/twin)" "$(index_of ~/r/work)"
shot wf-04-unstaged-one

# --- one file staged from the keyboard (Space): first unstaged row is a.txt
click 60 149; key space; sleep 3
git -C ~/r/twin add a.txt
check "W-stage-key: Space on a.txt = git add a.txt" "$(index_of ~/r/twin)" "$(index_of ~/r/work)"
shot wf-05-staged-space

# --- Stage all (section header button)
click 343 121; sleep 3
git -C ~/r/twin add -A
check "W-stage-all: header Stage all = git add -A" "$(index_of ~/r/twin)" "$(index_of ~/r/work)"
shot wf-06-stage-all

# --- fetch and pull (upstream moved)
cd ~/r/other; echo upstream >u.txt; git add u.txt; git commit -qm "u1: upstream change"; git push -q origin main 2>/dev/null; cd ~
key ctrl+shift+f; sleep 5
check "W-fetch: Ctrl+Shift+F updates origin/main" "$(git -C ~/r/remote.git rev-parse main)" "$(git -C ~/r/work rev-parse origin/main)"
shot wf-07-after-fetch
key ctrl+shift+l; sleep 6
check "W-pull: Ctrl+Shift+L fast-forwards main with staged changes kept" "$(git -C ~/r/remote.git rev-parse main)" "$(git -C ~/r/work rev-parse HEAD)"
git -C ~/r/twin pull -q --ff-only 2>/dev/null
check "W-pull-index: index after pull = git pull --ff-only on the twin" "$(index_of ~/r/twin)" "$(index_of ~/r/work)"
shot wf-08-after-pull

# --- commit with the identity, compared with git commit on the twin
click 190 733; typetext "W commit: four files"; key ctrl+Return; sleep 4
GIT_AUTHOR_DATE=$(git -C ~/r/work log -1 --format=%aI) GIT_COMMITTER_DATE=$(git -C ~/r/work log -1 --format=%cI) \
  git -C ~/r/twin commit -qm "W commit: four files"
check "W-commit-tree: commit tree = git commit on the twin" "$(git -C ~/r/twin rev-parse HEAD^{tree})" "$(git -C ~/r/work rev-parse HEAD^{tree})"
check "W-commit-meta: author, message, parent" "$(git -C ~/r/twin log -1 --format='%an <%ae>|%B|%P')" "$(git -C ~/r/work log -1 --format='%an <%ae>|%B|%P')"
check "W-commit-id: identical commit object (same dates)" "$(git -C ~/r/twin rev-parse HEAD)" "$(git -C ~/r/work rev-parse HEAD)"
shot wf-09-committed

# --- push
key ctrl+shift+p; sleep 6
check "W-push: Ctrl+Shift+P updates the bare remote" "$(git -C ~/r/work rev-parse HEAD)" "$(git -C ~/r/remote.git rev-parse main)"
check "W-push-tracking: origin/main = HEAD" "$(git -C ~/r/work rev-parse HEAD)" "$(git -C ~/r/work rev-parse origin/main)"
shot wf-10-pushed
key F5; sleep 3; shot wf-10b-pushed-after-f5

# --- refresh with a diff open: edit the shown file outside the app, F5
echo "edit 1" >>~/r/work/a.txt; key F5; sleep 3; click 60 149; sleep 2
shot wf-11-diff-open
echo "EXTERNAL EDIT LINE" >>~/r/work/a.txt; key F5; sleep 3
shot wf-12-diff-after-f5

# --- branches: create, switch, delete
key ctrl+shift+b; sleep 1.5; click 570 138; sleep 1.5; typetext qa-branch; key Return; sleep 4
check "W-branch-create: New branch switches to qa-branch" "qa-branch" "$(git -C ~/r/work branch --show-current)"
git -C ~/r/twin switch -q -c qa-branch 2>/dev/null
shot wf-13-branch-created
key ctrl+shift+b; sleep 1.5; typetext main; key Return; sleep 4
check "W-branch-switch: choosing main switches (local edits carried)" "main" "$(git -C ~/r/work branch --show-current)"
shot wf-14-branch-switched
key ctrl+shift+b; sleep 1.5; typetext qa-branch; sleep 1; move 650 99; click 833 100; sleep 1.5; shot wf-15-branch-delete-confirm
click 777 476; sleep 4
check "W-branch-delete: qa-branch deleted" "" "$(git -C ~/r/work branch --list qa-branch)"

# --- worktrees: create, switch, delete
key ctrl+shift+t; sleep 1.5; click 470 154; sleep 1.5; typetext wt-qa; sleep 1; shot wf-16-new-worktree; key Return; sleep 6
check "W-worktree-create: worktree on new branch wt-qa" "$HOME/r/work-wt-qa branch refs/heads/wt-qa" \
  "$(git -C ~/r/work worktree list --porcelain | awk '/^worktree /{w=$2} /^branch /{if (w ~ /wt-qa$/) print w, "branch", $2}')"
shot wf-17-worktree-opened
key ctrl+shift+t; sleep 1.5; key Up; key Up; key Return; sleep 4; shot wf-18-worktree-switched-main
key ctrl+shift+t; sleep 1.5; move 600 150; click 731 152; sleep 1.5; shot wf-19-worktree-delete-confirm
click 771 476; sleep 6
check "W-worktree-delete: linked worktree removed" "1" "$(git -C ~/r/work worktree list | wc -l)"
checktrue "W-worktree-delete-folder: folder removed" test ! -e ~/r/work-wt-qa
shot wf-20-after-worktree-delete

# --- clipboard: History, copy the shown commit ID
key ctrl+2; sleep 3; click 60 161; sleep 2; click 363 528; sleep 1
check "W-clipboard-commit-id: copy button = git rev-parse HEAD" "$(git -C ~/r/work rev-parse HEAD)" "$(xclip -o -selection clipboard 2>/dev/null)"
shot wf-21-history
note "app alive at end: $(appalive && echo yes || echo NO)"
