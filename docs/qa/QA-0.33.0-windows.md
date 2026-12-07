# QA report: Git Worktree Client 0.33.0, Windows package

Written before the project was renamed from Git Worktree Client to Simple Git Desktop; names are as they were then.

Which package each section tested:

| Section | Package SHA-256 | Commit |
| --- | --- | --- |
| Release package 7935f9f (ships) | `d8ba9c663562ef329f95523d464613a719ed61a2cb7f366e23e8577a2f7848fe` | `7935f9f` |
| Final check (earlier release build, superseded) | `f3374fb3f944b72dbbf21022417f7d3655d2f01b5bee3101f454f0cee9c205bc` | `c286209` |
| Delta check (earlier release build, superseded) | `5b61ed01076e808166e0a3eba16eea8b0e5e0c3a13e91779e274a77d354a0968` | `de37dc0` |
| Confirmation run | `245c41124ca042ec90e7d28c00149503c36800eb0c46f1404a0fa8db69eb382e` | `3fabaf0` |
| Re-check (D1–D13, regression pass) | `15cb2db5c08be48669663e3509a22cbbf7340dbeae48cbef6fd25b347b6ace9b` | `9ed8581` |
| First round (full matrix) | `f9c529a807c0024a01688338c3b5eed6f408234d6085405074d845a77c2a6174` | `b6cb391` |

Each result below belongs only to the package of its section.

## Release package 7935f9f

| Item | Value |
| --- | --- |
| Package | `C:\dev\git-worktree-client\artifacts\packages\0.33.0\GitWorktreeClient-0.33.0-win-x64.zip`, 70,498,616 bytes |
| SHA-256 tested | `d8ba9c663562ef329f95523d464613a719ed61a2cb7f366e23e8577a2f7848fe` (= `SHA256SUMS` and manifest; 234 files match; unpacked into the QA work folder `pkg6`) |
| Built from | commit `7935f9f` (`7935f9f0fb5567192369dacc80164fc4cc610a7a`, main); `qa/0.33.0` fast-forwarded to it |
| Scope | only the list below (the flyout row change); same environment and rules as before; disposable repository `<work>\repos6\flyout` with worktrees `w-dirty-worktree-with-a-long-name` (branch `dirty`, one uncommitted edit), a 60-character worktree on a 40-character branch (`feature/kkk…`), `wt-a`, `wt-b`, a 70-character branch `release/long-branch-name-…`, and a 71-character repository alias |
| Evidence | `artifacts/qa/windows/r6/` |

| Check | Result | Method | Details |
| --- | --- | --- | --- |
| `smoke-windows.ps1` | passed | C | 6 of 6; resources `0.33.0+7935f9f…`; self-check inside 203 s; `cold-launch` usable 1,549 ms (`r6/smoke.log`) |
| `--selfcheck --area all` × 2 | passed 2 of 2 | C | 163 s, 148 s; every area exit 0; "a long worktree name trims before the row actions" passed in both |
| Worktree flyout, highlight moved with the arrows onto each row, light, 150 % | passed | A | highlighted `w-dirty-…` row: name "w-dirty-worktree-with-a-long-…", branch "dir…", both end at or before the row actions' left edge (UIA: texts end ≤ 1496 px, actions start at 1496 px); 60-character row: "worktree-abcde…" and "feature/kkkkkkk…" end at 1292/1496 px; no text under Lock/Move/Delete; short rows (`main`, `wt-a`, `wt-b`) unchanged; second line (path) trims at the start; tooltip = full path (`r6/flyout/wt-flyout-light-*.png`) |
| Same, dark, 150 % | passed | A | same layout (`wt-flyout-dark-*.png`) |
| Locked long row | passed | A | name and branch trim before the "Locked" tag and the Unlock action (`locked-long-row-0.png`) |
| Branch flyout, 70-character branch highlighted, dark, 150 % | passed | A | "release/long-branch-name-long-bra…" ends at 1640 px, actions (merge, delete) start at 1684 px; tooltip = full name; other rows' "Checked out in …" lines trim (`branch-flyout-dark-long-0.png`) |
| Repository flyout, 71-character alias, dark, 150 % | passed | A | "A repository alias that is much lon…" ends at 894 px, "Open" tag at 957 px, actions (settings, remove) from 967 px; tooltip = full path (`repo-flyout-dark-alias-0.png`) |
| Hover over a row | untested | A | posted pointer moves do not produce the hover state on the private desktop (`wt-flyout-light-hover-0.png` shows no hover); the highlight via the arrow keys shows the same row actions and was checked instead |
| 100 % scale with the long names | untested | — | the private desktop is fixed at 150 %; the headless `--shots --area header` (180 PNG, exit 0) renders the flyouts at 1.0× only with the app's own short-name fixture, where the rows look as before (`r6/shots-header/header-flyout-*@1.0x.png`) |
| Lock (with reason) on the 60-character row | passed | A+D | "Locked worktree-…"; `git worktree list --porcelain` `locked long-row lock` |
| Unlock on that row | passed | A+D | "Unlocked …"; no `locked` line left |
| Delete on that row | passed | A+D | "Deleted worktree …"; not listed, entry and folder gone |
| Delete on the dirty long row | passed | A | refused: "Git deletes only clean worktrees. Commit, stash or discard the 1 changed file first." with the path on its own line |
| Keyboard in the flyout: Down/Up, Escape, Enter | passed | A | arrows move the highlight; Escape closes the flyout; Enter on `w-dirty-…` opens that worktree (chip and status path follow) |

---

## Final check (release package c286209)

| Item | Value |
| --- | --- |
| Package | `C:\dev\git-worktree-client\artifacts\packages\0.33.0\GitWorktreeClient-0.33.0-win-x64.zip`, 70,495,429 bytes |
| SHA-256 tested | `f3374fb3f944b72dbbf21022417f7d3655d2f01b5bee3101f454f0cee9c205bc` (= `SHA256SUMS` and manifest; 234 files match; unpacked into the QA work folder `pkg5`) |
| Built from | commit `c286209` (`c286209bb50c634a38602ffbbb605e8124d367f8`, main) |
| Scope | only the list below; same environment and rules as before (private desktop at 150 %, `GWC_COMPOSITION=redirection`, `GWC_RENDER=software` for screenshots, private Git configuration); fresh disposable repository `<work>\repos5\wtdel` with one worktree, `missing-1`, whose folder was moved away before the test (Missing); heavy background load |
| Branch note | `git merge --ff-only main` was refused because this branch had one commit (942bb1e, N3) after the merge base; main changes nothing under `docs/qa`, `tools/qa`, `packaging` or the test scripts, so the work continued on `qa/0.33.0` without merging or rebasing |
| Evidence | `artifacts/qa/windows/r5/` |

