# Handover: the refresh lane (`nogit/speed`)

Written 2026-12-22 for the agent who continues this lane on Linux with only the repository and these notes. Paths are
relative to the repository. Times are from one day of work on Windows; nothing here was run on Linux or macOS.

## Goal

With the built-in engine, a refresh of the Changes view reads again only what the file watcher saw change, and gives the
same answer as a full read and as `git status` (Git 2.56.1 is the reference in the tests, never in the product). When the
watch cannot vouch for something, the status is read in full. The design is `speedup-native.md`; its section 5 holds the
decisions.

## Branch and commits

`nogit/speed`, not pushed by this lane. The commits of 2026-12-22, oldest first:

| Commit | What | State |
| --- | --- | --- |
| `84e45bea` | Tests T4, T5, T6 | tested |
| `9b16b364` | A changed path libgit2 cannot take leads to a full read | tested, accepted by the coordinator |
| `29caa892` | One Windows watcher thread per checkout; the watch counts from its first read | tested on Windows; clippy owed |
| `7c60b33c` (WIP) | The status measurement (`native_status_since_speed.rs`) | never compiled |

**Merge up to `29caa892`.** The WIP commit can break `cargo test -p sgd_core` and clippy until it has been compiled.

## Done, with the evidence

- **T4-T6** (`crates/sgd_core/tests/native_write/incremental_twins.rs`, and one test in
  `crates/sgd_workspace/tests/refresh_skip.rs`): all pass, and the engine needed no change. With the engine's rule for
  lost events disabled T4 fails; with its look at the index and HEAD disabled T5 fails. T5 passed in that second case as it
  was first written, so it now also throws an edit away (`git switch --discard-changes`).
- **Unusable path** (`crates/sgd_core/src/native.rs`, `collect_changes`): the new test panicked inside git2 0.21 before
  and passes now. The small trait `PathAdded` lets the call compile whether `StatusOptions::pathspec` answers the options
  (0.21) or a `Result` (0.22). git2 0.22 itself was not built. Once it is in, replace the trait by a plain `is_err()`
  check that returns `Ok(None)`.
- After that change `incremental_twins` (4) and `native_status_random` (1) passed.
- **The watcher** (`crates/sgd_app/src/platform/file_watcher.rs`, `crates/sgd_workspace/src/platform/file_watcher.rs`,
  `crates/sgd_workspace/src/workflow/checkout_watch.rs`):
  - Cause of the empty drain: the watch reported that it had begun before its thread had issued the first
    `ReadDirectoryChangesW`. Windows records changes only from that call on. The bug was already in the committed watcher
    (99 of 100 first changes lost in the new test), not in the single-thread patch.
  - Now the watch answers only after every folder's first read was issued. A folder whose first read fails is not
    watched, and the checkout is read in full.
  - `Watching::is_whole` is new: a checkout stops counting as watched once a folder cannot be followed any more.
  - Fallback (decision 3): if the one thread cannot start, a thread per folder, no drain, every status a full read.
  - A test holds the watcher thread at three points: before the first read, between two reads, after lost events. With
    the old order only the first one failed. Windows kept the changes of the other two in either order.
  - Passed on the committed text: the 7 `file_watcher` tests with `SGD_DRAIN_ROUNDS=100`; `sgd_workspace` lib 387,
    `refresh_skip` 15, `submodule_scan` 7.
- macOS and Linux, from reading the `notify` 8.2.2 sources only: their `watch` has no such gap at the start (FSEvents
  answers after `FSEventStreamStart` succeeded, inotify after every watch was added). Neither has a drain, so both read
  every status in full.

## Not done, file by file

- `crates/sgd_app/src/platform/file_watcher.rs`: clippy on the three crates (`-D warnings`) stopped at one finding
  here, a complex return type. It is replaced by two type aliases, and clippy was not run again.
- `crates/sgd_core/tests/native_status_since_speed.rs`: never compiled, never run.
- The full suites of `sgd_core`, `sgd_workspace` and `sgd_app` on this branch; `--selfcheck --area settings` and the
  settings renders for `0be225fe`.
