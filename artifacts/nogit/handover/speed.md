> **Windows machine only.** Paths, the slot script and its variables below do not exist on the Linux machine: see `START-HERE.md`.

# Handover: the speed lane (`nogit/speed`)

Written 2026-12-22 by the speed agent, for the agent that continues this lane without the old conversation.

## Where

- Worktree `D:\dev\sgd-wt\nogit-boundary`, branch **`nogit/speed`**, based on `202d98e`. HEAD **`0be225fe`**. The tree is
  clean (the unfinished work is in three patches next to this note, see "Not done").
- Nothing is pushed; the lead merges `nogit/speed`. Commits are one topic each, present tense, ending with the
  `Co-Authored-By` line the session gives.
- The merge code (`native_write/merge_compute.rs` and its callers `integrate.rs`, `pick.rs`, `native_stash_apply.rs`,
  the `native_merge_*` tests) belongs to the merge lane (`nogit/merge-walk`, `D:\dev\sgd-wt\nogit-merge`). Do not touch it.
- Design notes this lane implements (both in `C:\dev\simple-git-desktop\artifacts\nogit\design\`):
  - `S7S3-single.md`: the switch (S7) and the worktree removal (S3) at one and two writers. F1, F2, F4, L1, L2, H2b.
  - `speedup-native.md`: the watcher-driven incremental status in place of Git's fsmonitor and untracked cache.
    Section 5 holds the lead's decisions (2026-12-21), section 7 the twins T1-T7, section 8 the measurement plan.

## Commits since 202d98e (oldest first)

| Commit | Item | What |
|---|---|---|
| `fb1f447c` | measure | Speed tests: the switch and the worktree removal at 1, 2, 4 and 8 workers (`SGD_WRITERS`), and `native_write_costs.rs` (the cost of each call a file) |
| `1eb2373d` | measure | Speed tests: the removal's phases at a set number of workers, next to Git's own phases |
| `b1e9c28b` | H2b | Writer: a move names the files and folders it created itself (`Applied::created`, `created_folders`) |
| `6c6f4725` | L1 | Writer: two names that differ only in capitals end the same with any number of writers |
| `83d2fe38` | L2 | Removal: the pinned walk only on NTFS; other file systems get the per-entry checks |
| `2e6d9881` | F1, F2 | Switch: one open per replaced file for the proof's checks (F1), and the delete on the handle the writer looked with (F2). On by default |
| `ea74037f` | F4 | Removal: deletes by name below the held folder. **Off by default**, on with `SIMPLE_GIT_DESKTOP_S3_RELATIVE_DELETE=1` (experiment until tonight's cells decide) |
| `86e64e5f` | F4 | Removal: the relative delete declares `NtOpenFile` as the writer does |
| `73d21b46` | lint | Speed tests: the switch's median tests evenness with `is_multiple_of` |
| `07c8aa03` | lint | Lint: the writer's chunk loop, its interval check, an unused import and the fetch cases' type pass clippy |
| `dc1fb291` | network race | Tests: the address rewrite of the network tests is in the test home from the start; no test writes the shared global configuration while others read it |
| `bbbff85a` | T1 | Status: an incremental read that reads again only the paths a watch reports, with the full scan's answer (`native_incremental.rs`, `Git::status_since`; twin `native_status_random.rs`) |
| `4827d4e5` | rule files | Status: a top `.gitmodules`, sparse-checkout and `config.worktree` change reads the status in full; the random twin edits rule files |
| `db2496f5` | the drain | Watch: the working tree's changes go to a bounded journal (50,000 paths / 8 MiB), and a drain hands over what the system already queued |
| `6173de1c` | T3 | Tests: a change made just before a status is in it, through the real watch, its journal and the incremental read |
| `aa15bea1` | T3 | Tests: the end-to-end barrier test runs 1,000 rounds by default; the final gate sets `SGD_DRAIN_ROUNDS=10000` |
| `61c2e5cc` | the wiring | Refresh: the status reads again only what the watch saw change (`workspace_controller::read_status` → `status_since_or_refusal`) |
| `0be225fe` | settings | Repository settings: "Refresh from file changes", and "Turn off" for Git's own speed-ups (design decision 4) |

The settings commit in detail (so a reviewer knows where to look):
- `sgd_core`: `NativeRefreshState` (model.rs); `Git::read_native_refresh` and `turn_off_git_speed_ups` (speed_up.rs),
  which edits the config file's text with `native_write::config_text::unset_all`, a byte-for-byte port of Git's
  `git config --unset-all` (config.c's parser events, `maybe_remove_section`, the whitespace swallow before a cut, and
  the rule that Git writes a `\n` after a copied part that does not end in one). Twin
  `tests/native_turn_off_speed_ups.rs`: 20 config shapes against Git 2.56.1's `--unset`/`--unset-all`, files equal byte
  for byte.
- `sgd_workspace`: `AppSettings::refresh_from_file_changes_off` (JSON `RefreshFromFileChangesOff`, written only when not
  empty); `RepositoryPreferences::refreshes_from_file_changes` / `set_refresh_from_file_changes`; the dialog's
  checkbox, hint, the "Git's own file monitor is on" line and Turn off; `read_status` reads in full for a repository
  whose setting is off. Test `settings_shell::repository_settings_turn_off_refresh_from_file_changes_and_git_s_own_file_monitor`.
- `sgd_app`: the view (`repository_settings_view.rs`), view test
  `settings_views_tests::repository_settings_offer_refresh_from_file_changes_and_turn_off_for_git_s_own_monitor`
  (area `settings`), the render scene `speedup` / `repository-settings` on fixture `FixtureKind::GitSpeedUps`.
- `docs/DESIGN.md`, `CHANGELOG.md` (Added).

## Where it stopped (2026-12-22, about 09:30)

- Last commit `0be225fe` (the settings item). Checked on exactly that tree: the turn-off twin (20 shapes, byte for
  byte) and `config_text` unit tests pass; clippy on `sgd_core`, `sgd_workspace` and `sgd_app` (all targets,
  `-D warnings`) is clean; the app builds; the `speedup` renders (12, including
  `speedup-repository-settings-{light,dark}-{1270x810,1040x608}`) were written and looked at: checkbox, hint, the
  "Git's own file monitor is on" line and Turn off, nothing clipped at the minimum window.
- Checked on a tree that also held the watcher patch (now set aside; the settings code was the same): `sgd_workspace`
  lib 387 passed, `settings_shell` 15 passed (the new test included), `refresh_skip` 25 passed, `submodule_scan` 7
  passed; `sgd_app` view test `repository_settings_offer_refresh_from_file_changes_and_turn_off_for_git_s_own_monitor`
  passed.
- **The 09:05 `sgd_app` failure** was the watcher patch (item 1 below), not the settings item:
  `platform::file_watcher::tests::one_drain_hands_over_the_changes_of_every_folder` and
  `a_change_made_before_a_drain_has_reached_the_callback_when_it_returns` failed with the single-thread watcher. It is
  still open; the patch was taken out of the tree, so `0be225fe` has the old per-root watcher, whose tests passed at
  `db2496f5` and `61c2e5cc`.
- **Owed tonight (not run on `0be225fe`):** the full suites of `sgd_core`, `sgd_workspace` and `sgd_app` with the
  functional `--skip` list; the two `sgd_workspace` targets and the `sgd_app` view test above again on the exact commit;
  `simple-git-desktop --selfcheck --area settings` (the new view test is in that area); `--shots <dir> --area settings`
  for a look that nothing else in the dialog moved.

## Not done, in order, with the next step for each

1. **One watcher thread per checkout (decision 3).** Patch `handover/speed-watcher-thread.patch` (applies to this
   HEAD with `git apply`). It adds `FileWatcher::watch_all` (default: one watch each; `WatchGroup` drains all within one
   deadline), the Windows `imp::watch_all` (one thread, `WaitForMultipleObjects` on stop, drain and up to 62 read
   events), and `CheckoutWatch::start` using it. **It fails two tests**, so it was not committed:
   `platform::file_watcher::tests::one_drain_hands_over_the_changes_of_every_folder` (round 0: the drain returned with
   no paths at all) and the existing
   `a_change_made_before_a_drain_has_reached_the_callback_when_it_returns` (round 0: the file written before the drain
   is not among the paths). So the single thread delivers nothing by the time the drain returns. Next step: apply the
   patch, run `cargo test -p sgd_app --lib -- file_watcher` through the slot, and check in `imp::watch_all`/`run()` that
   each folder's first `ReadDirectoryChangesW` is issued before `watch_all` returns, that the drain loop tests the
   same event the overlapped read signals (manual-reset, reset before re-issue), and that `deliver` calls the folder's
   callback before the drain's answer is set. Also: the patch reports an error for every folder when the thread or
   its events cannot be made, where decision 3 says the fallback is today's per-root watches; either fall back in
   `CheckoutWatch::start` (call `watch` per root, mark the checkout "full scan always") or get the lead's OK for the
   deviation.
2. **T4, T5, T6** (section 7). Patch `handover/speed-twins-t4-t6.patch`: `crates/sgd_core/tests/native_write/incremental_twins.rs`
   (registered in `native_write/mod.rs`, target `native_write_safety`) and one test appended to
   `crates/sgd_workspace/tests/refresh_skip.rs`. Compiled and partly run: the `refresh_skip` T4 test
   (`lost_events_and_a_flood_of_events_end_in_a_full_read`) **passed**; the three `incremental_twins` tests have **not
   run yet** (cargo stopped at another failure). Next step: apply, run
   `cargo test -p sgd_core --test native_write_safety -- incremental_twins` through the slot; T6 needs Git 2.56.1's
   fsmonitor daemon (the test stops with "GAP" where this Git has none). It does not need the watcher patch.
3. **T7** (SHA-256 and reftable): T1 (`native_status_random.rs`) and T5 on `--object-format=sha256` and
   `--ref-format=reftable` repositories, once the formats lane has merged. Next step: ask the lead whether it has;
   then parametrize the two twins by format.
4. **The fsmonitor daemon at worktree removal (decision 5).** Not started. Speak the daemon's IPC "quit" (a named pipe
   on Windows; its name and the message format are in Git's sources, not yet checked), wait at most 2 s, else refuse
   with Git's advice and change nothing. Twin: start Git 2.56.1's daemon in a disposable worktree (`git fsmonitor--daemon
   start`), remove the worktree with ours, assert no daemon process is left. Next step: read Git's
   `compat/simple-ipc/ipc-win32.c` and `builtin/fsmonitor--daemon.c` (`do_as_client__send_stop`) for the exact wire
   format (pkt-line) before writing it.
5. **macOS and Linux cookies** (section 3.4). Not started. Linux keeps full scans this round (decision 1), so this is
   macOS's FSEvents cookie: `sgd-cookie-<pid>-<n>` made in the Git directory, removed when its event arrives, all roots
   in one `notify` watcher, cookie names ignored by the journal. Next step: `crates/sgd_app/src/platform/notify_watcher.rs`
   gets `drain` by cookie; the T3 test (`a_change_made_just_before_a_status_is_in_it`) runs on the Mac CI job.
   Also owed (decision 1): the **Linux cell**, an `#[ignore]` test of our full scan against `git status` with
   `core.untrackedCache=true`, for CI or the final gate.
6. **Section 8 measurement.** Patch `handover/speed-status-measure.patch`: `crates/sgd_core/tests/native_status_since_speed.rs`,
   an `#[ignore]` test `status_since_is_not_slower_than_git_with_its_speed_ups` with the section's fixture (100,000
   files, 20,000 ignored, 2 submodules of 2,000), the 7 cases, interleaved turns, the 40 GB floor, private bytes before
   and after the first scan. **Never compiled.** Next step: apply, build it with `cargo test -p sgd_core --profile
   dev-opt --locked --test native_status_since_speed --no-run` before 19:00, copy the exe to `%TEMP%\sgd-speed\status.exe`,
   add a cell to the night runner (`SGD_SPEED_REPS=9 ... --ignored --nocapture --exact
   status_since_is_not_slower_than_git_with_its_speed_ups`). Check its first run with a small `SGD_STATUS_FILES=2000`
   in the day (that is a functional run, not a measurement: no conclusion from its times).