| Check | Result | Method | Details |
| --- | --- | --- | --- |
| `smoke-windows.ps1` | passed | C | 6 of 6; resources `0.33.0+c286209…`; self-check inside 166 s; `cold-launch` usable 1,990 ms (`r5/smoke.log`) |
| `--selfcheck --area all` × 2 | passed 2 of 2 | C | 195 s, 186 s, every area exit 0 |
| Delete the open worktree, `.git\worktrees\<name>\HEAD` held exactly 1.0 s, 6 runs | passed 6 of 6 | A+D | each: "Deleted worktree hold-N", `main` opened, not listed, `.git\worktrees\hold-N` gone, folder gone; `git worktree prune --dry-run` lists nothing for hold-N (its only line is the deliberately Missing `missing-1`) (`r5/wtdel/hold-1s.json`) |
| Delete the open worktree, HEAD held 10 s, 2 runs | passed 2 of 2 (stated limit) | A+D | row "Deleting worktree…", then "Deleted worktree long-N" about 4–9 s after the click while the handle was still open; no error; `main` opened; not listed; the entry `.git\worktrees\long-N` stays, `prune --dry-run` says "Removing worktrees/long-N: gitdir file does not exist". long-1's entry also survived long-2's delete (no prune any more). A later manual `git worktree prune` removed both; `prune --dry-run` empty afterwards (`r5/wtdel/hold-10s.json`) |
| Missing worktree in the same repository, checked after every one of the 15 deletions above and below | passed 15 of 15 | D | `missing-1` listed by `git worktree list` and `.git\worktrees\missing-1` present after every run (it was removed only by my own manual `git worktree prune` at the very end) |
| Delete the open worktree with nothing held, 5 runs | passed 5 of 5 | A+D | "Deleted worktree open-N", `main` opened, not listed, entry and folder gone (`r5/wtdel/open-and-other.json`) |
| Delete a worktree that is not open, 2 runs | passed 2 of 2 | A+D | `main` stays open, entry and folder gone |
| Dirty-worktree dialog, light and dark, 1040×608 at 150 % | passed | A | title "dirty has uncommitted changes"; the whole message is visible and wraps, the worktree path on its own line (wrapped inside the path); Close button inside the dialog (`r5/dialogs/dirty-dialog-light.png`, `-dark.png`) |
| Error Details dialog (new worktree in an invalid folder) | passed | A | the `fatal:` headline wraps over three lines; the raw "Details" block shows Git's output one line per Git line with a horizontal scrollbar (as in earlier builds) (`r5/dialogs/error-details-dark.png`) |

The Missing-worktree observation for `5b61ed01…` is N3 in the delta-check section below: there the 10 s held-file
runs removed the Missing worktree's entry (2 of 2); on `c286209` it survived every run.

**N2 final result:** fixed on `c286209` for the short hold (6 of 6 clean at 1.0 s, against 4 of 6 with a leftover entry
on `5b61ed01…`). With a 10 s hold the entry still stays until Git prunes it, which is the stated limit of the fix; the
app reports success and Git no longer lists the worktree. **N3:** fixed on `c286209` (the Missing worktree kept its
entry in 15 of 15 runs).

## Delta check (earlier release build 5b61ed01, superseded)

| Item | Value |
| --- | --- |
| Package | `C:\dev\git-worktree-client\artifacts\packages\0.33.0\GitWorktreeClient-0.33.0-win-x64.zip`, 70,496,079 bytes |
| SHA-256 tested | `5b61ed01076e808166e0a3eba16eea8b0e5e0c3a13e91779e274a77d354a0968` (= `SHA256SUMS` and manifest; 234 files match; unpacked into the QA work folder `pkg4`) |
| Built from | commit `de37dc0` (`de37dc06fc8c1b29d224078cea8f23badfd1e562`, main) |
| Scope | only the list below; same environment and rules as before; fresh disposable repositories `<work>\repos4`; heavy background load |
| Evidence | `artifacts/qa/windows/r4/` |

| Check | Result | Method | Details |
| --- | --- | --- | --- |
| `smoke-windows.ps1` | passed | C | 6 of 6; resources `0.33.0+de37dc0…`; self-check inside 299 s; `cold-launch` usable 1,765 ms (`r4/smoke.log`) |
| `--selfcheck --area all` × 2 | passed 2 of 2 | C | 271 s, 169 s, every area exit 0 |
| Delete the open worktree, 10 runs (no file held) | passed 10 of 10 | A+D | each `wt-N` opened through the flyout, History and back, Delete, confirm: "Deleted worktree wt-N", the app opens `main`, not in `git worktree list --porcelain`, admin folder and folder gone, `git worktree prune --dry-run` empty (`r4/wtdel/open-delete.json`) |
| Delete the open worktree with `.git\worktrees\<name>\HEAD` held about 1 s | **failed** in 4 of 6 runs (see N2) | A+D | first 3 runs (`hold-1..3`): my status polling made the hold about 2 s; "Deleted worktree hold-N", `main` opened, not listed, folder gone, **but `.git/worktrees/hold-N` left behind** and `prune --dry-run` reports "Removing worktrees/hold-N: gitdir file does not exist" (3 of 3). Then 3 runs with an exact 1.0 s hold (`hold-4..6`): 2 clean, 1 with the same leftover (`hold-5`). Leftovers of hold-1…3 disappeared during later deletions; hold-5's survived the next deletion (`r4/wtdel/hold-1s*.json`) |
| Delete the open worktree with HEAD held 10 s | **differs from the expectation** (2 of 2) | A+D | no error at any time: the row read "Opening main…", then "Deleted worktree hold-long" about 3.7 s after the click while the handle was still open; the app opened `main` and stayed usable (tabs, flyout). `.git/worktrees/hold-long` stayed; after the handle closed, `git worktree prune` removed it ("gitdir file does not exist") and `prune --dry-run` was then empty (`r4/wtdel/hold-10s*.json`, `hold-long-after.png`) |
| Delete a worktree that is not open, 2 runs | passed 2 of 2 | A+D | confirmation names the branch; "Deleted worktree other-N", `main` stays open, entry and folder gone, prune empty |
| Locked worktree | passed | A | no Delete action, only "Unlock locked"; still locked |
| Dirty worktree | passed | A+D | refused: "Git deletes only clean worktrees. Commit, stash or discard the 1 changed file in … first."; its edit kept |
| Stage and unstage (Shift+Down + Space, Enter) | passed | A+D | `git status` after each |
| Commit | passed | A+D | tree = index, parent, message, author |
| D1: caption Close during a slow commit | passed | A+D | "Committing… · closing when done", commit lands, window closes, no Git process left |

**N2. After a removal blocked by a held file, the app reports "Deleted worktree" while `.git/worktrees/<name>` is
left behind.** Severity: cosmetic or minor (the leftover has no `gitdir` file, so Git no longer lists it, the branch can
be checked out again in a new worktree, and `git worktree prune` removes it). Reproduced in 4 of 6 short holds and 2 of
2 ten-second holds.
- Steps: a disposable repository with a linked worktree `hold-N`; open it in the app; worktree flyout → "Delete hold-N";
  just before clicking the confirmation, open `.git\worktrees\hold-N\HEAD` with
  `[System.IO.File]::Open(path, 'Open', 'Read', 'Read')`; close it 1 s (or 10 s) later.
- What happens: "Deleted worktree hold-N", the app opens `main`, `git worktree list` no longer shows the worktree, but
  `.git/worktrees/hold-N` (HEAD, index, logs, refs, ORIG_HEAD; no `gitdir`) remains and `git worktree prune --dry-run`
  says "Removing worktrees/hold-N: gitdir file does not exist". With a 10 s hold no error is shown at all.
- Expected (per the fix description): the entry is pruned, so `prune --dry-run` has nothing to do; with a 10 s hold an
  error in the status row.
- Likely reason: Git deletes the `gitdir` file before it fails on the held file, so "Git no longer lists the worktree"
  is already true when the success check runs, and the prune either never runs or stops before the handle is closed.
- Under the heavy load I cannot tell whether the two clean exact-1 s runs went through the new path or Git simply started
  after the handle was closed.

**N3. The held-file fallback in this build also removes other worktrees' entries whose folder is missing.** Severity:
wrong result (a Missing worktree, e.g. on a disconnected drive, loses its registration; its files stay, but the folder is
no longer a working checkout when it comes back). Reproduced 2 of 2 on `5b61ed01…`.
- Steps: in the same disposable repository add a worktree `missing-N` and move its folder elsewhere (the app shows it
  as "Missing", `git worktree list --porcelain` marks it `prunable`); add `hold-X`; open `hold-X` in the app, Delete
  it, and hold `.git\worktrees\hold-X\HEAD` open for 10 s as for N2.
