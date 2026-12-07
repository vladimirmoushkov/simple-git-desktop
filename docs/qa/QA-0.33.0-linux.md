# QA 0.33.0: Linux package

Written before the project was renamed from Git Worktree Client to Simple Git Desktop; names are as they were then.

## Release packages 7935f9f (the packages that ship), 2026-12-07

**Which results come from which package.**

| Round | Linux package | Commit | What ran on it |
| --- | --- | --- | --- |
| First round | `e16acf2f…` | `b6cb391` | full matrix (rows 1–93) |
| Re-check | `22746e68…` | `9ed8581` | every first-round defect with its original steps; full regression (two runs per scenario) |
| Confirmation | `b1f878ae…` | `3fabaf0` | the confirmation list |
| Delta | `a460d05e…` | `de37dc0` | the delta list (worktree removal, self-check ×5, scale fit, macOS) |
| Final check | `eaf1ea26…` | `c286209` | the final-check list (N5, N6, worktree removal, self-check ×5, macOS) |
| **Release (this section)** | **`fc82f24c…`** | **`7935f9f`** | **only the list below** |

| | |
| --- | --- |
| Linux package | `C:\dev\git-worktree-client\artifacts\packages\0.33.0\GitWorktreeClient-0.33.0-linux-x64.tar.gz`, SHA-256 `fc82f24cc8bf8a76c6c509ea56fee9bf6ac1b7c53233723565d3548663331256` (matches `SHA256SUMS` and the manifest; manifest commit `7935f9f0fb5567192369dacc80164fc4cc610a7a`, `commitDirty: false`; re-checked in every container) |
| macOS package | `GitWorktreeClient-0.33.0-osx-arm64.zip`, SHA-256 `bb61f3311b3cf4b4109fc115343e5a73ea783fb7350c98c366dd64638a4f6fde` |
| Change since `eaf1ea26…` | N7: flyout rows share the width left by the row actions (longest text trims first); header self-check "a long worktree name trims before the row actions" |
| Worktree | `C:\dev\gwc-wt\qa` fast-forwarded to `main` (`7935f9f`) |
| Evidence | `artifacts/qa/linux/ship/` |

| # | Check | Result | Evidence (`ship/`) |
| --- | --- | --- | --- |
| 1 | `pwsh packaging/test-linux.ps1` on Ubuntu 24.04, Debian 12, Fedora 42 | **passed 3/3**: every step, including `--selfcheck --area all` with all five areas (82 s, 84 s, 91 s), `--shots`, cold launch on Xvfb, Xvfb software and (Ubuntu) weston/Xwayland, install/upgrade/uninstall, `desktop-file-validate` | `test-linux/linux-*.log` |
| 2 | `--selfcheck --area all` ×5 on Ubuntu, system frame | **4/5 passed**; run 02 failed "the context menu opens with the exact count" (N3), diagnostic line above it: `menu open False; first item _Stage selected files; selection 3 in Unstaged; label Stage 3 files; window active True; rows 9` (identical to every earlier N3 failure). "a long worktree name trims before the row actions" passed 5/5 | `selfcheck/ubuntu-24.04/` |
| 3a | N7 original steps (`w-dirty-worktree-with-a-long-name`, hover), scale 1.0 light and dark | **passed**: the title trims ("w-dirty-worktree-with-a-long-…"), the branch label "dirty" and the path stay left of the Lock/Move/Delete buttons; nothing runs under the actions; the tooltip shows the full path | `n7/m-n7-wt.png` |
| 3b | Same at scale 2.0, light and dark (row locked by then: "Locked" tag and Unlock action) | **passed** (title trims, tag and action clear) | `n7/m-n7-2x.png` |
| 3c | 60-character worktree name on a 38-character branch (`feature/forty-character-branch-name-ab`; my generated name came out 38, not 40) | **passed**: title "w-sixty-character-wo…", branch "feature/forty-characte…", path middle-trimmed, actions clear, hover and keyboard highlight | `n7/m-n7-wt.png`, `m-n7-kbd.png` |
| 3d | 70-character branch name in the branch flyout | **passed**: "release/a-seventy-character-branch…" trims before the Merge/Delete actions; the tooltip shows the full name; also trimmed at 2.0 light and dark | `n7/n7-branch70-crop.png`, `m-n7-2x.png` |
| 3e | Keyboard highlight (Down in the flyout, pointer away) instead of hover | **passed**: the highlighted long rows show their actions with the texts trimmed | `n7/m-n7-kbd.png` |
| 3f | Short names look as before (`w`, `w-s`, `main`, `s`, `short`) | **passed** (no trimming, same layout) | same |
| 3g | Lock from the long-name row; Delete from the 60-character row, compared with `git worktree list` | **passed**: `w-dirty-worktree-with-a-long-name` shows `locked`; the 60-character worktree is gone from the list and its folder removed. The first Delete attempt missed because my script clicked where the button sits for a short name (the confirmation is taller when the long name wraps); the retry on the button passed | `n7/results-n7.txt`, `n7-60-delete-confirm-2.png` |
| 4 | macOS static verification on the release zip (never started on a Mac) | **passed**: hash in `SHA256SUMS` and the manifest; seal 213 resources, 19 nested Mach-O cdhashes, 212 symlinks, 0 problems; 20 Mach-O files arm64-only; Info.plist values as before | `macos/macos-static.txt` |

**Final result:** N7 **fixed**. N3 remains intermittent: 1 of 8 self-checks on this package (5 loop runs + 3 in
`test-linux.ps1`); over the last four packages 5 of 47 self-checks (confirmation 2/23, delta 1/8, final check 1/8, release 1/8), always the same line and diagnostic. No new
findings on this package.

---

## Final check (release package c286209), 2026-12-07

**Which results come from which package.**

| Round | Linux package | Commit | What ran on it |
| --- | --- | --- | --- |
| First round | `e16acf2f…` | `b6cb391` | full matrix (rows 1–93) |
| Re-check | `22746e68…` | `9ed8581` | every first-round defect with its original steps; full regression (two runs per scenario) |
| Confirmation | `b1f878ae…` | `3fabaf0` | the confirmation list |
| Delta | `a460d05e…` | `de37dc0` | the delta list (worktree removal, self-check ×5, scale fit, macOS) |
| **Final (this section)** | **`eaf1ea26…`** | **`c286209`** | **only the list below** |

| | |
| --- | --- |
| Linux package | `C:\dev\git-worktree-client\artifacts\packages\0.33.0\GitWorktreeClient-0.33.0-linux-x64.tar.gz`, SHA-256 `eaf1ea26db3c6ac1c00d57edc01c23a54cab92c0398d1ec89b598ac1bbd94cde` (matches `SHA256SUMS` and the manifest; manifest commit `c286209bb50c634a38602ffbbb605e8124d367f8`, `commitDirty: false`; re-checked in every container) |
| macOS package | `GitWorktreeClient-0.33.0-osx-arm64.zip`, SHA-256 `dc85348b34188d938e7b3d97e014322b9d9d7076d38ad7397eb737052c06a864` |
| Changes since `a460d05e…` | N6: the removal fallback deletes the worktree's own entry folder (retries ~2 s) instead of running `git worktree prune`; N5: message dialogs wrap, the uncommitted-changes message puts the path on its own line |
| Evidence | `artifacts/qa/linux/release/` |
| Branch note | `qa/0.33.0` (with the Windows QA commits `19a31b8`, `942bb1e`) and `main` (`c286209`) have diverged, so `git merge --ff-only main` was not possible and nothing was merged; `packaging/`, `tools/qa/linux/` and the fixture script are identical on both, and the package under test was built from `c286209` |

| # | Check | Result | Evidence (`release/`) |
| --- | --- | --- | --- |
| 1 | `pwsh packaging/test-linux.ps1` on Ubuntu 24.04, Debian 12, Fedora 42 | **passed 3/3**: every step, including `--selfcheck --area all` with all five areas (64 s, 78 s, 116 s), `--shots`, cold launch on Xvfb, Xvfb software and (Ubuntu) weston/Xwayland, install/upgrade/uninstall, `desktop-file-validate` | `test-linux/linux-*.log` |
| 2 | `--selfcheck --area all` ×5 on Ubuntu, system frame | **4/5 passed**; run 02 failed "the context menu opens with the exact count" (N3) with the same diagnostic line as before: `menu open False; first item _Stage selected files; selection 3 in Unstaged; label Stage 3 files; window active True; rows 9`. Header 5/5 | `selfcheck/ubuntu-24.04/` |
| 3a | Delete the open linked worktree (real input), 3 runs, compared with `git worktree remove` on a twin | **passed 3/3** (list, `.git/worktrees` entries, folder, branch kept, fallback to the main checkout) | `worktree/results-worktree-remove.txt` |
| 3b | Delete another linked worktree, 2 runs | **passed 2/2** | same |
| 3c | Locked worktree refused (row offers only Unlock) and dirty worktree refused (CLI: "cannot remove a locked working tree", "contains modified or untracked files") | **passed** | same, `wr-locked-row.png`, `wr-dirty-dialog.png` |
| 3d | Fallback, `.git/worktrees` non-writable during the delete and released after 1.5 s; a second worktree `w-moved` whose folder was moved away | **passed**: "Deleted worktree w-c"; `w-c` not listed; `.git/worktrees/w-c` removed; `git worktree prune -v --dry-run` mentions nothing about `w-c` (it lists only `w-moved`, whose folder is away on purpose); folder gone; branch kept; `w-moved` still listed and its entry still present | same |
| 3e | Fallback never released, with `w-moved` | **passed**: success reported, `w-d` no longer listed, its entry folder stays (the stated limit), `w-moved` still listed with its entry | same |
| 4 | N5: dirty-worktree dialog, light and dark, scale 1.0 and 2.0 | **passed**: the title wraps ("w-dirty-worktree-with-a-long-name has / uncommitted changes"), the body wraps ("Commit, stash or discard the 1 / changed file first."), the path is on its own line; nothing is cut in any of the four | `worktree/m-n5.png`, `n5-*.png` |
| 5 | macOS static verification on the release zip (never started on a Mac) | **passed**: hash in `SHA256SUMS` and the manifest; seal 213 resources, 19 nested Mach-O cdhashes, 212 symlinks, 0 problems; 20 Mach-O files arm64-only; Info.plist values as before | `macos/macos-static.txt` |

