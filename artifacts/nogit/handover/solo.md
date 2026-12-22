> **Windows machine only.** Paths, the slot script and its variables below do not exist on the Linux machine: see `START-HERE.md`.

# Handover: lane "solo" (nogit/main)

## State
- Worktree `D:\dev\sgd-wt\nogit-main`, branch `nogit/main`. HEAD and tree state: see the last section ("Final state"), filled in at the end.
- Merged into nogit/main: libgit2 1.9.8 security update (`f86070c5` via `730510ed`), `6b621e6a` from nogit/formats (`ab850dc3`).
- Not merged: nogit/speed and nogit/formats work after `6b621e6a`. They own SHA-256/reftable (formats) and the worktree writer/remove paths and speed cells (speed).

## Finished this round
| Item | Commit | Twin / test | Suites |
| --- | --- | --- | --- |
| realpath = on-disk case, no `\\?\` | `0c42f4e1` | `native_link_path` (UNC twin skips) | native_no_command_route 8 |
| Sparse index in patch read | `011bd161` | `a_sparse_index_is_read_like_git` in `native_comparison` | native_comparison 12, patch_equivalence 6 |
| Commit-graph reader (M1 step 2) | `1fb09746` | `native_commit_graph` + 4 unit tests | lib 330, history/sync_commits/unpushed/cherry_pick |
| Reopen measurement cells | `2f6e969f` | `native_reopen_cells` (ignored, measure only) | - |
| T8.1 step 1 (errors/paths out of process.rs, instance variables) | `e0a0d7d9` | `native_hook_environment` | lib 330, worktree_add 21 |
| T8.1 step 2 and the guard scripts/workflow job of step 3 (command-git feature gate) | `17b313e5` | stale test in `history_actions.rs` rewritten (objects moved away) | feature off: sgd_core lib check, sgd_app build + shell selfcheck 57 ok, binary string guard ok; feature on: sgd_core lib 330, history 5, hook_environment 1, sgd_app lib 273, sgd_workspace lib 383 ok after the test fix |

## Not done, in order
1. **T8.1 step 3**: commit the guard scripts (`tools/nogit/check-command-git-off.sh`, `check-binary-has-no-git-runner.sh`) and the `command-git-off` job in `.github/workflows/rust.yml` and the calls in `packaging/rust/linux-build.sh`, `packaging/build.ps1`. If step 2's commit already carries them, only the following remain: a tripwire job (Windows and macOS) and wiring `tools/nogit/linux/gate-linux.sh` into `rust.yml`. `actionlint` is not installed here: check the workflow with it.
2. **T8.2 gate refresh**: one area and one lane per `cargo-slot.ps1` call; `run-gate.ps1 -App target/dev-opt/simple-git-desktop.exe -Scenario selfcheck:<area> [-Lane absent|tripwire|seeded] -AllowChild simple-git-desktop.exe,cmd.exe,conhost.exe,sh.exe,bash.exe`; probe tools in `artifacts/nogit/proof/probe-tools`; `tools/nogit/known-gaps.json` is stale.
3. **M1 mwindow bounds** for the no-graph walk: a measured step, night window only.
4. **H2b**: switch the take-back to the writer's created-paths list after nogit/speed merges.
5. Item 10 (low): the `pull_random` fixture from `b3161ab`.
6. Phase 2 (delete the command routes): waits for G3 and for the lead reading `artifacts/nogit/design/T81-delete-cli.md` section 7.

## Open residuals
- Mapped and subst drives unverified for the realpath fix; UNC twin skipped (Git refuses `\\localhost\C$`, dubious ownership); symlink variant of the link twin untested (no privilege).
- `diff.orderFile` stays a named refusal.
- Packed blobs above 256 MiB still declined by the large-read cap.
- `IndexEntry` ids are 20 bytes; the commit-graph reader reads the hash-version byte. SHA-256/reftable belong to nogit/formats.
- 8aee829's rewrite-panic test proves nothing; only 5b9a398's discriminates.
- "vs BUILD004" cells use Git's commands as the proxy.

## Commands
- Every cargo call: `pwsh -NoProfile -File C:/dev/simple-git-desktop/artifacts/nogit/cargo-slot.ps1 cargo <args> --profile dev-opt --locked` (one at a time; leave `CARGO_TARGET_DIR` unset; the slot log is `D:\dev\sgd-wt\.build-slots\log.txt`; calls queue behind other lanes).
- Env: `SIMPLE_GIT_DESKTOP_TEST_GIT=D:/dev/sgd-wt/tools/mingit-2.56.1/cmd/git.exe`.
- Functional filter suffix: `-- --skip speed --skip timing --skip perf --skip bench --skip flush_to_disk` (test names must not contain those words).
- Never set `SGD_MEASURE`; measurements run only through the night runner (19:00-06:45).
- Privacy scan before a commit: `git diff | grep "^+" | grep -ciE "<owner name patterns from lane-rules>"` must print 0.
- With the feature on for tests: dev-dependencies enable `sgd_core/command-git`; `cargo build`/`run -p sgd_app` leave it off.

## Files in %TEMP% for the night runner
- `%TEMP%\s3\reopen-new.exe` built at `ab850dc3` (README-reopen.txt), `reopen-old.exe` at `c4caeeb^`.
- `%TEMP%\s3\runner.sh` (approved, not started by me), other exes (`s4-timers`, `s6-timers`, `ref*`, `par*`, `w2-*`, `sw-w`, `b72-sw`, `lib-swap`, `new-timers`) belong to earlier measurements/speed-opus.
- `solo-wip/t81-step1.patch` under artifacts/nogit is a redundant backup.

## Final state
- HEAD `17b313e5` on `nogit/main`, worktree clean, no WIP branch needed. No process of mine is running and no slot lock is held.
- Step 3 is committed except: the Windows/macOS tripwire job and `tools/nogit/linux/gate-linux.sh` wiring in `rust.yml`, and an `actionlint` check of the new job (not installed here).
- Tests run: those listed in the table. Still owed (tonight, one suite at a time, feature on): the remaining `sgd_core` integration suites, `sgd_workspace` integration tests, `cargo build -p sgd_app` guard re-run at HEAD, then `--selfcheck --area all`.