- What happens: "Deleted worktree hold-X"; `missing-N` disappears from `git worktree list` and from the flyout, its
  `.git/worktrees/missing-N` is deleted; in the moved folder `git status` now fails with "fatal: not a git repository:
  …/.git/worktrees/missing-N". The locked worktree in the same repository survived. `hold-X`'s own entry stayed
  behind (N2).
- Control runs: a deletion without a held file (`plain-a`) and one with a 1 s hold that ended clean (`hold-a`) left
  `missing-1` listed; the 10 s hold (`hold-b`, `hold-d`) removed it each time (`missing-1`, then a new `missing-2`). A 2 s
  hold (`hold-c`) ran after `missing-1` was already gone and left its own entry (N2).
- Expected: deleting one worktree never touches another worktree's registration. (The team lead's replacement deletes
  only the removed worktree's own `worktrees/<id>` and never runs `prune`.)
- Evidence: `r4/missing/runs-*.json`, `r4/missing/flyout-missing-0.png`.

---

## Confirmation run (final package)

| Item | Value |
| --- | --- |
| Package | `C:\dev\git-worktree-client\artifacts\packages\0.33.0\GitWorktreeClient-0.33.0-win-x64.zip`, 70,484,936 bytes |
| SHA-256 tested | `245c41124ca042ec90e7d28c00149503c36800eb0c46f1404a0fa8db69eb382e` (= `SHA256SUMS` and manifest; 234 files match, unpacked into the QA work folder `pkg3`, not next to the zip) |
| Built from | commit `3fabaf0` (`3fabaf0ba8ce02d0aeac89f1694313d0d6a14c40`, main) |
| Scope | **Only the list below ran on this final package.** The full re-check (D1–D13, oddities, regression pass) ran on the previous build `15cb2db5…` and is reported in the next section; the first round below that. |
| Environment | as before (Windows 11 Pro 26300, Git 2.46.2, private desktop at 150 %, `GWC_COMPOSITION=redirection`, `GWC_RENDER=software` for screenshot sessions, private Git configuration and settings, fresh repositories `<work>\repos3`); heavy background load |
| Evidence | `artifacts/qa/windows/r3/` |

| Check | Result | Method | Details |
| --- | --- | --- | --- |
| `smoke-windows.ps1` on the final zip | passed | C | 6 of 6: hash, 234 files, resources `0.33.0+3fabaf0…` and icon, `--selfcheck --area all` (164 s), `--shots --area shell` 108 PNG, `cold-launch` usable 1,796 ms (`r3/smoke.log`) |
| `--selfcheck --area all` × 3 | passed 3 of 3 | C | 288 s, 230 s, 267 s; every area exit 0 (`r3/selfcheck-1..3.log`) |
| Shell self-check × 6 more (N1 count) | passed 6 of 6 | C | N1 "Cancel is acknowledged synchronously": **0 failures in 10 shell runs** on this package (smoke 1 + full rounds 3 + repeats 6), so no diagnostic line was printed; previous build 3 of 9 |
| Cancel a slow fetch while selecting another file and switching to History | passed, 2 of 2 | A+D | `remote.origin.uploadpack = sleep 20 && git-upload-pack`, a new commit on the remote. The row shows "Fetching…", then the fetch's own "Waiting for sign-in…" hint, and keeps it after a file selection, History and back; Cancel → "Cancelled"; refs and remote unchanged also 22 s later; no fetch process left |
| Cancel a long search with no write running | passed, 2 of 2 | A | large fixture (read-only), no-match message search: row "Searching commit messages…", Cancel → "Cancelled" |
| Cancelled-search state | passed, 2 of 2 | A | "Search cancelled · edit the query or press Enter to retry", 0 commits, files pane empty, comparison "Select a commit" |
| Status row during a commit plus an automatic refresh | passed (with a limit) | A+D | 12 s pre-commit hook; during it a working file was changed and window activation posted: the row stayed "Committing…" (no Cancel, as for a must-finish write), then "Committed e7321242 · Commit during refresh"; commit tree = index, parent and message correct. Whether the automatic refresh actually ran during the write cannot be seen from outside |
| O-R1: disabled Changes tab says why (UIA) | passed | A | bare repository: Changes `IsEnabled=false`, HelpText "A bare repository has no working files"; History "Show history (Ctrl+2)"; Ctrl+1 keeps History |
| Start-up focus: normal open | passed | A | first Changes row ("README.md, Modified"); also on the large fixture |
| Start-up focus: bare repository | passed | A | first History row ("Second bare commit, 40e813cb, …") |
| Start-up focus: Welcome view | passed | A | "Add existing…"; no focus ring in the start-up frame (`r3/welcome/welcome.png`) |
| Stage and unstage (Shift+Down + Space, Enter) | passed | A+D | `git status` after each |
| Undo newest commit with other changes staged | passed | A+D | index tree and `status --porcelain=v2` identical to the `git reset --soft` twin; "Commit undone · changes staged" |
| Commit | passed | A+D | message, author, files |
| Squash of three consecutive commits (later commit and staged work present) | passed | A+D | same HEAD tree, squashed tree = old 3rd commit's, parent = old base, index unchanged |
| Stale force-with-lease rejected | passed | A+D | "origin/main moved after your last fetch…", local and remote unchanged |
| D1: caption Close during a slow commit | passed | A+D | "Committing… · closing when done", the commit lands, then the window closes; no Git process left |
| Large fixture unchanged | passed | D | `.git` snapshot identical before and after (65 files) |

Not run on the final package: everything else in the re-check and first-round sections below (including simulated
authentication, bench scenarios, the other shapes and content cases).

**Extra, before the next Core fix: deleting the open worktree (attempted reproduction on `245c4112…`).** Reported
intermittent failure: "error: failed to delete '.git/worktrees/<name>': Permission denied", leaving a half-removed
worktree. Steps (A+D): a disposable repository with 30 tracked files and linked worktrees `wt-1`…`wt-14`, each with its
own branch and commit; in the app, switch to the worktree (flyout), go to History and back to Changes (reads), open the
worktree flyout, choose "Delete wt-N" on the open worktree, confirm; then `git worktree list --porcelain`,
`.git/worktrees/wt-N` and the folder are checked. Result: **not reproduced with real input**. 10 recorded runs
(wt-5…wt-14): 0 errors, status "Deleted worktree wt-N" each time, never listed afterwards, admin folder and worktree
folder gone. Runs wt-1…wt-4 also completed (their status rows were not recorded because my script stopped; `git
worktree list` showed them gone with no leftovers). Final `git worktree list`: only `main`. Evidence `r3/wtdel/results.json`.

---

## Re-check (second round, rebuilt package)

| Item | Value |
| --- | --- |
| Package | `C:\dev\git-worktree-client\artifacts\packages\0.33.0\GitWorktreeClient-0.33.0-win-x64.zip`, 70,483,608 bytes |
| SHA-256 tested | `15cb2db5c08be48669663e3509a22cbbf7340dbeae48cbef6fd25b347b6ace9b` (= `SHA256SUMS` and manifest; 234 extracted files match, no extra files) |
| Built from | commit `9ed8581` (`9ed85810d5d789b53004ffe23989d9437cdd838c`, main) |
| Environment | as in the first round: Windows 11 Pro 26300, Git 2.46.2, private desktop at 150 %, `GWC_COMPOSITION=redirection`, `GWC_RENDER=software` for screenshot sessions, private Git configuration and settings; the machine was under heavy load |
| Methods | A (real input on a real window), B (bench), C (headless), D (Git CLI comparison), as described below; fresh disposable repositories (`<work>\repos2`) |
| Evidence | `artifacts/qa/windows/r2/` |