**Final result of the delta findings:** N5 **fixed**; N6 **fixed** (entry removed when it can be; left only when it
stays undeletable, as stated; other worktrees' entries untouched). N3 is still intermittent: 1 of 8 self-checks on
this package (5 loop runs + 3 in `test-linux.ps1`), same line and diagnostic as before.

**New finding (cosmetic, likely pre-existing).** **N7. A long worktree name in the worktree flyout runs under the
row actions.** **Release package `fc82f24c…`: fixed.** Reproduced 3/3 (twice at scale 1.0, once at 2.0). Steps: `git init w`, commit; `git worktree add
../w-dirty-worktree-with-a-long-name -b dirty`; launch on `w`; Ctrl+Shift+T; type `w-dirty`; hover the row. Result:
the Lock, Move and Delete icons are drawn over the branch label ("dirty") and over the end of the path line; neither
text trims before the actions. Expected (DESIGN "Flyout"): names trim and the row actions keep their own space.
Earlier rounds used short worktree names, so this is probably not new in this build. Evidence:
`release/worktree/n7-zoom.png`, `n7-flyout-1.0-*.png`, `n5-scale2-flyout.png`.

---

## Delta check (release package), 2026-12-07

**Which results come from which package.** First round: `e16acf2f…` (commit `b6cb391`), full matrix. Re-check:
`22746e68…` (`9ed8581`), every defect with its original steps and the full regression. Confirmation: `b1f878ae…`
(`3fabaf0`), the confirmation list below. Delta (this section): `a460d05e…` (`de37dc0`), only the list in this
section. Nothing else was re-run on the release package.

| | |
| --- | --- |
| Linux package | `C:\dev\git-worktree-client\artifacts\packages\0.33.0\GitWorktreeClient-0.33.0-linux-x64.tar.gz`, SHA-256 `a460d05e3d87bfe0c3c8355519a4f1c85105acf246537916403b0f499a36c970` (matches `SHA256SUMS` and the manifest; manifest commit `de37dc06fc8c1b29d224078cea8f23badfd1e562`, `commitDirty: false`; re-checked in every container) |
| macOS package | `GitWorktreeClient-0.33.0-osx-arm64.zip`, SHA-256 `9339ab712eddb9aac57df7cb64515478e1098cef20e6adca00714c69a42e523b` |
| Change since `b1f878ae…` | Core's worktree removal: if `git worktree remove` fails after deleting the folder, prune with retries and report success once Git no longer lists the worktree |
| Evidence | `artifacts/qa/linux/delta/` |

| # | Check | Result | Evidence (`delta/`) |
| --- | --- | --- | --- |
| 1 | `pwsh packaging/test-linux.ps1` on Ubuntu 24.04, Debian 12, Fedora 42 | **passed 3/3**: every step on every distribution, including `--selfcheck --area all` with all five areas (95 s, 126 s, 137 s), `--shots`, cold launch on Xvfb, Xvfb software and (Ubuntu) weston/Xwayland, install/upgrade/uninstall, `desktop-file-validate` | `test-linux/linux-*.log` |
| 2 | `--selfcheck --area all` ×5 on Ubuntu, system frame | **4/5 passed**; run 04 failed "the context menu opens with the exact count" (N3), diagnostic line above it: `menu open False; first item _Stage selected files; selection 3 in Unstaged; label Stage 3 files; window active True; rows 9` (identical to the confirmation run's two failures). Header passed 5/5 | `selfcheck/ubuntu-24.04/` |
| 3a | Delete the open linked worktree from the worktree flyout (real input), 3 runs | **passed 3/3**: `git worktree list --porcelain` and `.git/worktrees` entries equal `git worktree remove` on a twin copy; folder removed; branch kept; the app falls back to the main checkout ("Deleted worktree w-a") | `worktree/results-worktree-remove.txt`, `wr-open-*` |
| 3b | Delete another (not open) linked worktree, 2 runs | **passed 2/2** (same comparisons; the main checkout stays open) | `wr-other-*` |
| 3c | Locked worktree | **passed**: its row offers only Unlock (no Delete); still listed and locked (CLI on the twin: "fatal: cannot remove a locked working tree") | `wr-locked-row.png` |
| 3d | Dirty worktree | **passed (refused)**: dialog "w-dt has uncommitted changes … Git deletes only clean worktrees", Close only; worktree and its change intact (CLI: "contains modified or untracked files, use --force"). The dialog text is cut off at the right edge (N5) | `wr-dirty-dialog.png`, `m-wr.png` |
| 3e | Core's new path on Linux: `.git/worktrees` made non-writable for the user (`chmod 555`) just before confirming, so `git worktree remove` deletes the folder and then fails on the entry ("error: failed to delete '.git/worktrees/w-d': Permission denied" on the CLI twin); released after ~1.5 s (1 run) and never released (1 run) | **ran; passes with a remainder (N6)**: both times the app reported "Deleted worktree …", Git no longer lists the worktree, the folder is gone and the branch kept; but an **empty** `.git/worktrees/<name>` directory stays behind in both runs (`git worktree prune -v --dry-run`: "Removing worktrees/w-d: gitdir file does not exist") | `worktree/m-wr.png`, `results-worktree-remove.txt` |
| 4 | `tools/qa/linux/scale-fit.sh` at 2.0 (and 1.5, `Xft.dpi` 144, 1.0) | **passed**, unchanged: 2.0 `1 20 1918 1055`, extents 1, 1, 20, 5, frame on screen; 1.5 and `Xft.dpi` 144 `7 20 1905 1055`; 1.0 `326 155 1270 810`. 3 runs; in the first, the 1.0 measurement read `7 20 1270 703` right after mapping and lost the window id at 1 s before settling at `326 155 1270 810`; not reproduced in 2 repeats (most likely my script caught the previous instance's window being torn down) | `worktree/`, `scale/` |
| 5 | macOS static verification on the release zip (never started on a Mac) | **passed**: hash in `SHA256SUMS` and the manifest; seal 213 resources, 19 nested Mach-O cdhashes, 212 symlinks, 0 problems; 20 Mach-O files arm64-only; Info.plist values as before | `macos/macos-static.txt` |

**New findings on the release package.**

**N5. The dirty-worktree refusal dialog cuts its text off at the right edge.** **Final package `eaf1ea26…`: fixed.** Severity: cosmetic. Reproduced 2/2.
Steps: `git init w`, commit; `git worktree add ../w-dirty -b dirty`; `echo x >> ../w-dirty/a.txt`; launch on `w`;
Ctrl+Shift+T; type `w-dirty`; hover the row; click its Delete action. Result: "Git deletes only clean worktrees.
Commit, stash or discard the 1 c" — the rest of the line is clipped at the dialog's right padding, then
"in /home/qa/wr/w-dirty first." on the next line. Expected: the sentence wraps. Evidence:
`delta/worktree/wr-01-dirty-dialog.png`, `wr-dirty-dialog.png`.

**N6. The new removal fallback leaves an empty `.git/worktrees/<name>` directory.** **Final package `eaf1ea26…`: fixed.** Severity: minor (Git does not
list it and `git worktree prune` removes it).
Reproduced 2/2 (released after 1.5 s and never released). Steps: `git init w`, commit, `git worktree add ../w-c -b c`;
launch on `w`; Ctrl+Shift+T, type `w-c`, click Delete; just before clicking "Delete worktree" run
`chmod 555 w/.git/worktrees` (optionally `chmod 755` 1.5 s later). Result: "Deleted worktree w-c"; `git worktree
list` no longer shows it; `w/.git/worktrees/w-c` exists and is empty. Cause as far as visible: `git worktree remove`
deleted the folder and the entry's files and failed only on the directory itself; with no `gitdir` file Git stops
listing the entry at once, so the success condition ("Git no longer lists the worktree") holds before any prune runs.
Expected: the entry is pruned (`git worktree prune` once the directory can be removed). On Linux this needs a
permission problem on `.git/worktrees`; the Windows case (a reader holding a file) may leave a non-empty entry.
Evidence: `delta/worktree/results-worktree-remove.txt` (NOTE lines), `m-wr.png`.

---

## Confirmation run (final package), 2026-12-07

Only the list below ran on the final package. The full re-check (defect re-checks with their original steps, every
scenario twice, large fixture, Settings, launchers, AT-SPI, authentication modes) ran on the previous build
`22746e68…` and is reported in the next section; it was not repeated here.

| | |
| --- | --- |
| Linux package | `C:\dev\git-worktree-client\artifacts\packages\0.33.0\GitWorktreeClient-0.33.0-linux-x64.tar.gz`, SHA-256 `b1f878aebc6e5dba1edaf5de84749d1981ead8cc65bbfbd9e4a3a2356febb9a0` (matches `SHA256SUMS` and the manifest; manifest commit `3fabaf0ba8ce02d0aeac89f1694313d0d6a14c40`, `commitDirty: false`; re-checked in every container) |
| macOS package | `GitWorktreeClient-0.33.0-osx-arm64.zip`, SHA-256 `43cd75af7e8d120ee85defc07adf53056ac2eb1913c2b59f684443dfcd24b16e` |
| Set-up | as before: Ubuntu 24.04.5 / Debian 12 / Fedora 42; real input on Xvfb 1920×1080 + openbox (system frame, `GWC_LINUX_CSD` unset); host under heavy load |
| Evidence | `artifacts/qa/linux/final/` |

| # | Check | Result | Evidence (`final/`) |
| --- | --- | --- | --- |
| 1 | `pwsh packaging/test-linux.ps1` on Ubuntu 24.04, Debian 12, Fedora 42 | **passed 3/3**: every step, including `--selfcheck --area all` (94 s, 86 s, 107 s, all five areas), `--shots`, cold launch on Xvfb, Xvfb software and (Ubuntu) weston/Xwayland, install/upgrade/uninstall, `desktop-file-validate` | `test-linux/linux-*.log` |
| 2a | `--selfcheck --area all` ×10 on Ubuntu 24.04, system frame | **9/10 passed**; run 07 failed one line (N3) | `selfcheck/ubuntu-24.04/` |
| 2b | `--selfcheck --area all` ×10 on Debian 12, system frame | **9/10 passed**; run 06 failed one line (N3) | `selfcheck/debian-12/` |
| | header area (N1) in all 23 self-checks above | passed 23/23 | |
| 3 | `tools/qa/linux/scale-fit.sh` (client x y w h after map / 1 s / 4 s; frame extents l,r,t,b) | **passed**: scale 2.0 `1 20 1918 1055` (all three readings), extents 1, 1, 20, 5, minimum 1918×1055, whole frame on screen; scale 1.5 `7 20 1905 1055`, minimum 1560×912, on screen; `Xft.dpi: 144` `7 20 1905 1055`, on screen; scale 1.0 `326 155 1270 810` (unchanged), minimum 1040×608 | `interactive/fit-*.png` |
| 4a | Rules scenario (drafts, refused commit, undo keeps staging, squash, force-with-lease, close during a commit), one clean run | **passed 22/22** | `rules-run1/` |
| 4b | Workflows scenario, one clean run | **passed 19/19** (Git results identical to the CLI) | `workflows-run1/` |
| 4c | Simulated authentication scenario (HTTP basic auth, SSH key file and agent, refusals), one clean run | **passed 15/15** | `auth-run1/` |
| 4d | Cancelled search on the 1,000,000-commit fixture copy (`scenario-large.sh`, the whole script ran once) | **passed**: after Cancel the list reads "Search cancelled · Search again" and the files pane and comparison are cleared ("Select a commit"); no late results after 20 s; view switches during a search show each view's own content; paging, search, filter, merge parents and the 60k-line diff as before | `large/m-cancel.png`, `large/` |
| 5a | Real input: Cancel during a slow fetch (remote `uploadpack` wrapped with a 60 s sleep) while selecting another file, 2 rounds | **passed 2/2**: after clicking another file the row still shows the fetch (with Cancel); Cancel shows "Cancelling…", then "Cancelled"; `for-each-ref` unchanged; the fetch's whole process tree (git, the upload-pack wrapper, its `sleep`) ended within 3 s. But see N4 for the row's text | `interactive/m-fc3.png`, `interactive/results-interactive.txt` |
| 5b | Real input: close request (Alt+F4, system frame) during a commit with a 12 s pre-commit hook | **passed** (rules scenario): "Committing… · closing when done", the commit completes, no `index.lock`, nothing staged, `git fsck` clean, then the app exits | `rules-run1/ru-16`, `ru-17`, `results-rules.txt` |
| 6 | macOS static verification on the final zip (never started on a Mac) | **passed**: hash in `SHA256SUMS` and the manifest; 449 manifest entries match; seal 213 resources, 19 nested Mach-O cdhashes, 212 symlinks, 0 problems; 20 Mach-O files arm64-only; Info.plist values as before; `rcodesign` parses the main executable | `macos/macos-static.txt` |

**Defect status on the final package.**

| # | Final result |
| --- | --- |
| D11 (scale 2.0) | **fixed**: whole frame on screen, Sync, Settings and Commit reachable, strip under the composer fully visible |
| N1 (header self-check under the system frame) | **fixed**: header passed 23/23 (3 `test-linux.ps1` + 20 loop runs) |
| N2 (window 20 px below the screen at scale ≥ 1.5) | **fixed**: 1905×1055 / 1918×1055, frame inside 1920×1080 at 1.5, `Xft.dpi` 144 and 2.0 |
| N3 (self-check changes area intermittent) | **still intermittent**: 2 of 23 self-checks on this package (Ubuntu loop run 07, Debian loop run 06; 0 of 3 in `test-linux.ps1`), both "the context menu opens with the exact count". Diagnostic line printed just above both failures, identical: `menu open False; first item _Stage selected files; selection 3 in Unstaged; label Stage 3 files; window active True; rows 9` (the menu never opened within 10 s, and its first item still had the generic header although the command label was already "Stage 3 files"). The diagnostic line appears in no passing run. The "Ctrl+click"/"Invert selection" pair seen once on `22746e68…` did not recur |
| D1–D10 | not re-run on this package (fixed on `22746e68…`, see below); D9-style messages and D3 focus were not part of this list |

**New finding on the final package.**

**N4. A slow fetch from a remote that needs no sign-in is shown as "Waiting for sign-in…".** Severity: cosmetic
(misleading status text; Cancel works). Reproduced 3/3. Steps: Ubuntu container, Xvfb + openbox; `git init --bare
remote.git`; clone it to `w`; commit and push; in another clone push one more commit; make the fetch slow:
`git -C w config remote.origin.uploadpack <script>` where the script is `sleep 60; exec git-upload-pack "$@"`
(a local-path remote, no credentials anywhere); launch the app on `w`; Ctrl+Shift+F. Result: within 2 s the status
row reads "Waiting for sign-in…" and stays so until Cancel. Expected: "Fetching…" (or a neutral "Waiting for the
remote…"); nothing asks for a sign-in. Evidence: `final/interactive/m-fc1.png`, `m-fc3.png`.

---

## Re-check (second round, 2026-12-06/07): rebuilt packages from `9ed8581`

| | |
| --- | --- |
| Linux package | `C:\dev\git-worktree-client\artifacts\packages\0.33.0\GitWorktreeClient-0.33.0-linux-x64.tar.gz`, 68,641,457 bytes, SHA-256 `22746e68caf3b02d803184b643d20d8bef9d6cd5ea03316f08b53e4ba5936e9d` (matches `SHA256SUMS` and the manifest; manifest commit `9ed85810d5d789b53004ffe23989d9437cdd838c`, `commitDirty: false`; re-checked in every container) |
| macOS package (static only) | `GitWorktreeClient-0.33.0-osx-arm64.zip`, SHA-256 `e236690f53d7b19a3dc42aeb5346b7765998f86b81bf3bfc18df8f0e079733cc` |
| Same set-up as the first round | Ubuntu 24.04.5 / Debian 12 / Fedora 42 images; Xvfb 21.1.12 + openbox 3.6.1 for real input; weston 13 headless + Xwayland 23.2.6 for start-up only. The host was under heavy load |
| Evidence | `artifacts/qa/linux/r2/` (git-ignored); scripts `tools/qa/linux/` (new: `run-round.ps1`, `scenario-large.sh`) |

### Summary

- **First-round defects:** 10 of 11 fixed (D1–D10). **D11 changed** (mostly fixed; a 20 px remainder, now N2).
- **New defects:** **N1** (test-only, but it makes `packaging/test-linux.ps1` and every `--selfcheck --area all` fail on
  Linux), **N2** (cosmetic: the window extends 20 px below the screen at scale ≥ 1.5 under a window manager with a
  title bar), **N3** (self-check changes area intermittent under load: 5 of 30 runs).
- **Regression pass:** all 8 scenario scripts passed in two clean runs each (85 checks per run, 170 in all, 0 failed);
  the large-history, Settings, launcher, clipboard, keyboard, AT-SPI and real-window checks were repeated once and
  passed, except the scale rows below.
- **Row 93 (the app's own authentication modes):** "OpenSSH · private key file" and "OpenSSH · agent or security
  key" passed against the container's `sshd`; "HTTPS · Git Credential Manager" untested (GCM not installed).
- **macOS static verification:** passed (never started on a Mac).

Note on numbering: this report's D1–D11 are the first round's numbers below. The lead's message lists the fixes as
L-D1–L-D11 with a slightly different order (its L-D6 "symbolic link retarget", L-D7 "/bin/git", L-D9 "Show in file
manager" correspond to D6, D8 and D9 here); every item is checked against its own first-round steps.
First-round counting correction: the rules, window and authentication scripts contain 22, 13 and 15 checks; the
first-round report said 23, 18 and 16 for the same check lists (miscount, not missing checks).

### First-round defects

| # | Defect | First round | Re-check | Evidence (`r2/`) |
| --- | --- | --- | --- | --- |
| D1 | Unpushed strip says "Not pushed" after a push | failed 3/3 | **fixed**: after push + F5 the strip is gone (2 runs + workflows ×2) | `defects/m-d1d3.png`, `workflows-run*/wf-10b-*.png` |
| D2 | Clone validation messages clipped | failed 3/3 | **fixed**: "Choose a destination inside an existing folder." and "The folder already exists and is not empty." wrap beside the buttons | `defects/m-d2.png` |
| D3 | Focus ring drawn partially; invisible start-up focus | failed | **fixed**: start-up focus is in the Unstaged list (Space staged `a.txt`, Git-checked), no ring until the keyboard is used; full ring on the default Cancel, on the Tab-focused destructive button, on the repository chip and around the diff (F6 cycle) | `defects/m-d3.png`, `defects/m-lt-kb.png`, `results-defects.txt` |
| D4 | Bare repository reaches Changes with a composer | failed 3/3 | **fixed**: Changes tab disabled; click and Ctrl+1 stay on History (also shapes ×2) | `defects/m-d4d5.png`, `shapes-run*/sh-04-*.png` |
| D5 | Conflicted files show "No textual changes" | failed 2/2 | **fixed**: UU/AA compare HEAD with the working file (conflict markers shown, tags "Conflict · both modified", "Conflict · added by both"); UD shows "Conflict · deleted on the other side" and "Deleted on the other side. This checkout still has the file. Resolve the conflict, then stage the result." | `defects/m-d4d5.png` |
| D6 | "No newline at end of file" as an empty "…" band | failed 2/2 | **fixed**: "No newline at end of file" tag on the changed last line (old and new side); a symlink retarget shows no note and no band | `defects/m-d6.png`, `content-run*/` |
| D7 | `--shots --area history` aborts on Linux | failed 3/3 | **fixed**: exit 0, 192 PNG, twice | `defects/shots-history-*.log` |
| D8 | Settings lists `/usr/bin/git` and `/bin/git` | failed 2/2 | **fixed**: one entry, `/usr/bin/git` | `defects/m-d8d9.png` |
| D9 | Reveal in the file manager silent with no file manager | failed 2/2 | **fixed**: "xdg-open was not found. Install xdg-utils to open files and folders." within 3 s, still shown at 30 s | `defects/m-d8d9.png` |
| D10 | Alias not applied to chip and title until restart | failed 2/2 | **fixed**: chip and window title follow each saved alias at once (two changes, Git-free check of `_NET_WM_NAME`) | `defects/m-d10.png`, `results-defects.txt` |
| D11 | Scale 2.0 on 1920×1080: window larger than the screen | failed 2/2 | **changed, still failing in part** (2/2): minimum size now clamped to the screen (1920×1080 instead of 2080×1216); Sync, Settings and Commit are reachable. But the client area is the full 1920×1080 while openbox's frame adds a 20 px title bar (`_NET_FRAME_EXTENTS` 1, 1, 20, 5; `_NET_WORKAREA` 0, 0, 1920, 1080), so the window sits at y = 20 and its bottom 20 px are below the screen (the composer's lower edge is cut). **Final package: fixed** (see the confirmation run) | `defects/d11-01-root.png`, `results-defects.txt` |

### First-round observations

| Observation | Re-check |
| --- | --- |
| One unexplained lingering process after a close | not reproduced: 12/12 closes exited (8 Alt+F4, 4 app Close button) after minimize/restore and an edit; close during a 12 s commit through Alt+F4 and through the app's Close button waits, the commit completes, no `index.lock`, then the app exits (`defects/results-close-loop.txt`, `results-defects.txt` CW-*) |
| README names no CJK/emoji fonts | **fixed**: README lists `fonts-noto-cjk fonts-noto-color-emoji` (Ubuntu, Debian) and `google-noto-sans-cjk-fonts google-noto-color-emoji-fonts` (Fedora) |
| No merge-in-progress text | **fixed**: status row "Merge in progress. Continue in Terminal." |
| Search with no matches keeps the old commit's details | **mostly fixed**: with results or no matches the pane reads "Select a commit"; after **Cancel** of a search the previous commit's details and diff are still shown (`large/m-lg-b.png`) |
| White popup corners without a compositor | not re-checked |
| AT-SPI name "GridSplitter" | **fixed**: not present; commit rows ("D1 commit, b526c99b, QA Tester, 15 minutes ago"), file rows ("a.txt, Modified"), selector rows ("Second Alias, Open, current") are named, no access-key underscores; 0 unnamed buttons in Changes (24), History (22), repository flyout (27) (`defects/atspi-*.txt`) |
| Xwayland crash on XTEST pointer motion | not re-checked (X server issue, not the app) |
| (new) Escape on the Clone dialog after a validation error | unconfirmed: once the dialog stayed open after Escape, a second Escape closed it; with no error Escape closes it at once. Timing-dependent under load; not counted |

### New defects

**N1. The packaged self-check's header area fails on Linux: it clicks a Close button that the Linux default chrome
does not show.** Severity: blocks the packaging smoke test (`packaging/test-linux.ps1` fails on Ubuntu, Debian and
Fedora; every `--selfcheck --area all` exits 1); users are not affected. Reproduced in every run: 20/20 loop runs
(10 Ubuntu, 10 Debian), 3/3 `test-linux.ps1`, 2/2 header-only runs. Steps: unpack the package in any container with
the README runtime packages; copy `src/GitWorktreeClient.Desktop/Shots/New-ChangesFixture.ps1` to `app/Shots/` (as
`smoke-linux.sh` does); run `app/GitWorktreeClient --selfcheck --area header`. Result: exit 1 with
`FAIL  the caption Close button waits for a write that must finish` and
`FAIL  the window closes by itself once the write finished`. Cause: `HeaderSelfCheck.cs:220-227` clicks
`window.TitleBar.CloseButton`, but on Linux `WindowChrome` uses the system frame unless `GWC_LINUX_CSD=1`, so that
button is hidden and the click does nothing. With `GWC_LINUX_CSD=1` the header area passes (2/2). The real behaviour
is correct (`results-defects.txt` CW-csd, CW-wm). Evidence: `test-linux/linux-*.log`, `selfcheck/*/run-NN.log`,
`defects/sc-header-*.log`. **Final package (`b1f878ae…`): fixed**, header passed 23/23.

**N2. At scale 1.5 and 2.0 the window extends 20 px below the screen under a window manager with a title bar.**
Severity: cosmetic (the lowest 20 px, part of the unpushed strip or the composer, are off-screen; the window can be
moved or resized). Reproduced 2/2 at 1.5 (`AVALONIA_GLOBAL_SCALE_FACTOR=1.5` and `Xft.dpi: 144`) and 2/2 at 2.0.
Steps: Ubuntu 24.04 container, Xvfb 1920×1080 with openbox; fresh settings file; launch with
`AVALONIA_GLOBAL_SCALE_FACTOR=1.5`. Result: client area 1905×1080 at y = 20 (bottom at 1100), minimum 1560×912;
the first round's package gave 1905×1049, fully visible. Expected: the initial size fits the work area minus the
window frame (`_NET_FRAME_EXTENTS` top 20). Same cause as the remaining part of D11. **Final package: fixed** (1905×1055 / 1918×1055, frame on screen). Evidence:
`misc/sc-15-bottom.png`, `misc/results-misc.txt`, `defects/d11-01-root.png`.

**N3. The self-check's changes area fails intermittently under load.** Severity: test flakiness (no crash; the same
actions with real input pass: rows 19–21, 44). 5 of 30 loop runs on this package: Ubuntu 2/10 and Ubuntu-CSD 2/5
("the context menu opens with the exact count" 3 times, "Ctrl+click adds to the selection" + "Invert selection" once),
Debian-CSD 1/5 (context menu), Debian 0/10. The context-menu line also failed intermittently in the first PACKAGING
record; the Ctrl+click/Invert pair is new. In the first QA round the same loops passed 20/20 (host load differs).
Steps: `tools/qa/linux/selfcheck-loop.sh <package> <fixture> 10 <out> all` in the `gwc-qa-linux:ubuntu` image.
Evidence: `selfcheck/*/run-NN.log` (e.g. `ubuntu-24.04-csd/run-01.log`, `run-05.log`). **Final package: 2 of 23** (see the confirmation run, with the new diagnostic line).

### Packaged checks on the new package

| Check | Result | Evidence |
| --- | --- | --- |
| `pwsh packaging/test-linux.ps1` (Ubuntu 24.04, Debian 12, Fedora 42) | **failed 3/3, only because of N1**: hashes, 244 files and modes, `ldd` on 19 ELF files, `--shots --area shell` (108 PNG), cold launch on Xvfb, Xvfb software and (Ubuntu) weston/Xwayland, install/upgrade/uninstall and `desktop-file-validate` all passed | `test-linux/linux-*.log` |
| `--selfcheck --area all` ×10 on Ubuntu 24.04 | **failed 0/10 passed**: header failed 10/10 (N1); changes failed 2/10 ("context menu … exact count"); shell, settings, history passed 10/10; no crash, no "Visual was invalidated" abort | `selfcheck/ubuntu-24.04/` |
| `--selfcheck --area all` ×10 on Debian 12 | **failed 0/10 passed**: header 10/10 (N1); all other areas passed 10/10 | `selfcheck/debian-12/` |
| `--selfcheck --area all` ×5 with `GWC_LINUX_CSD=1` (to isolate N1), Ubuntu / Debian, run in parallel | Ubuntu **3/5**, Debian **4/5** passed; header passed 10/10 with CSD; the failures are all in the changes area (see N3) | `selfcheck/ubuntu-24.04-csd/`, `selfcheck/debian-12-csd/` |
| `--shots` shell 108, header 180, changes 72, settings 176, history 192 PNG | passed (all exit 0) | `defects/shots-*.log` |

### Regression pass (method A + D on the new package)

| First-round rows | Re-check | Runs | Evidence |
| --- | --- | --- | --- |
| 10, 14–17, 19–21, 23, 25, 27 workflows (open, switch worktree/branch, branch and worktree create/delete, stage/unstage by keyboard and menu, stage all, commit = identical commit object, fetch/pull/push, F5 with diff open, clipboard ID) | passed, 19/19 checks | 2 clean runs | `workflows-run1/`, `workflows-run2/` |
| 11 Add existing (Ctrl+O, managed picker), 12 clone from a local bare repository, 13 switch repository | passed | 1 | `defects/results-extra.txt`, `clone/results-clone.txt` |
| 18 lock/unlock a worktree | passed (Git `worktree list --porcelain`) | 1 | `defects/results-extra.txt` |
| 24, 33 identity profile added in Settings and used for a commit | passed (author and committer = profile) | 1 | same |
| 26 unpushed strip after a push | passed (D1 fixed) | 3 | above |
| 28–31, 55, 56 1,000,000-commit fixture: paging (page 2 = Git's commit 201), search by ID (1) and message (199 = `git log --grep`), filter (6 of 5,000), merge and octopus parents (= `git diff --name-only`), 60,005-line patch, the same in Changes, resize through 1040×608 … 1900×1040 with it open, Cancel and view switches during a 1M-commit search | passed | 1 (the copy takes long) | `large/` |
| 32 theme Dark saved and applied; 34 Git list (D8); 36 Repository settings alias (D10) and authentication mode save | passed | 1 | `misc/`, `defects/` |
| 37–39 openbox frame and CSD controls, drag, min/max/restore, close; close loop | passed, 13/13 checks ×2; close loop 12/12 | 2 + loop | `window-run1/`, `window-run2/`, `defects/results-close-loop.txt` |
| 40–43 terminal (`xterm` in the checkout) and folder (`xdg-open` → pcmanfm) with tools; clear messages without them (terminal, xdg-open, Reveal: D9 fixed); Copy path and commit ID via `xclip` | passed | 1 | `misc/results-misc.txt`, `defects/m-lt-kb.png` |
| 44–45 keyboard-only Changes and History | passed (start-up Space stages; F6 cycle with visible rings; arrows, F7, Ctrl+F, Escape) | 1 | `defects/` |
| 46–54 shapes (empty, bare, detached, worktrees with badges, MM, conflicts, renames, merges, octopus) | passed, 8/8 checks; visuals reviewed | 2 | `shapes-run*/`, `shapes2-run*/`, `m-shapes.png` |
| 57–63 rules (drafts, refused commit, undo keeps staging, squash, force-with-lease, close during a write) | passed, 22/22 checks | 2 | `rules-run*/`, `m-rules.png` |
| 64–72 content (Unicode with and without CJK/emoji fonts, spaces, case, 324-char path, CRLF/LF/mixed and whitespace toggle, binary, 12,000-char line, newline note, empty file, mode, symlinks; stage all + commit = Git) | passed, 4/4 checks per variant | 2 per variant | `content-run*/`, `content-fonts-run*/` |
| 73–76, 80 light/dark, minimum size, 1040×608 with long names, maximized, resize with a large diff, pending reads | passed | 1–2 | `window-run*/`, `large/` |
| 77 scale 1.5 (env and `Xft.dpi`) | **failed** (N2): scale honoured both ways, but the window extends 20 px below the screen | 2 | `misc/` |
| 78 scale 2.0 | **failed in part** (D11 changed) | 2 | `defects/` |
| 79 clipped controls (D2), 81 focus visibility (D3) | passed | 2 | above |
| 82 AT-SPI | passed (0 unnamed; rows named) | 1 | `defects/atspi-*.txt` |
| 83 weston + Xwayland start-up | passed (`test-linux.ps1` Ubuntu weston launch) | 1 | `test-linux/linux-ubuntu-24.04.log` |
| 84 weston real input | untested (same reason as the first round) | – | |
| 85–92 simulated authentication (HTTP basic auth: store, wrong password, no credential, askpass; SSH key file, missing key, agent, empty agent) | passed, 15/15 checks | 2 | `auth-run1/`, `auth-run2/` |
| 93 the app's own modes, **simulated**: "OpenSSH · private key file" (fetch, pull, push; key moved away → "Choose an existing private key file.", refs unchanged) and "OpenSSH · agent or security key" (fetch with the key only in `ssh-agent`, key file moved away; empty agent → "fatal: Could not read from remote repository.", refs unchanged); saved as `Kind 2/3` in `RemoteAuthentications` | **passed** | 1 | `auth-modes/` |
| 93 "HTTPS · Git Credential Manager" | untested: GCM is not installed in the containers | – | |
| 22 Discard, 35 editor choice | untested (no Discard command; no editor installed) | – | |
| Real HTTPS/SSH hosts, hardware keys, libsecret | untested, not attempted (as before) | – | |

**macOS (static only; never started on a Mac):** `tools/qa/linux/macos-static.sh` in `gwc-packager:1` on the new zip
passed: hash in `SHA256SUMS` and the manifest; all 449 manifest entries match; check-seal "main executable binds
Info.plist and CodeResources; 213 resource files hashed, 19 nested Mach-O files bound by cdhash, 212 symlinks sealed,
0 problems"; 20 Mach-O files arm64-only; Info.plist values as before (0.33.0, `LSMinimumSystemVersion` 14.0, arm64);
`rcodesign print-signature-info` parses the main executable (ADHOC). Evidence: `r2/macos/macos-static.txt`.

---

# First round (package `e16acf2f…`, commit `b6cb391`)

Independent QA of the packaged Linux build, run on 2026-12-06 in Docker containers on a Windows 11 host
(Docker Desktop 29.8.0, Linux containers, WSL 2 kernel 6.18, VM with 8 CPUs, no GPU). The host was also running
other work. Every write happened in repositories generated inside the containers; no network remotes; nothing was
mounted from the user's home, `.ssh` or private repositories; no window appeared on the host desktop.

## What was tested

| | |
| --- | --- |
| Package | `GitWorktreeClient-0.33.0-linux-x64.tar.gz`, 68,573,403 bytes, 244 files |
| SHA-256 | `e16acf2f57a861f75108411a30d16c788fffa8d3f212a6427c310f4bcd05db13`: matches `SHA256SUMS` and the manifest; manifest commit `b6cb391ed0f62dd57b0f209a7e8046c40e79e4c3`, `commitDirty: false`. Every container re-checked the hash before unpacking |
| macOS package (static only) | `GitWorktreeClient-0.33.0-osx-arm64.zip`, SHA-256 `3c3a0551…da46`: matches `SHA256SUMS` and the manifest |
| Evidence | `artifacts/qa/linux/` (git-ignored); paths below are relative to it |
| Scripts | `tools/qa/linux/` (images, session set-up, scenarios, servers) |

**Methods.** **A** real input on a real window: the unpacked package started through its launcher on Xvfb with the
openbox window manager, driven with `xdotool` (XTEST pointer and keys), captured with ImageMagick `import`.
**C** headless from the package (`--selfcheck`, `--shots`). **D** Git command-line comparison: after each app action
the repository was compared with a twin repository on which the same Git commands were run (`git ls-files -s`,
`rev-parse HEAD^{tree}`, the commit object, `for-each-ref`, `worktree list --porcelain`), or with what Git reports.

**Distributions.**

| | Ubuntu 24.04.5 LTS | Debian 12 (bookworm) | Fedora 42 |
| --- | --- | --- | --- |
| glibc / Git | 2.39 / 2.43.0 | 2.36 / 2.39.5 | 2.41 / 2.54.0 |
| Used for | everything (method A, C, D) | `test-linux.ps1`, 10 self-checks | `test-linux.ps1` |

**Display servers actually used.** X11 on Xvfb 21.1.12 with openbox 3.6.1 (Ubuntu; all method-A runs); Xvfb 21.1.7
(Debian) and 21.1.22 (Fedora) inside `test-linux.ps1`; weston 13.0.0 headless backend + Xwayland 23.2.6 (Ubuntu:
`test-linux.ps1` cold launch, and start-up/render checks of my own). Rendering was Mesa llvmpipe (GLX) or Skia
software. Not available: a native Wayland session, a GPU, a physical display.

**Test tools inside the containers** (`tools/qa/linux/ubuntu.Dockerfile`): the README's runtime packages plus xvfb,
openbox, xdotool 3.20160805, ImageMagick 6.9.12, xclip, x11-utils, weston/xwayland, at-spi2-core 2.52 + pyatspi,
openssh-server 9.6p1, Python 3.12, PowerShell 7.7.0 (for the self-check fixture). A second image adds
`fonts-noto-cjk` 20230817, `fonts-noto-color-emoji` 2.047, `fonts-dejavu-core` 2.37, `xterm`, `xdg-utils`, `pcmanfm`.

## Summary

| | Passed | Failed | Untested |
| --- | ---: | ---: | ---: |
| Matrix rows 1–93 below | 78 | 11 | 4 |
| Real authentication (separate table) | – | – | 4 |

Eleven defects (D1–D11), none crashes the app in normal use or damages a repository; one breaks a packaged test
mode (D7). Every Git write the app made was identical to the Git command line.

## Matrix

### Install and packaged checks

| # | Check | Result | Method | Evidence |
| --- | --- | --- | --- | --- |
| 1 | `pwsh packaging/test-linux.ps1` as-is: Ubuntu 24.04 / Debian 12 / Fedora 42 | passed 3/3 (283 s, 180 s, 167 s) | C + A (launcher) | `test-linux/linux-*.log`, `run.log` |
| 2 | README runtime packages are sufficient (`ldd` on 19 ELF files, start) on each distribution | passed | C | same |
| 3 | `./git-worktree-client` starts (Xvfb, Xvfb software, weston/Xwayland) | passed | A | same; every scenario below |
| 4 | `install.sh` / upgrade / `uninstall.sh` as an unprivileged user | passed ×3 distributions | C | same |
| 5 | `desktop-file-validate` on the installed entry; icons present | passed ×3 | C | same |
| 6 | `--selfcheck --area all`, 10 runs on Ubuntu 24.04 | **passed 10/10** (52–66 s each, no crash) | C | `selfcheck/ubuntu-24.04/summary.txt`, `run-NN.log` |
| 7 | `--selfcheck --area all`, 10 runs on Debian 12 | **passed 10/10** (55–59 s each, no crash) | C | `selfcheck/debian-12/` |
| 8 | `--shots` shell / header / changes / settings (108/168/56/176 PNG, light and dark, 1040×608 and 1270×810, 1.0/1.5/2.0×) | passed | C | `scale/shots/`, `scale/m-shots.png` |
| 9 | `--shots --area history` | **failed** (D7, exit 134 every run) | C | `scale/shots-history*.log` |

The earlier intermittent "Visual was invalidated during the render pass" abort (exit 134) did not occur in any of the
20 repeated self-checks, the 3 `test-linux.ps1` self-checks, or any interactive run.

### Workflows (method A + D unless noted; two clean runs each)

| # | Check | Result | Evidence |
| --- | --- | --- | --- |
| 10 | Open a repository from the command line | passed | `explore/first.png` |
| 11 | Add existing (Ctrl+O; Avalonia's managed folder picker, path typed) | passed | `explore/w1-add-existing-root.png`, `w2-after-add.png` |
| 12 | Clone from a local bare repository (flyout → Clone…) | passed; origin and HEAD = remote | `explore/w6-cloned.png` |
| 13 | Switch repository (flyout, type, Enter) | passed | `explore/w3-…`, `w4-…` |
| 14 | Switch worktree (flyout) | passed | `workflows-run*/wf-17`, `wf-18` |
| 15 | Switch branch (flyout, type, Enter); local edits carried | passed (`git branch --show-current`) | `workflows-run*/wf-14` |
| 16 | Create and delete a branch (New branch…, row delete + confirm) | passed (D) | `wf-13`, `wf-15` |
| 17 | Create and delete a worktree (New worktree…, row delete + confirm; deleting the active one falls back to main) | passed (D: `worktree list --porcelain`, folder gone) | `wf-16`…`wf-20`, `explore/e8`…`e13` |
| 18 | Lock / unlock a worktree (row actions); a locked worktree offers no Delete | passed (D) | `explore/e10`, `e11` |
| 19 | Stage one file with Space, unstage with Enter (keyboard) | passed (index = `git add` / `git restore --staged`) | `workflows-run*/results-workflows.txt` |
| 20 | Several files: Shift+Down, context menu "Stage 3 files" | passed (index = `git add a n1 n2`) | `wf-02-context-menu.png` |
| 21 | Stage all / Unstage all (section header) | passed | `wf-06` |
| 22 | Discard (one, several, keyboard, context menu) | **untested: no Discard command exists** (not in R32 either, PARITY §5) | `explore/e1-context-menu.png` |
| 23 | Commit (Ctrl+Enter) with the configured identity | passed: identical commit object to `git commit` with the same dates | `results-workflows.txt` (W-commit-id) |
| 24 | Commit with an identity chosen from the identity menu | passed (author and committer = chosen profile) | `scale/st-08-identity-menu.png` |
| 25 | Fetch, pull (fast-forward with staged work), push to a local bare remote (Ctrl+Shift+F/L/P) | passed (D) | `results-workflows.txt` |
| 26 | Unpushed-commit strip after a successful push | **failed** (D1) | `workflows-run1/wf-10b-pushed-after-f5.png` |
| 27 | Refresh (F5) with a diff open after an outside edit | passed: new line shown | `wf-12-diff-after-f5.png` |
| 28 | History paging on 1,000,000 commits ("1–200 of 1,000,000", page 2 starts at Git's commit 201) | passed (D) | `large/m-lg1.png` |
| 29 | Search by ID (commit #500,000: 1 match) and by message ("checkpoint": 199 = `git log --grep`) | passed (D) | `large/m-lg1.png` |
| 30 | File filter in a 5,000-file commit ("6 of 5,000", "No changed file matches") | passed (D: `diff-tree \| grep -ic`) | `large/m-lg2.png`, `m-lg3.png` |
| 31 | Compare a merge with each parent: two-parent and octopus, generated and fixture | passed (file lists = `git diff --name-only M^n M` for every parent) | `shapes-run1/m5.png`, `large/m-lg3.png` |
| 32 | Settings: theme Light/Dark/System applies and saves | passed (`Theme: "Dark"` saved) | `scale/m-st2.png` |
| 33 | Settings: identities (add profile, Done, Save) | passed (`AuthorProfiles` saved) | `scale/st-04`…`st-07` |
| 34 | Settings: Git executable choice list | **failed** (D8) | `scale/m-st2.png` |
| 35 | Settings: editor choice | untested (no editor installed; only "System default (xdg-open)" offered) | `explore/e3-settings.png` |
| 36 | Repository settings: add remote + alias | remote passed (`git remote -v`); alias **failed** (D10) | `misc/rs-*`, `misc/m-alias.png` |
| 37 | Title bar under openbox (system frame): maximize/restore (title double-click), minimize/restore, drag by frame, close (Alt+F4 = WM_DELETE_WINDOW) | passed ×2 runs | `window-run2/`, `window-run3/` |
| 38 | Client-side decorations (`GWC_LINUX_CSD=1`): app's minimize, maximize, restore, close buttons; drag by the empty title area | passed ×2 runs | `window-run2/wn-07`…`wn-10` |
| 39 | Close exits the process (13 more closes: 8 WM, 5 CSD, after minimize/restore and an edit) | passed 13/13 (one unconfirmed earlier case, see Observations) | `window-run1/results-close-loop.txt` |
| 40 | Open terminal / file manager with tools installed | passed: `x-terminal-emulator` → xterm, cwd = checkout; `xdg-open` → pcmanfm on the checkout | `scale/lt-01`, `lt-02` |
| 41 | Same with no terminal and no xdg-utils | passed: clear messages, no crash | `misc/m-lt.png` |
| 42 | Reveal in the file manager with no file manager | **failed** (D9) | `misc/m-lt3.png` |
| 43 | Clipboard: copy commit ID (button), copy path (context menu), read back with `xclip` | passed (= `git rev-parse HEAD`, `/home/qa/m/a.txt`) | `results-workflows.txt`, misc log |
| 44 | Keyboard-only pass, Changes (F6 to list, Down/Shift+Down, Space, Tab to Staged, Enter, Ctrl+Enter) | passed (focus visibility: D3) | `misc/m-kb1.png`…`m-kb4.png` |
| 45 | Keyboard-only pass, History (Ctrl+2, F6, arrows, F7, Ctrl+F, Enter, Escape) | passed | `misc/m-kb5.png`, `kbh-c.png` |

### Repository shapes

| # | Shape | Result | Method | Evidence |
| --- | --- | --- | --- | --- |
| 46 | Empty repository (unborn branch): first commit from the app | passed (root commit) | A+D | `shapes-run1/m1.png` |
| 47 | Bare repository | **failed** (D4) | A | `shapes-run1/m1.png`, `m5.png` |
| 48 | Detached HEAD ("Detached at 48485194", branch flyout) | passed | A | `shapes-run1/m1.png` |
| 49 | Linked worktrees with Main, Locked and Missing (prunable) badges | passed (= `git worktree list`) | A+D | `shapes-run1/m2.png` |
| 50 | Staged and unstaged changes in one file (MM): staged diff = index vs HEAD, unstaged = worktree vs index | passed | A+D | `shapes-run1/m2.png` |
| 51 | Merge conflicts UU / AA / UD: listed with Conflict badges, sync shows Resolve, Commit disabled, index untouched | passed | A+D | `shapes-run1/m2.png` |
| 52 | Diff of a conflicted file | **failed** (D5) | A+D | `shapes-run1/m4.png`, `sh2-conflict-git-diff.txt` |
| 53 | Renames: pure ("File renamed without changes"), with edit ("Renamed · 97% similar"), fixture rename 98% | passed | A+D | `shapes-run1/m3.png`, `m4.png`, `large/m-lg4.png` |
| 54 | Two-parent and octopus merges | passed (row 31) | A+D | |
| 55 | Large history (1,000,000 commits, 100,000 paths; shared `large` fixture's `.git` copied into the container) | passed: window ~1 s, History first page immediately, no stall | A+D | `large/` |
| 56 | Very large diff: 60,005-line patch in History (+30,000 −30,000, Ctrl+End reaches line 30,000) and the same size in Changes | passed | A+D | `large/m-lg2.png`, `m-lg5.png` |

### Rules that must hold (method A + D; two clean runs, 23/23 checks each)

| # | Rule | Result | Evidence |
| --- | --- | --- | --- |
| 57 | Draft kept across view switches (Ctrl+2/Ctrl+1) | passed | `rules-run*/ru-02` |
| 58 | Draft kept per worktree (linked worktree has its own; main's returns) | passed (also in `settings.drafts.json`) | `ru-03`, `ru-04` |
| 59 | Draft kept after a failed commit (pre-commit hook exit 1): HEAD and index unchanged, error with Details | passed | `ru-05` |
| 60 | Undo of the newest commit with other changes staged keeps that staging | passed: index = `git reset --soft HEAD~1`, unstaged diff unchanged, "Commit undone · changes staged", draft not overwritten | `ru-06`, `ru-07` |
| 61 | Squash of three consecutive commits in the middle | passed: one commit with commit 5's tree, parent = commit 2, commit 6 kept on top with the same tree, messages oldest first, staged and unstaged work kept | `ru-08`…`ru-10` |
| 62 | Rewrite remote branch rejected when the remote moved after the last fetch; local branch unchanged | passed: "origin/main moved after your last fetch, so Git refused to replace it…"; after a fetch the rewrite succeeds | `ru-12`…`ru-15` |
| 63 | Write in progress when the window is asked to close | passed: "Committing… · closing when done", the commit completes, no `index.lock`, nothing left staged, `git fsck` clean, then the app exits | `ru-16`, `ru-17` |

### Content (method A + D; without and with CJK/emoji fonts)

| # | Content | Result | Evidence |
| --- | --- | --- | --- |
| 64 | Unicode paths and text: Cyrillic, CJK, Hangul, emoji, combining marks (`café`) | passed with `fonts-noto-cjk` + `fonts-noto-color-emoji`; without them CJK shows boxes (see Observations) | `content-fonts/m-fonts*.png`, `content-base/ct-base-00-list.png` |
| 65 | Paths with spaces (incl. double space), case-only names (`case.txt` + `Case.txt`), 324-character path | passed (middle trimming) | `content-*/ct-*-00-list.png` |
| 66 | CRLF, LF→CRLF ("LF → CRLF" marks), mixed endings; whitespace toggle ("No changes with whitespace ignored") | passed | `content-base/m-rows-a.png`, `content-fonts/m-fonts2.png` |
| 67 | Binary file ("Binary file changed", Open externally); 64 KiB binary in the fixture | passed | `content-base/ct-base-00-list.png` |
| 68 | Line of 12,000 characters (and 10k–20k fixture lines) | passed | `content-fonts/m-fonts.png`, `large/m-lg2.png` |
| 69 | No trailing newline | **failed** (cosmetic, D6) | `content-base/m-rows-a.png` |
| 70 | Empty file added | passed (Added, empty comparison) | `m-rows-b.png` |
| 71 | Executable-bit change ("Mode 100644 → 100755") and symlinks (target change shown as text) | passed; committed modes = `git commit` | `m-rows-a.png`, `results-content-*.txt` |
| 72 | Stage all + commit of all 17 kinds | passed: index and tree = `git add -A` + `git commit` (both runs) | `results-content-base.txt`, `results-content-fonts.txt` |

### Appearance and responsiveness

| # | Check | Result | Method | Evidence |
| --- | --- | --- | --- | --- |
| 73 | Light and dark (real window and `--shots`) | passed | A, C | `scale/m-st2.png`, `scale/m-shots.png` |
| 74 | Minimum size: WM_NORMAL_HINTS min 1040×608; a 700×400 request held at 1040×608 | passed | A | `window-run2/` |
| 75 | 1040×608 with long repository, worktree and branch names (middle trimming, ≥32 px drag gap) | passed | A | `window-run2/wn-03`, `wn-04` |
| 76 | Maximized; resized through 1040×608 → 1900×1040 with a 60,000-line diff open | passed (no crash, no stall) | A | `large/m-lg5.png` |
| 77 | Scale 1.5 on a real window: `Xft.dpi: 144` (X resources) and `AVALONIA_GLOBAL_SCALE_FACTOR=1.5` both honoured (1905×1049) | passed | A | `scale/m-scale.png` |
| 78 | Scale 2.0 on a real window (`AVALONIA_GLOBAL_SCALE_FACTOR=2`) on 1920×1080 | **failed** (D11) | A | `scale/sc-03-avalonia20-root.png`, `misc/sc2-root-repro.png` |
| 79 | Clipped or overlapping controls | **failed** (D2: Clone dialog messages) | A | `misc/m-d2.png` |
| 80 | Switching views while a read is pending; Cancel of a 1,000,000-commit search; no stale result later | passed | A | `large/m-pr2.png` |
| 81 | Keyboard focus visibility | **failed** (D3) | A | `workflows-run2/zoom-confirm-focus.png`, `misc/m-kb3.png` |

### Accessibility and other display servers

| # | Check | Result | Method | Evidence |
| --- | --- | --- | --- | --- |
| 82 | AT-SPI tree (at-spi2-core 2.52 + pyatspi): app is on the bus; push/toggle buttons and menu items without a name | passed: 0 of 28 (Changes), 0 of 22 (History) | AT-SPI | `misc/atspi-tree-*.txt` |
| 83 | weston 13 headless + Xwayland 23.2.6: start, window, render | passed | A (render only) | `weston-kbd/wk-00-render.png`, `test-linux/linux-ubuntu-24.04.log` |
| 84 | weston + Xwayland with real input | untested: any XTEST pointer motion crashed this Xwayland (also with `xmessage`, no app involved), and headless weston gives no window keyboard focus | — | `weston-isolate/`, `weston-kbd/results-weston-kbd.txt` |

### Simulated authentication (labelled "simulated": servers on the container's loopback; two clean runs, 16/16 each)

| # | Set-up | Check | Result | Evidence |
| --- | --- | --- | --- | --- |
| 85 | HTTP: `git http-backend` behind basic auth (`tools/qa/linux/http-git-server.py`, 127.0.0.1:8080), `credential.helper=store` | anonymous refused (401); clone, fetch, pull, push through the app | passed | `auth-run2/`, `auth-run3/results-auth.txt` |
| 86 | HTTP, wrong password | fetch: "fatal: Authentication failed for 'http://127.0.0.1:8080/repo.git/'", refs unchanged; push refused, server unchanged | passed | `auth-run3/m-auth-errors.png` |
| 87 | HTTP, no credential (no terminal) | "fatal: could not read Username … terminal prompts disabled" within 10 s, app responsive | passed | same |
| 88 | HTTP, `core.askPass` script | fetch succeeds | passed | `results-auth.txt` |
| 89 | SSH: local `sshd` (127.0.0.1:2222, keys only) with a generated ed25519 key file (`~/.ssh/config`) | clone and push through the app | passed | `au-08` |
| 90 | SSH, key file missing | "no such identity: …/qa_key: No such file or directory", refs unchanged | passed | `m-auth-errors.png` |
| 91 | SSH through `ssh-agent` (key only in the agent) | clone through the app | passed | `au-11` |
| 92 | SSH, empty agent | "qa@127.0.0.1: Permission denied (publickey).", refs unchanged | passed | `m-auth-errors.png` |
| 93 | The app's own authentication modes in Repository settings ("OpenSSH · private key file", "OpenSSH · agent or security key", Git Credential Manager) | untested (all SSH/HTTP tests used "Git defaults" with ssh config, agent and helpers) | — | |

### Real authentication: untested (not attempted, by instruction)

| Item | Status |
| --- | --- |
| Real HTTPS hosts (GitHub, GitLab, Azure DevOps), Git Credential Manager, GitHub accounts window | untested |
| Real SSH hosts and `known_hosts` prompts | untested |
| Hardware keys (YubiKey, FIDO2 `sk-` keys), Plink/Pageant | untested |
| Desktop keyrings (libsecret, GNOME Keyring, KWallet) | untested |

### macOS package: static only; never started on a Mac

Re-run with `tools/qa/linux/macos-static.sh` in the `gwc-packager:1` image (`macos/macos-static.txt`): passed.
Zip hash matches `SHA256SUMS` and the manifest; fresh unzip, all 449 manifest entries' regular files match size and
SHA-256; `packaging/macos/check-seal.py`: "main executable binds Info.plist and CodeResources; 213 resource files
hashed, 19 nested Mach-O files bound by cdhash, 212 symlinks sealed, 0 problems"; 20 Mach-O files, all arm64-only
(`llvm-lipo -archs` and `file`); Info.plist `CFBundleIdentifier` `org.gitworktreeclient.GitWorktreeClient`,
`CFBundleShortVersionString`/`CFBundleVersion` 0.33.0, `CFBundleExecutable` `GitWorktreeClient`,
`NSHighResolutionCapable` true, `LSMinimumSystemVersion` 14.0, `LSArchitecturePriority` arm64, no document or URL
types; main executable `-rwxr-xr-x`; `rcodesign print-signature-info` parses it (flags ADHOC). Nothing was run.

## Defects

Common set-up for the steps below: `pwsh tools/qa/linux/run-container.ps1 -Evidence <dir>` (image
`gwc-qa-linux:ubuntu` from `tools/qa/linux/ubuntu.Dockerfile`: Ubuntu 24.04 + the README runtime packages + test
tools; Xvfb 1920×1080, openbox), then `docker exec -u qa <container> bash -c '. /qa/lib.sh; …'`. Git identity
`git config --global user.name "QA Tester"; … user.email qa@example.invalid`. Coordinates are in the 1270×810 window.

**D1. The unpushed-commit strip says "Not pushed" after the commit was pushed.** Severity: wrong result (misleading
status). Reproduced 3/3. Steps: `git init --bare r.git; git clone r.git w; cd w; commit; git push`; edit a file; launch
the app on `w`; stage, type a message, Ctrl+Enter; Ctrl+Shift+P; F5. Result: the remote has the commit, `git status`
says `ahead 0`, the sync button turns to Pull, but the strip under the composer still reads "<subject> · Not pushed ·
just now". Expected: the strip leaves, or does not say "Not pushed" for a commit on the upstream. The caption is chosen
only by whether an upstream exists (`ComposerViewModel.PendingCaption`). Evidence: `workflows-run1/wf-10b-pushed-after-f5.png`,
`workflows-run2/`, `explore/k4-after-push-f5.png`.

**D2. Clone dialog validation messages are cut off under the footer buttons.** Severity: cosmetic. Reproduced 3/3.
Steps: Ctrl+Shift+R → Clone…; URL `/home/qa/m`; destination `/nonexistent/parent/x` (or an existing non-empty folder);
Enter. Result: "Choose a destination inside an existing f" / "The folder already exists and is not empt", clipped by
Cancel, no ellipsis or wrap. Expected: the whole message readable. Evidence: `misc/m-d2.png`, `explore/w6-cloned.png`.

**D3. Keyboard focus ring is drawn incompletely, so some focus stops look unfocused.** Severity: cosmetic
(accessibility). Reproduced in every confirmation dialog (5/5) and on the title chips. Steps: open any confirmation
(delete branch, delete worktree, undo commit); or press F6 until focus reaches the title row. Result: the ring around
the focused default Cancel button and the repository chip shows only its left edge and top corners; at start-up focus
is on the repository chip with no visible ring, so Space opens the repository flyout unexpectedly. The diff pane's
focus indicator is a plain black rectangle rather than the design's `FocusRing`. Expected (DESIGN "States"): a 1.5 px
`FocusRing` around the control. Evidence: `workflows-run2/zoom-confirm-focus.png`, `explore/e15c-cancel-focus-zoom.png`,
`misc/m-kb3.png`, `misc/m-kb1.png`.

**D4. A bare repository reaches the Changes view with a commit composer.** Severity: cosmetic. Reproduced 3/3.
Steps: `git init --bare b.git` with one pushed commit; launch on `b.git` (opens History, correct); click Changes or
press Ctrl+1. Result: Changes view with "No changes in this checkout", a commit message box and a (disabled) Commit
button. Expected (PARITY §1): the Changes tab is disabled for a bare repository and History is forced. Evidence:
`shapes-run1/m1.png` (sh-04), `shapes-run1/m5.png` (sh2-10, sh2-11).

**D5. Conflicted files show "No textual changes".** Severity: wrong result. Reproduced 2/2. Steps: `git init conf`;
base commit with `both.txt`, `del.txt`; branch `theirs` edits `both.txt`, deletes `del.txt`, adds `added.txt`; `main`
edits both, changes `del.txt`, adds a different `added.txt`; `git merge theirs` (conflicts UU, UD, AA); launch; click
each file. Result: every conflicted file's comparison is empty with "No textual changes", although the files contain
conflict markers. Expected: what Git shows (`git diff`: `diff --cc` with `<<<<<<< HEAD … >>>>>>> theirs` for
`both.txt` and `added.txt`; "Unmerged path del.txt"), or at least a conflict-specific message. Evidence:
`shapes-run1/m4.png`, `shapes-run1/sh2-conflict-git-diff.txt`.

**D6. "No newline at end of file" is drawn as an empty "…" band.** Severity: cosmetic. Reproduced 2/2 (both content
runs). Steps: commit `printf 'no newline at end' > nonl.txt`; change it to `printf 'no newline at end, edited'`; also a
symlink retarget; select the file. Result: below the changed line a slim band with "…" (the collapsed-context look),
no text. Expected: the note "No newline at end of file" (PARITY §8) or nothing; "…" suggests hidden unchanged lines
that do not exist. Evidence: `content-base/m-rows-a.png` (nonl.txt, link.txt), `m-rows-b.png` (new-link.txt).

**D7. `--shots --area history` aborts on Linux (exit 134).** Severity: blocks use of the packaged render mode for
History on Linux (test tooling; users unaffected). Reproduced 3/3, deterministic. Steps: unpack the package, run
`app/GitWorktreeClient --shots /tmp/out --area history` (with or without `--repo`). Result: 26 PNG, then
`InvalidOperationException: Sequence contains no matching element at HistoryShots.SelectFile`. Cause (confirmed with
Git): `HistoryFixture` runs `git update-index --chmod=+x tools/build.sh` and then `Commit()`, which runs `git add -A`;
with `core.filemode=true` (Linux) `add -A` restages the file's 0644 worktree mode, so the "mode" commit is empty
(`--allow-empty`) and `tools/build.sh` is not in its file list. On Windows (`core.filemode=false`) the chmod survives.
Evidence: `scale/shots-history-norepo1.log`, `scale/shots-history-norepo2.log`.

**D8. Settings lists the same Git twice ("2 Git installations found").** Severity: cosmetic. Reproduced 2/2 (two
containers). Steps: Ubuntu 24.04 (merged `/usr`: `/bin` → `/usr/bin`); Ctrl+, ; open the Git executable list.
Result: `/usr/bin/git` and `/bin/git`, the same file (`readlink -f /bin/git` = `/usr/bin/git`). Expected: one entry
(deduplicate by resolved path). Evidence: `scale/m-st2.png`, `explore/e3-settings.png`.

**D9. "Reveal in the file manager" does nothing and says nothing when no file manager is available.** Severity:
wrong result (silent failure). Reproduced 2/2. Steps: base image (no `xdg-utils`, no FileManager1 D-Bus service, a
session bus running); right-click a changed file → Reveal in the file manager; wait 30 s. Result: no window, no
message; the status row keeps the checkout path. In the same state "Open the checkout folder" and "Open with the
default app" correctly report "xdg-open was not found. Install xdg-utils to open files and folders." Expected: the
same clear message. Evidence: `misc/m-lt2.png`, `misc/m-lt3.png`.

**D10. A new repository alias is not applied to the repository chip and window title until restart.** Severity:
cosmetic. Reproduced 2/2. Steps: Ctrl+Shift+R; hover the row; Repository settings (gear); Alias "QA Alias"; Save; F5.
Result: `settings.json` holds the alias and the flyout row shows it, but the chip and title keep the old name ("m",
then "QA Alias" after changing it to "Second Alias"); after a restart they show the saved alias. Expected (dialog
text: "The name shown in the repository list and the title"): applied at once. Evidence: `misc/m-alias.png`,
`misc/al-04-top.png`.

**D11. At scale 2.0 on a 1920×1080 screen the window is larger than the screen.** Severity: wrong result in an edge
configuration (sync button, settings and Commit off-screen; Ctrl+Enter still commits). Reproduced 2/2. Steps:
`AVALONIA_GLOBAL_SCALE_FACTOR=2` launch on a 1920×1080 Xvfb with openbox. Result: WM_NORMAL_HINTS minimum 2080×1216,
window 2080×1216 at (1,20). Expected: the window fits the work area (the 1040×608 minimum at 2× needs 2080×1216
pixels, so the minimum should be clamped to the screen). Scale 1.5 fits (1905×1049). Evidence:
`scale/sc-03-avalonia20-root.png`, `misc/sc2-root-repro.png`.

## Observations (not counted as defects)

- **One unexplained lingering process after a close.** In the first window run, Alt+F4 unmapped the window but the
  process stayed alive (state `Sl`, 33 threads) for more than 9 minutes and had to be stopped. Not reproduced in 21
  further closes (2 scenario runs, 13-round loop, 6 isolated). Treat as unconfirmed. (`window-run1/results-window.txt`)
- **Fonts.** The README's runtime packages bring no font with CJK or emoji coverage (the app bundles Inter only); on
  such an install CJK file names and text render as boxes. With `fonts-noto-cjk` and `fonts-noto-color-emoji` they
  render correctly. A README hint would help.
- **Merge in progress.** During a conflicted merge the status row shows the checkout path; R32 showed
  "{Operation}. Continue in Terminal." (PARITY §5). The Resolve button and Conflict badges are present.
- **Search results vs details.** While a search with no matches is shown, the files pane and diff keep showing the
  previously selected commit, which is not in the list.
- **Popups on an X server without a compositor** have white square corners in the dark theme (rounded popups need an
  ARGB visual with a compositing manager). Expected on bare X11.
- **Accessibility name** "GridSplitter" on the Unstaged/Staged splitter (description is fine).
- **Xwayland 23.2.6 crash** under weston 13 headless on XTEST pointer motion and on a root-window capture: an X
  server issue reproduced without the app; the app exits when its X server dies.

## What could not be tested, and why

- Native Wayland session (the app is X11-only), GPU rendering, a physical display, real desktop sessions (GNOME, KDE:
  menu entry display, `StartupWMClass` matching): not available in containers.
- Real input under weston/Xwayland: see row 84.
- Real authentication (table above) and the app's explicit authentication modes (row 93).
- Discard: the app has no such command (row 22). Editor choice: no editor installed (row 35).
- Distributions other than the three; the glibc 2.27 floor on an old distribution.
- Interactive (method A) tests ran on Ubuntu 24.04 only; Debian 12 and Fedora 42 ran the packaged smoke test,
  install/uninstall and (Debian) 10 self-checks.
- Shared fixtures: only `large/repo/.git` was mounted read-only and copied inside the container (its worktree metadata
  holds Windows paths and was removed in the copy; `core.filemode`/`core.ignorecase` set for Linux in the copy).
  `medium` was not used.