- The deep runs `SGD_DRAIN_ROUNDS=10000` of the `file_watcher` tests on the new watcher (Windows).
- The file monitor daemon's "quit" (decision 5): only a draft note, `fsmonitor-quit.md`, waiting for the coordinator's
  approval. No code.
- T7 (SHA-256 and reftable), the macOS drain by cookie, the Linux measurement cell: not started.

## Next steps, in order

1. `cargo clippy -p sgd_core -p sgd_workspace -p sgd_app --profile dev-opt --locked --all-targets -- -D warnings`. On Linux
   this does not compile the Windows module `imp` or its tests: a Windows run (CI) is needed for those.
2. Compile the measurement: `cargo test -p sgd_core --profile dev-opt --locked --test native_status_since_speed --no-run`.
   Fix it, run it once with `SGD_STATUS_FILES=2000 SGD_SPEED_REPS=1 SGD_SPEED_MAX=1000` and `--ignored --nocapture`, and
   replace the WIP commit's state by a normal commit on top. No conclusion from those times: all measurements are in one
   period just before the release. Outside Windows the test does not check free space and reports 0 private bytes.
3. The full suites of the three crates on the merged tree; on Windows also the deep watcher runs.
4. When `fsmonitor-quit.md` is approved: confirm the wire format against a running daemon of Git 2.56.1, then write
   `crates/sgd_core/src/fsmonitor_ipc.rs`. The one call site is `native_worktree_remove::remove`, right after
   `step("worktree-remove:checked", false)`; ask the owner of that file.
5. T7: run `native_status_random` and T5 on `--object-format=sha256` and `--ref-format=reftable` repositories once the
   formats work is merged.
6. macOS: a drain by cookie file in `crates/sgd_app/src/platform/notify_watcher.rs` (design section 3.4), checked on the
   Mac CI job.
7. Linux: the cell of decision 1, our full read against `git status` with `core.untrackedCache=true` warmed.

## Decisions and traps

- Linux keeps full reads this round (decision 1). `WatchGroup`, the default of `FileWatcher::watch_all`, drains only when
  every watch in it can.
- The drain rests on one rule: a change made before the request either completed the pending read or sits in the folder
  handle's buffer and completes the next one. The first read has to be issued before anyone may rely on it.
- The first reads must be issued by the watcher thread itself: Windows cancels a thread's reads when that thread ends,
  and the thread that starts the watch ends at once.
- A file written through a handle that stays open reports its change only when the handle is closed. Not tested; Git's
  own file monitor uses the same notifications.
- Test names must not contain `speed`, `timing`, `perf`, `bench` or `flush_to_disk` unless they are measurements: the
  functional runs skip those words silently. T6 had one and was renamed.
- The watcher's test hooks (`Point`, `hold`, `REFUSED`) are in the test module of `file_watcher.rs` and compile only in
  tests.
- `incremental_twins` T6 needs a Git with the built-in file monitor daemon. It stops with "GAP" where Git has none, as
  Git on Linux may: that is not a pass.
- Set `SIMPLE_GIT_DESKTOP_TEST_GIT` to the full path of Git 2.56.1 for the tests.

## What needs Windows

- Everything in `imp` of `file_watcher.rs` and all 7 `file_watcher` tests (`#[cfg(all(test, windows))]`), the incremental
  route through the real watch, and the start gap's test.
- On Linux these still run: `incremental_twins` (T6 as said above), `native_status_random`, `refresh_skip` and
  `submodule_scan` (they use a fake watcher), and the platform-neutral code in `checkout_watch.rs`.

## Read first

- `speedup-native.md` (the design; sections 3.4, 5 and 7) and `fsmonitor-quit.md` (draft), in the design notes.
- `speed.md`, the earlier handover of this lane: the older commits, and the writer and removal experiments that now
  belong to the writer lane. Its items 1 and 2 are finished by the commits above.
- In the repository: `docs/RUST.md` and `docs/ARCHITECTURE.md` ("A refresh reads only what can have changed").