**Summary.** D1–D13: 13 of 13 fixed. Oddities: 2 of 4 fixed (undo wording, flyout highlight), 2 unchanged by design
(sign-in hint for a slow local-folder remote, Enter on a destructive dialog). New: N1, an intermittent failure of the
shell self-check "Cancel is acknowledged synchronously" (3 of 9 runs; real-window Cancel worked 4 of 4); one
accessibility observation (O-R1). Smoke test passed. Regression pass over every first-round area: no regression found.

### Smoke test and self-check (C)

| Run | Result |
| --- | --- |
| `packaging/smoke-windows.ps1` on the new zip | **passed**, 6 of 6: hash; 234 files; resources `0.33.0+9ed8581…`, icon; `--selfcheck --area all` (219 s, all 5 areas); `--shots --area shell` 108 PNG; `cold-launch` usable 2,543 ms (`r2/smoke.log`) |
| `--selfcheck --area all`, round 1 | passed (243 s) |
| `--selfcheck --area all`, round 2 | **failed**: shell exit 1, `FAIL  Cancel is acknowledged synchronously`; header, changes, settings, history passed (286 s) |
| `--selfcheck --area all`, round 3 | passed (205 s) |
| `--selfcheck --area shell`, 6 repeats after round 3 | 4 passed, 2 failed with the same check (repeats 4 and 5) |