7. **F3** (S7S3-single.md: relative opens below a held folder for the switch's writer). Decide from tonight's
   `costs-a` cell: compare the `EVIDENCE|cost write-git-rel` median with `write-git` (and `write-hdel-rel` with
   `write-hdel`). If `-rel` is clearly cheaper per file (more than the run's spread, say 10 %), implement F3 as the note
   describes (each worker holds its chunk's parent folder without delete sharing and uses `NtCreateFile` with
   `RootDirectory`, asking `FILE_READ_ATTRIBUTES` explicitly; the 16-file folder look becomes the pin). If not, F3 is
   dropped and the note says so.
8. **Reading tonight's cells** (night 2026-12-22/23, `artifacts/nogit/perf/night-1222/runner.sh` sourcing
   `%TEMP%\sgd-speed\cells-1222.sh`). The logs are `<cell>.log` and, when the slot's start line showed CPU <= 25 %,
   `<cell>.valid.log`, in the runner's folder (`artifacts\nogit\perf\night-1222\`; if the copy in `%TEMP%\sgd-speed`
   ran instead, there). Use only `.valid.log` files. Each speed test prints `EVIDENCE|...` lines with medians and ratios
   ours/Git.
   - `sw12-before` / `sw12-after` (S7, 6,000 files, 10 / 1,000 / 6,000 changed, 1 and 2 writers): F1+F2's effect. Target
     ratio <= 1.00 in every column at 1 and 2 writers (night-1221 had 1.81 / 1.50 at 1 writer, 1.02 / 1.09 at 2).
   - `rm1-before` / `rm1-after` / `rm1-after-f4` (S3 at 1 worker, 1,000 files + 20,000 ignored).
   - `rmd-before` / `rmd-after` / `rmd-after-f4` (S3 at the default worker count; today 0.75 / 0.73, must not get worse).
   - `sw48-before` / `sw48-after` (S7 at 4 and 8 writers; must stay at or under night-1221's 0.50-0.60).
   - `sw12-b72` (the build before W2, 1 and 2 writers; context only).
   - `costs-a` (per-call costs; decides F3 above and backs F4).
   - **F4 keep or drop:** keep it (turn it on by default and remove the `SIMPLE_GIT_DESKTOP_S3_RELATIVE_DELETE` switch)
     only if both `rm1-after-f4` and `rmd-after-f4` have a lower median ratio than `rm1-after` and `rmd-after`, and
     `costs-a` shows `delete-rel` cheaper than `delete-std`. Otherwise drop it: remove the relative-delete path from
     `ea74037f` and `86e64e5f` (keep L2) in one commit "Removal: drop the relative delete experiment".
   - If F1+F2 leave S7 above 1.00 at 1 writer, the next candidates are F3 and then decision D1 (write in place) in
     S7S3-single.md, which needs the lead.

## Caveats

- **The drain's soundness.** It rests on NTFS queuing a change notification inside the operation (a name change
  during the create or rename, a data change at the handle's cleanup) and on one thread servicing the read: a change
  made before the drain request either completed the pending read (its event is set) or, while no read was pending,
  sits in the directory handle's kernel buffer and completes the re-issued read at once. The committed code drains only
  the working tree's watch (each root has its own thread; only the working tree feeds the journal), which keeps that
  argument whole. The single-thread change (item 1) is what makes it hold across roots; until then a change under the
  Git directory reaches the refresh through its own trigger, not the journal. A buffer overflow (`None` event) or a
  drain that takes over 500 ms makes the next status a full scan.
- **Files kept open.** A data write raises its notification at the writing handle's cleanup. A program that writes
  and keeps its write handle open (a log, a database) may not have raised the change when the status runs; the change
  shows at the next event for that file. Git's own fsmonitor reads the same notifications and has the same window. T1
  covers a file written and then held open for reading by another program (sharing everything, as editors do), which
  is exact; a write through a handle still open is not tested. If it matters, the next step is a T1 step that writes
  through a handle it keeps open, and, if the status misses it, a rule that files with an open writer are re-read
  (no cheap way to know that on Windows) or documenting it next to Git's behaviour.
- **libgit2 config unsets leave an empty section header** (`[core]` with nothing under it) where Git removes the
  section. The settings commit avoids libgit2 for this (`config_text::unset_all`); other native unsets (for example a
  branch's upstream) may have the same difference from Git. Worth a twin by whoever owns those writes.
- **libgit2 `find_similar`** takes kind changes as rename sources and targets (`is_rename_source` /
  `is_rename_target` in `diff_tform.c`); passed to the merge lane with S6.

## Executables in `%TEMP%\sgd-speed` (tonight's cells use them; nothing is built at night)

| File | Built from | Used by cells |
|---|---|---|
| `before-sw.exe`, `before-rm.exe` | `fb1f447c` (202d98e + the writer-count override; W2 in it) | `sw12-before`, `sw48-before`, `rm1-before`, `rmd-before` |
| `after-sw.exe`, `after-rm.exe` | `dc1fb291` (F1, F2 on; F4 off unless its variable is set; lint) | `sw12-after`, `sw48-after`, `rm1-after`, `rm1-after-f4`, `rmd-after`, `rmd-after-f4` |
| `costs.exe` | the tree committed as `fb1f447c` (`native_write_costs.rs`) | `costs-a` |
| `phases-rm.exe` | the tree committed as `1eb2373d` | none tonight |
| `%TEMP%\s3\b72-sw.exe` | `b72e024` (before W2) | `sw12-b72` |

`README.txt` there says the same. `runner.pid` / `runner2.pid` there belong to earlier nights' runners; stop a runner
only by its own PID, and only one you started.

## Commands

Everything goes through the build slot, from the worktree, with `CARGO_TARGET_DIR` unset (the slot uses the
worktree's own `target`):

```sh
cd D:/dev/sgd-wt/nogit-boundary && SIMPLE_GIT_DESKTOP_TEST_GIT='D:/dev/sgd-wt/tools/mingit-2.56.1/cmd/git.exe' \
  pwsh -NoProfile -File C:/dev/simple-git-desktop/artifacts/nogit/cargo-slot.ps1 \
  cargo test -p <crate> --profile dev-opt --locked [--lib | --test <name>] -- <filter> \
  --skip speed --skip timing --skip perf --skip bench --skip flush_to_disk
```

- Functional runs only in work hours (06:45-19:00); measurements (`SGD_MEASURE=1`) only 19:00-06:45, valid only if the
  slot log's "start MEASURE" line (`D:\dev\sgd-wt\.build-slots\log.txt`) shows CPU <= 25 %. The `--skip` words match
  test names: keep "speed", "timing", "perf" and "bench" out of the names of functional tests.
- Run in the background, never wrapped in `timeout`, and never two runs of the same test binary at once.
- Clippy: `cargo clippy -p sgd_core -p sgd_workspace -p sgd_app --profile dev-opt --locked --all-targets -- -D warnings`.
- Format check: `rustfmt --edition 2024 --check --config-path rustfmt.toml <file>` (format a whole file only if it was
  clean at its last commit).
- Renders: build `cargo build -p sgd_app --profile dev-opt --locked --bin simple-git-desktop`, then
  `target/dev-opt/simple-git-desktop.exe --shots <temp dir> --area speedup` (windows never shown; wait for it with
  `Start-Process -Wait -PassThru -NoNewWindow`, it is a GUI program). The settings item's renders are
  `speedup-repository-settings-<light|dark>-<w>x<h>.png`.
- A speed exe for the night: `cargo test -p sgd_core --profile dev-opt --locked --test <file> --no-run`, then copy the
  printed exe to `%TEMP%\sgd-speed\` and add its cell to `cells-1222.sh` (or the next night's file).
- Privacy: `grep -ciE "<owner's names and company>"` on every added file must be 0 (the lead has the word list), and
  on `git log -p 202d98e..` only `Author:` lines may hit. Fixtures use example.com and fictional names; disposable
  repositories only, under `%TEMP%\simplegit-*`.