Logs: `r2/selfcheck-1..3.log`, `r2/selfcheck-shell-1..6.log`. In every failing run the next checks ("the status row
reads Cancelled", "an error survives an automatic refresh", "Dismiss clears the error") passed.

### D1–D13

| Defect | First round | Re-check | Evidence (re-check) |
| --- | --- | --- | --- |
| D1 Close during a write | failed (caption Close abandoned the write) | **fixed**. Commit with a 12 s pre-commit hook: caption Close 2 of 2, Alt+F4 1 of 1, WM_CLOSE 1 of 1 — status "Committing… · closing when done", the commit lands, then the window closes; no Git process left. Push still in its connection phase + caption Close: "Cancelling…", push cancelled, remote unchanged, window closes, no Git process left (cancellable work is cancelled, as designed) | `r2/d1/`, session logs `r2-d1a..e` |
| D2 History rows' accessible names | failed (type names) | **fixed**: commit row "Base, 04a987d5, QA Tester, 21 minutes ago", file row "a.txt, Added" | UIA |
| D3 README promises discard | failed | **fixed**: README step 3 now says "stage and unstage …" | `README.md` |
| D4 No-newline tag | failed | **fixed**: CRLF → no newline shows "No newline at end of file" on the changed line; a file without final newline on both sides shows the tag on both; mixed CRLF/LF lines keep "CRLF → LF" | `r2/shapes/d4-*.png` |
| D5 Chips after a worktree switch | failed | **fixed**: widths follow the names (wt-feature 194 px, main 140 px, back to 194 px, wt-locked 190 px / branch 232 px) | `r2/wt/chips-*.png` |
| D6 Error headline | failed | **fixed**: "fatal: could not create leading directories of '…/bad:name/.git': Invalid argument" in the status row and dialog | `r2/wt/d6-*.png` |
| D7 Conflicted files | failed ("No textual changes") | **fixed**: rows "Conflict, both modified / deleted on the other side / added by both"; both-modified and added-by-both compare HEAD with the working file (markers shown, same as `git diff HEAD`); deleted-on-the-other-side shows "Deleted on the other side. This checkout still has the file. Resolve the conflict, then stage the result." | `r2/shapes/d7-*.png` |
| D8 Tab tooltips | failed | **fixed**: "Show changes", "Show history" | UIA |
| D9 Bare repository Changes tab | failed | **fixed**: tab disabled, Ctrl+1 and a click keep History. See O-R1 for the reason text | `r2/shapes/d9-bare.png` |
| D10 Default identity on first opening | failed | **fixed**: "Automatic (Git)" on the first opening (fresh settings file) | `r2/wt/settings-first-open.png` |
| D11 Access-key underscores; "current" twice | failed | **fixed**: "Edit identities…", "Add…" (Alt+A), "Edit…" (Alt+E), "Remove…" (Alt+R); branch row "locked-branch, Current"; no name with an underscore access key in the tree | UIA |
| D12 Alias not applied live | failed | **fixed**, 2 of 2: chip and title change at once on Save | `r2/wt/d12-alias.png` |
| D13 Fetch text | failed ("every remote") | **fixed**: "Fetch from the branch's remote"; with a second remote only `origin` is fetched, which now matches the text | UIA, `git for-each-ref` |

### Oddities and other announced changes

| Item | Re-check |
| --- | --- |
| Undo dialog wording | **fixed**: with a draft "The draft in the commit message box stays; the undone commit's message is not restored." (draft kept); with an empty box "The message goes back to the commit message box." (message restored) |
| Flyout highlight | **fixed**: worktree and branch flyouts open on the current item |
| "Waiting for sign-in…" for a slow local-folder remote | unchanged (still shown after 2 s; by design it "says what is likely") |
| Enter on a destructive dialog | unchanged: closes "Rewrite remote branch" without acting and without a footer note (consistent with "never the default") |
| "Merge in progress. Continue in Terminal." during a merge | passed |
| Search with no match clears the files pane and the comparison | passed ("No commit matches …", 0 files, "Select a commit") |
| Start-up focus in the active view's list, no ring until the keyboard is used | passed (focus on the first Changes row, no ring in the start-up frame) |
| Focus ring drawn whole | passed (Tab to the worktree chip: complete ring) |
| Window fits a working area smaller than 1040×608 | untested: the private desktop's working area cannot be made smaller |

### New findings

**N1. Intermittent self-check failure "Cancel is acknowledged synchronously" (shell area).** Severity unclear
(possibly a timing issue of the check under load). 3 of 9 shell runs (1 of 3 full rounds, 2 of 6 repeats); 0 of 3 in
the first round. Steps: copy `Shots/New-ChangesFixture.ps1` next to the exe, run `GitWorktreeClient.exe --selfcheck
--area shell` several times under CPU load. The check (`Shots/SelfCheck.cs`) starts an operation, runs the Cancel
command and expects at once `Token.IsCancellationRequested`, text "Cancelling…" and `!Status.CanCancel`; one of the
three does not hold. On the real window Cancel was acknowledged correctly 4 of 4 (slow fetch, hanging credential helper,
large search, and a push cancelled by the caption Close). Logs `r2/selfcheck-2.log`, `r2/selfcheck-shell-4.log`, `-5.log`.

**O-R1 (observation, accessibility).** The bare repository's disabled Changes tab carries the reason "A bare repository
has no working files" only in its visual tooltip (checked by the package's header self-check); its UIA HelpText stays
"Show changes", so a screen reader does not hear why the tab is disabled.

### Regression pass (rebuilt package)

| Area | Reruns | Result |
| --- | --- | --- |
| Write workflows vs Git (basic repo): keyboard stage of 2, row-button stage, context-menu unstage "1 file", Ctrl+click + Enter unstage, Ctrl+A + Space, commit (tree = index, parent, identity), push, fetch, pull | 1 each | passed, 9 of 9 |
| Draft kept across views and after a failed commit (`index.lock`) | 1 | passed |
| Draft kept per worktree | 1 | passed |
| Undo newest commit with other changes staged vs `git reset --soft` twin | 1 | passed (identical index tree `931d546…`, status) |
| Squash 3 middle commits with a later commit and staged work | 1 | passed (trees, parent, index, later commit) |
| Stale force-with-lease rejected; fresh lease succeeds | 1 | passed |
| Cancel a slow fetch | 1 (+3 other cancels above) | passed (refs unchanged, no lock, `fsck` clean, no late change) |
| Branches: create, switch, route to other worktree, merge into current, delete | 1 each | passed |
| Worktrees: new, lock with Unicode reason, unlock, move, delete | 1 each | passed (one UIA COM error in my driver, retried) |
| Shapes: empty (first commit), staged rename and renames in history, octopus merge vs each of 4 parents, detached HEAD, bare, conflicts | 1 each | passed (octopus 4 of 4 parents = `git diff --name-only`) |
| Content: list vs `git status` (16 = 16), whitespace toggle (= empty `git diff -w`), binary, mode change, submodule, line endings, no newline | 1 each | passed |
| Light and dark (switch, save) | 1 each | passed |
| Window: maximize, restore, minimize, restore, minimum size (1040×615 DIP), resize back, drag-region hit test (HTCAPTION) | 1 each | passed |
| Large fixture (read-only): page 1 and 2 vs `git log --skip`, ID search, "checkpoint" 199 = Git, switch away during a search (96 ms) and Cancel, 60k-line diff +30,000 −30,000, 5,000-file commit filter 53 of 5,000 | 1 each | passed; `.git` unchanged after the session and after the bench |
| Private repository (read-only): status count, 6 History rows = `git log`, first commit 746 files | 1 | passed; `.git` unchanged (1,457 files) |
| Simulated authentication (127.0.0.1, `git http-backend`, basic auth, private helper): clone, push, fetch, no credentials (error in 6 s, refs unchanged), hanging helper + Cancel (8 s, helper gone, no later request) | 1 each | passed, 5 of 5 |
| Bench scenarios (B) | 1 each (2 reruns) | passed, 6 of 6: `cold-launch`; `refresh` (lists, selection, document and viewport kept in all 5 refreshes); `search` 6 of 6 actions; `large-diff` 74 of 74 actions; `tabs` and `select-file` first timed out because my regression commits had left the repository clean (the app then opens on History and the driver's "enter History" step sees no switch: a bench precondition), and passed (12 of 12, 4 of 4) after adding a working change. Traces `r2/bench/` |
| Headless renders | — | only the smoke test's `--shots --area shell` (108 PNG); the other areas were not re-rendered |

Not rerun on this package: repository registry Initialize, local-path clone, Remove from list, keyboard-only Tab order
walks, the 232-control accessibility walk (only the targeted names above), 2.0× renders.

---

# First round (package `f9c529a8…`, commit `b6cb391`)

**Summary.** Matrix: 76 passed, 6 failed, 2 partly checked, 1 untested. Simulated authentication: 5 passed, SSH
untested. Real authentication: 5 modes untested by instruction. Bench scenarios: 6 passed (2 runs not counted, see
"Bench runs"). Smoke test and 3 self-check rounds passed. 13 defects: D1, D2, D3, D4, D7, D13 wrong result
(D1 the most serious: the title-bar Close abandons a running commit or push); D5, D6, D8–D12 cosmetic. None blocks use.
The shared fixtures and the private repository were byte-identical in `.git` after being opened.

## Package and environment

| Item | Value |
| --- | --- |
| Package | `GitWorktreeClient-0.33.0-win-x64.zip`, 70,409,731 bytes |
| SHA-256 tested | `f9c529a807c0024a01688338c3b5eed6f408234d6085405074d845a77c2a6174` (matches `SHA256SUMS` and the manifest; the 234 extracted files match the manifest's sizes and hashes, no extra files) |
| Built from | commit `b6cb391` (manifest `commit`, `commitDirty: false`); report written on branch `qa/0.33.0` at the same commit |
| Windows | Windows 11 Pro 10.0.26300 (x64); Windows 10 not available |
| Session | the app and the QA driver ran on private desktops (`CreateDesktop`, never the input desktop) inside job objects, started from a non-interactive tool shell; nothing was shown on or captured from the interactive desktop |
| Git | 2.46.2.windows.1; every Git process (app and CLI) used a private `GIT_CONFIG_GLOBAL` in the QA work folder and `GIT_CONFIG_NOSYSTEM=1` |
| Display scale | 144 DPI (150 %) on the private desktop: every real-window check ran at 150 % |
| Composition / renderer | `GWC_COMPOSITION=redirection` in every real-window run; `GWC_RENDER=software` in sessions that took screenshots (see Methods) |
| Settings | a session-local file via `GIT_WORKTREE_CLIENT_SETTINGS_PATH` (the user's settings were never read or written) |
| Load | the machine was shared with other jobs; no timing below is a measurement |

Work folder: `%LOCALAPPDATA%\Temp\gwc-qa-win-1e516d16` (disposable repositories, sessions, simulated servers).
Evidence: `artifacts/qa/windows/` (git-ignored); paths in this report are relative to it.

## Methods

- **A. Real input on a real window.** `tools/qa/windows/Start-QaSession.ps1` creates a private desktop and a job
  object, starts the extracted `GitWorktreeClient.exe` and `QaDriver.ps1` on that desktop, and serves commands through a
  session folder (`QaClient.psm1`, `QaSteps.psm1`). The driver reads the UI Automation tree of the app's windows and
  sends real window messages to the app's own window procedure: mouse move/down/up/double-click/wheel posted at the
  element's position (the popup window for menus and flyouts), keys as `WM_KEYDOWN`/`WM_CHAR`/`WM_KEYUP` per character
  (`VK_PACKET` for non-ASCII), with Ctrl/Shift/Alt placed in the app thread's keyboard state (`AttachThreadInput` +
  `SetKeyboardState`); captures use `PrintWindow`. The system folder picker was driven with `WM_SETTEXT` and
  `WM_COMMAND IDOK` (`pick-folder.ps1`).
  - `SendInput` is impossible there: from the private desktop it returns 0 with error 5 (`OpenInputDesktop` denied).
  - With the default renderer `PrintWindow` and a window-DC `BitBlt` return a white image on the uncomposed private
    desktop; with `GWC_RENDER=software` they return the real frame, so screenshots come from software-rendered sessions.
    The default renderer was used for the first sessions (open, UIA tree, input) and for the bench runs.
  - Tooltip popups do not open from posted pointer moves on the inactive desktop. Tooltip text was checked through UIA
    `HelpText`, which Avalonia fills from `ToolTip.Tip`.
  - Hover-only row actions were reached through selection/keyboard focus (they show on hover, selection or focus).
- **B. In-app driver**: bench scenarios through `src/GitWorktreeClient.Desktop/Bench/Run-PrivateDesktop.ps1`.
- **C. Headless from the package**: `--selfcheck` and `--shots` from the extracted folder (the test-only
  `Shots/New-ChangesFixture.ps1` copied next to the exe, as the smoke test does).
- **D. Git command line comparison** after each write, in the same repository or a twin built identically
  (`New-QaRepos.ps1 -Shape twin` gives byte-identical commits).

Read-only repositories: before and after opening `C:\dev\gwc-fixtures\large\repo` and the private repository, every
file under their `.git` was listed with size, time and hash (`Snapshot-GitDir.ps1`): **no difference** in either
(65 and 1,456 files). Both were opened with `GIT_OPTIONAL_LOCKS=0`.

## Smoke test

`pwsh packaging/smoke-windows.ps1 <zip> -WorkDir <work>\smoke -Keep`, run as-is with the private Git environment:
**passed**, all 6 steps: package hash; 234 files; version resources and icon; `--selfcheck --area all` in 159 s
(shell, header, changes, settings, history all pass); `--shots --area shell` 108 PNG; `cold-launch` on a private
desktop, usable 1,342 ms after process start. Log: `smoke-run1.log`.

## Matrix

### Write workflows (A + D, 150 %)

| Check | Result | Method | Evidence / comparison |
| --- | --- | --- | --- |
| Open a repository from the command line | passed | A | every session |
| Add existing (Ctrl+O, system folder picker) | passed | A | 6 repositories added; `s16/` |
| Clone from a local bare repository | passed | A+D | HEAD = bare HEAD, upstream `origin/main` |
| Clone over HTTP with authentication (simulated) | passed | A+D | see Authentication |
| Initialize (repository flyout) | passed | A+D | `.git` created, branch `main` |
| Remove from list (current repository) | passed | A | confirmation says files stay; folder still on disk; Welcome title |
| Switch repository (Ctrl+Shift+R, type, Enter) | passed | A | |
| Switch worktree (Ctrl+Shift+T, filter, arrows, Enter) | passed (chip sizing: D5) | A | title, path and chips follow |
| Branch checked out elsewhere routes to that worktree | passed | A+D | footer "feature is already checked out in …" |
| Create, switch, delete branch; merge into current | passed | A+D | `symbolic-ref`, `for-each-ref`; merge = `git merge` fast-forward |
| New worktree with a new branch | passed | A+D | invalid folder → error, see D6; Git itself leaves the new branch behind (`git worktree add -b` does the same) |
| Delete, move, lock (Unicode reason), unlock worktree | passed | A+D | `git worktree list --porcelain` |
| Stage: keyboard (Shift+Down, Space), row button, Ctrl+click + Space, Ctrl+A | passed | A+D | `git status` after each |
| Unstage: context menu ("Unstage 1 file"), Enter on a Ctrl+A selection | passed | A+D | |
| Discard (one, several, keyboard, menu) | **failed** (D3) | A | no discard command exists |
| Commit with the configured identity (Ctrl+Enter) | passed | A+D | tree = index `write-tree`, parent = old HEAD, author/committer as configured, box cleared |
| Commit with a profile chosen for the repository (Unicode name) | passed | A+D | `git log` author and committer `Ана Тест <ana@example.invalid>` |
| First commit in an empty repository | passed | A+D | |
| Amend | untested | — | not offered by the app (R32 had none either) |
| Fetch (Ctrl+Shift+F) | passed, but only the branch's remote (D13) | A+D | `origin/main` = remote tip, HEAD unchanged, "0 ahead · 1 behind" |
| Pull with unrelated local changes | passed | A+D | fast-forward, local changes kept |
| Push / publish | passed | A+D | remote, local and `origin/main` equal |
| Refresh (F5) on Changes and History | passed | A | |
| Refresh with a diff open keeps the viewport | passed | B | `refresh-unchanged`: lists, selection, document and viewport kept |

### Rules

| Rule | Result | Method | Evidence |
| --- | --- | --- | --- |
| Draft kept across Changes → History → Changes | passed | A | `s07` |
| Draft kept after a failed commit (`index.lock` present) | passed | A+D | Git's error shown, HEAD unchanged, draft intact; `s07/01-failed-commit.png` |
| Draft kept per worktree (both directions) | passed | A | |
| Undo newest commit with other changes staged keeps that staging | passed | A+D | CLI twin `git add a.txt; git reset --soft HEAD~1`: identical index tree and status; footer "Commit undone · changes staged" |
| Squash 3 consecutive commits with a later commit and staged work | passed | A+D | squashed tree = old 3rd commit's tree, later commit kept with identical tree, parent = old base, index unchanged, messages oldest first |
| Force-with-lease rewrite rejected after the remote moved (stale lease) | passed | A+D | "origin/main moved after your last fetch, so Git refused…", local and remote unchanged; CLI twin "! [rejected] (stale info)" |
| Rewrite after a fresh fetch; typed name must match exactly | passed | A+D | "Main" keeps the button disabled; remote = local tip |
| Write in progress when the window is asked to close | **failed** for the title-bar Close button (D1); passed for WM_CLOSE | A+D | WM_CLOSE: "Committing… · closing when done", window closes after the commit (`s11/`) |
| Cancelling a network operation leaves the repository consistent | passed | A+D | slow `uploadpack` fetch, slow `receivepack` push and a hanging credential helper: refs unchanged, no `*.lock`, `git fsck` clean, no Git or helper process left, no late request at the server |

### Repository shapes

| Shape | Result | Method | Notes |
| --- | --- | --- | --- |
| Empty repository (unborn `main`) | passed | A+D | branch chip `main`, "Add remote…", first commit correct |
| Bare repository | passed with D9 | A | opens on History, no branch chip, "Fetch" with "Bare repository"; Changes tab still reachable (D9) |
| Detached HEAD (repository and linked worktree) | passed | A | chip tooltip "Detached at 8d400915", sync tooltip "Detached HEAD", no undo strip |
| Linked worktrees, locked worktree | passed | A+D | badges Main/Locked, lock reason in tooltip, Unlock only action on the locked row, main row has no actions |
| Staged and unstaged changes together | passed | A+D | |
| Merge conflicts: UU, UD, AA | **failed** (D7) | A+D | listed as three "Conflict" rows (= `git status`), sync "Resolve", commit and branch chip disabled; the comparison shows "No textual changes" |
| Renames, plain and with edits; staged rename | passed | A+D | `plain-renamed.txt → plain-again.txt`, "Renamed · 92% similar", same as `git show -M` |
| Two-parent merge, octopus (4 parents), each parent | passed | A+D | files per parent = `git diff --name-status <parent> <merge>` for every parent |
| Large fixture: 1,000,000 commits on `main` | passed | A+D | "1–200 of 1,000,000" (= `rev-list --count`), pages 2 and 3 start at `git log --skip=200/400` |
| Large fixture: search by ID (deep commit #345678), by message | passed | A+D | 1 match; "checkpoint" 199 matches = `git log --grep` count, first row equal |
| Large fixture: 60,005-line diff | passed | A+D | +30,000 −30,000 = `--numstat`; scroll, F7, resize to 1040×608, maximize, restore with it open |
| Large fixture: 5,000-file commit, file filter | passed | A+D | "53 of 5,000 changed files" = paths containing `m00` |
| Private repository (read-only) | passed | A+D | status entries, History rows and order, a commit's file count all equal Git; `.git` unchanged |

### Content

| Content | Result | Method | Notes |
| --- | --- | --- | --- |
| Cyrillic, CJK, emoji, precomposed and decomposed combining marks, spaces | passed | A+D | list = `git status` (16 of 16) |
| 230-character path (`core.longpaths`) | passed | A+D | directory trims, name stays |
| CRLF, LF, mixed line endings | passed | A | per-line "CRLF → LF" badges on the changed lines only |
| CRLF → no newline at end of file; no newline on both sides | **failed** (D4) | A+D | |
| Whitespace toggle | passed | A+D | "No changes with whitespace ignored" = empty `git diff -w` (whitespace and mixed-EOL files) |
| Binary file | passed | A | "Binary file changed" |
| Line of 12,000 characters | passed | A | horizontal wheel scrolls both sides together |
| Empty file, new empty file | passed | A | "Empty file added" |
| Mode-only change | passed | A+D | "Mode 100644 → 100755", "File mode changed from 100644 to 100755" |
| Submodule entry | passed | A+D | "Submodule added · b51698d" |

### Title bar, window, keyboard

| Check | Result | Method | Notes |
| --- | --- | --- | --- |
| Drag region | passed (hit test) | A | `WM_NCHITTEST`: drag gap, chip gaps and the status row = HTCAPTION; chips, sync, settings = HTCLIENT; the drag itself needs a real mouse (untested) |
| Minimize, maximize, restore buttons | passed | A | `IsIconic`/`IsZoomed`; Maximize becomes "Restore" (name, tooltip, glyph) |
| Caption double-click maximizes and restores | passed | A | `WM_NCLBUTTONDBLCLK` HTCAPTION |
| Snap layouts on maximize | partly | A | maximize area hit-tests as HTMAXBUTTON (Windows shows snap layouts for it); the flyout itself needs a real pointer |
| Close | **failed** during a write (D1); passed when idle | A | idle: the process exits with code 0 |
| Resize borders | passed (hit test) | A | edges and corner return HTTOP/HTLEFT/HTBOTTOMRIGHT |
| Minimum size 1040×608 enforced | passed | A | a 600×400 request gives 1040×615 DIP |
| Shortcuts: F5, F6/Shift+F6, F7, Ctrl+1/2, Ctrl+F, Ctrl+Enter, Ctrl+O, Ctrl+, , Ctrl+Shift+R/T/B/F/P, Esc | passed | A | Ctrl+Shift+Y and Ctrl+Shift+L not exercised |
| Keyboard-only Changes | passed | A | Tab cycles every enabled control (list → splitter → comparison → title → status → tabs → composer → section header → list); Space/Enter stage/unstage |
| Keyboard-only History | passed | A | Ctrl+F, Enter, Esc clears, Down into the list, Tab to copy ID, filter, files |
| Destructive dialogs: red primary, never the default | passed | A | Enter on "Rewrite remote branch" cancels instead of rewriting |

### Settings

| Check | Result | Method | Notes |
| --- | --- | --- | --- |
| Theme System/Light/Dark, live, saved, restored at restart | passed | A | `s20/dark-main.png`, `s21/` |
| Identities: add (Unicode), choose per repository, commit uses it | passed | A+D | |
| Default commit identity field | passed with D10 | A | blank on the first opening |
| Git and editor choice | passed (display) | A | Git found `C:\Program Files\Git\cmd\git.exe`, 4 editors; choosing another Git not tried |
| Repository settings: alias, check connection, add a remote | passed with D12 | A+D | "Connection succeeded"; `git remote -v` shows the new remote |
| Settings saved and restored at restart (theme, identity, alias, window) | passed | A | |

### Appearance and responsiveness

| Check | Result | Method | Notes |
| --- | --- | --- | --- |
| Light and dark | passed | A, C | |
| 1040×608, 1270×810, maximized, min size with long names | passed | A, C | long branch name trims in the middle; drag gap 50 px ≥ 32 DIP at 150 % |
| Resize while a diff is open | passed | A | 60k-line diff |
| 150 % | passed | A, C | every real-window run |
| 200 % | partly | C | `--shots` renders 2.0× only for the shell's main Changes/History views (10 PNG); other surfaces at 1.0× and 1.5× only; no real 200 % display |
| Headless renders, all areas | passed | C | shell 108, header 168, changes 56, settings 184, history 192 PNG, exit 0 each; reviewed samples show no clipping or overlap |
| Chips after a worktree switch | **failed** (D5) | A | |
| Every icon button has an accessible name and a tooltip | passed for icon buttons | A | 232 controls in 8 states (Changes, History, comparison menu, sync menu, repository and branch flyouts, commit editor, Settings): none without a name; all icon buttons have HelpText. Offenders elsewhere: D2, D11, D8 |
| Switching views while a large search runs, then Cancel | passed | A | Ctrl+1 / Ctrl+2 answered in < 100 ms, leaving History stops the search, returning restarts it, Cancel: "Search cancelled · edit the query or press Enter to retry", no stale rows |
| Progress for operations over ~150 ms | passed | A | spinner, operation text and Cancel in the status row (`s07/09-fetch-busy.png`, `s18/search-message.png`) |

### In-app bench scenarios (B, private desktop, default renderer)

See the section "Bench runs" below.

### Headless self-check (C)

| Round | Result |
| --- | --- |
| 1 (inside the smoke test) | passed: shell, header, changes, settings, history |
| 2, 3 (`--selfcheck --area all` from the extracted package) | passed both (127 s and 108 s), every area exit 0; logs `selfcheck-round2.log`, `selfcheck-round3.log`. The intermittent changes-area failures recorded in `docs/PACKAGING.md` did not occur in 3 of 3 rounds here |

## Authentication

### Simulated (all labelled simulated; 127.0.0.1 only)

`tools/qa/windows/auth_http_server.py` served bare repositories through `git http-backend` with HTTP basic
authentication; the credential helper was a script in the QA work folder, configured only in the private
`GIT_CONFIG_GLOBAL`; system config (and so Git Credential Manager) was off.

| Case (simulated) | Result | Evidence |
| --- | --- | --- |
| Clone over HTTP with basic auth through a credential helper | passed | server log: 401 then 200 authenticated; clone HEAD = server HEAD; remote URL kept |
| Push and fetch over the same server | passed | server receives `git-receive-pack` / `git-upload-pack` authenticated; refs equal |
| No credentials available | passed | error "fatal: could not read Username for 'http://127.0.0.1:…': terminal prompts disabled" after 6 s, no hang, refs unchanged |
| Credential helper that hangs (stands in for a pending sign-in) | passed | status "Waiting for sign-in…" after 2 s, Cancel ends it in 6 s, helper killed, no authenticated request afterwards, refs unchanged |
| Repository settings "Check connection" (local remote) | passed | "Connection succeeded" |
| SSH with a local sshd | untested | no sshd could be run without touching the user's keys, agent or `known_hosts` |

### Real authentication: untested (not attempted, by instruction)

| Mode | Status |
| --- | --- |
| Real HTTPS remotes | untested |
| Real SSH (OpenSSH key file, agent, security key) | untested |
| Git Credential Manager sign-in and GitHub accounts | untested |
| Plink with Pageant | untested |
| YubiKey | untested |

## Defects

Severity: blocks use / wrong result / cosmetic. Repository commands below use `tools/qa/windows/New-QaRepos.ps1
-Root <work>\repos -GitConfig <work>\gitconfig -Shape <shape>`; Git commands run with that private configuration.

**D1. The title-bar Close button closes the window at once during a Git write; the write keeps running detached.**
Wrong result. Reproduced 3 of 3 (push twice, commit once); WM_CLOSE (Alt+F4/taskbar path) behaves correctly 1 of 1.
- Steps: `-Shape twin`; in `twinA\work`: `git config remote.origin.receivepack "sleep 15 && git-receive-pack"`, make a
  commit; open the app on it; Ctrl+Shift+P; while the status row shows the push, click the title-bar Close (×).
- Commit variant: `.git/hooks/pre-commit` = `sleep 12`, stage a file, type a message, Ctrl+Enter, click ×.
- What happens: the process exits within 1–2 s; the `git push` / `git commit` child keeps running and lands about 12 s
  later (remote `main` moved, `git log` shows the commit). Any failure of that write would never be shown.
- Expected: `Workspace/Header/CloseGuard.cs` ("Work that must finish (commit, … push …) finishes first, with the status
  row saying the window closes afterwards") — which is what WM_CLOSE gives: "Committing… · closing when done", then close.
- Likely cause: the caption button calls `window.Close()` (`Platform/WindowChromeAdapter.cs`), a programmatic close, and
  `MainWindow.OnClosing` skips the guard when `e.IsProgrammatic`.
- Evidence: `s08` host log and the per-second remote polling in the run log, `s09`, `s10`, `s11/wmclose-closing-when-done.png`.

**D2. History commit rows and changed-file rows have type names as accessible names.** Wrong result (screen readers).
Every session, every repository. UIA names "GitWorktreeClient.Workspace.Workflow.CommitItem" (72 instances in one
walk) and "GitWorktreeClient.Workspace.Workflow.FileItem"; the Changes rows by contrast read e.g. "app.txt in src,
Modified". Steps: open any repository, Ctrl+2, inspect the commit list with any UIA client. Evidence: `s21/a11y-history.jsonl`.

**D3. README promises discard, the app has no discard.** Wrong result (documentation). README "Use it" step 3: "stage,
unstage and discard from the row buttons, the context menu or the keyboard". No discard command is registered
(`Workspace/Commands`), the row has only Stage/Unstage, the context menu offers Stage/Unstage, Reveal, Open with the
default app, Copy path. R32 had no discard either, so the README is the part that is wrong. Evidence: `s06/04-context-menu-0.png`.

**D4. "No newline at end of file" is never shown; a CRLF line that loses its line ending is labelled "CRLF → LF".**
Wrong result (minor). Reproduced 2 of 2.
- Steps: in a repository with `core.autocrlf=false` commit `eol/crlf-to-nonl.txt` = `keep\r\nlast\r\n`, then write
  `keep\r\nlast` (no final line ending); select the file.
- What happens: line 2 marked changed on both sides with "CRLF → LF"; no note anywhere. For a file without a final newline
  on both sides nothing marks it either.
- Git: `-last` / `+last` / `\ No newline at end of file`. PARITY §8 lists the "No newline at end of file" note.
- Evidence: `s17/diff-03.png`, `s17/diff-08.png`, `s05`/`s06` (`app.txt` line 60).

**D5. After a worktree switch the worktree and branch chips shrink to 93 DIP and stay narrow.** Cosmetic. 2 of 2
sessions. Steps: `-Shape worktrees`; open `wt-feature` (chips "wt-feature" and "feature" in full); Ctrl+Shift+T, choose
`main`, then `wt-feature` again. Both chips stay 140 px wide at 150 % and read "w…e" / "fe…e" while about 500 px of the
title is empty. DESIGN: "When the title is too narrow for both names, the longer … narrows first". Evidence:
`s13/chips-feature-after-switch.png`, `s12/lock-dialog-0.png`.

**D6. A failed command's error summary is Git's first informational line, not the error.** Cosmetic. 2 of 2. Steps:
worktree flyout → New worktree…, Branch `qa-wt2`, Folder `<work>\repos\worktrees\bad:name`, Create worktree. Status
row and dialog headline: "Preparing worktree (new branch 'qa-wt2')"; the `fatal: could not create leading directories …
Invalid argument` line appears only under Details → Show details. Expected: the `fatal:` line as the summary.
Evidence: `s13/bad-folder-error.png`, `s13/error-details.png`.

**D7. Conflicted files show "No textual changes".** Wrong result. Reproduced 2 of 2 sessions, all three kinds.
- Steps: `-Shape conflicts` (a merge stopped with UU `both.txt`, UD `deleted.txt`, AA `added.txt`); open it; select each row.
- What happens: the comparison says "No textual changes" for all three; rows say only "Conflict".
- Git: `git diff -- both.txt` shows the combined diff with `<<<<<<< HEAD`, `=======`, `>>>>>>> theirs`; `git diff HEAD`
  shows the markers as added lines; the working files contain the markers.
- Evidence: `s16/conflict-*.png`, `s26/conflict-*.png`.

**D8. The Changes and History tabs' tooltips say "Open a repository first" while a repository is open.** Cosmetic. Every
session (UIA HelpText of `ChangesTab` and `HistoryTab`; the popup could not be displayed, see Methods).

**D9. A bare repository's Changes tab is reachable and shows a commit composer.** Cosmetic. 2 of 2 (Ctrl+1 and a click
on the tab). Steps: `-Shape bare`, add `repo.git`; it opens on History (correct); press Ctrl+1. Changes shows "No changes
in this checkout", the message box and a disabled Commit. PARITY §1: the Changes tab is disabled for bare repositories.
Evidence: `s16/bare-changes-tab.png`.

**D10. Settings' "Default commit identity" is blank on the first opening.** Cosmetic. 2 of 2 sessions; the second
opening shows "Automatic (Git) · Git's own configuration decides". Steps: fresh settings file, open a repository, Ctrl+,.
Evidence: `s20/settings.png`, `s21/settings-identity-blank.png` (second opening).

**D11. Access-key underscores in accessible names; duplicated "current".** Cosmetic (screen readers). UIA names
"E_dit identities…", "_Add…", "_Edit…", "_Remove…", "Chec_k connection"; `AccessKey` is empty. Branch flyout row
"main, Current, current". Evidence: `s20/identities.jsonl`, `s20/repo-settings.jsonl`, `s13` run log.

**D12. A new repository alias shows in the repository list but not in the chip and window title until restart.**
Cosmetic. 2 of 2. Steps: Ctrl+Shift+R → "Repository settings work" → Alias "QA Basic алиас" → Save → F5: the flyout row
shows the alias, the chip and title still say "work"; after a restart both show the alias. The dialog says "The name
shown in the repository list and the title". Evidence: `s21/alias-not-live.png`.

**D13. "Fetch from every remote" fetches only the branch's remote.** Wrong result (minor). 2 of 2. Steps: a clone with
`origin` and a second remote `slow` (both on the simulated server, the second one's log is separate); Ctrl+Shift+F.
`origin` is fetched; the second server receives no request; "Fetch completed". The app runs `git fetch --progress
--atomic` (Core `GitRepository.Operations.cs`), which fetches the default remote only; `git fetch --all` would contact
both. The command's description and tooltip say "Fetch from every remote". Evidence: `auth/server-slow.log` in the work folder.

### Oddities (not counted as defects)

- The undo dialog says "The message goes back to the commit message box", but an existing draft wins and the undone
  message is dropped (this rule is documented in PARITY §6; only the wording is misleading).
- "Waiting for sign-in…" also appears for a slow fetch from a local-folder remote, which cannot prompt (by design: it
  "says what is likely").
- Flyouts highlight the first row, not the current one, when they open.
- Enter on a destructive dialog closes it without a footer note (consistent with "never the default").

## Bench runs (B)

One run each, `Run-PrivateDesktop.ps1`, default renderer, `GWC_COMPOSITION=redirection`, private Git configuration;
traces in `bench/`. Functional checks only, not measurements.

| Scenario (in-app name) | Repository | Result | Outcome |
| --- | --- | --- | --- |
| `cold-launch` (smoke test) | smoke fixture | passed | usable, end exit 0 |
| `tabs` (`tab-switch`) | basic | passed | 12 actions, all `done` |
| `refresh` (`refresh-unchanged`) | basic | passed | F5 with the diff scrolled: `listsKept`, `selectionKept`, `documentKept`, `viewportKept` all true |
| `select-file` (`file-select`) | basic | passed | 4 actions done |
| `search` (`history-search`) | large fixture | passed | search by ID and by message done |
| `large-diff` (`history-large-diff`) | large fixture | passed | 60k-line select, scroll, thumb jump, long-line horizontal scroll, 5,000-file commit: 74 actions done |
| `refresh`, `select-file` | content repository | not counted | the driver's first step (`ColdFirstDiffAsync`) times out when the first file is binary: a bench-driver limitation, not an app defect |
| `worktree-switch` | worktrees | not run | the in-app driver does not know this scenario (the names in `tools/README.md` belong to the external `gwc-bench` runner) |

The large fixture's `.git` was again identical after the bench runs.

## Not tested, and why

- Real high-DPI display at 200 %; 2.0× exists in the headless renders only for the shell's main views.
- The default renderer's frames on a composed desktop (DirectComposition): every run used a private, uncomposed desktop
  with `GWC_COMPOSITION=redirection`; screenshots needed `GWC_RENDER=software`.
- Real pointer: title-bar drag move, snap-layout flyout, tooltip popups, hover-only states, Shift+wheel (Shift could not
  be held for a posted wheel message; the horizontal wheel was tested instead).
- Windows 10, SmartScreen, the R32 settings import on a real profile.
- Amend (not offered). Choosing a different Git executable or editor in Settings, Export patch, Show in terminal,
  Open folder/terminal launchers (would open windows outside the private desktop's control).
- Every real authentication mode (table above); SSH even simulated.
