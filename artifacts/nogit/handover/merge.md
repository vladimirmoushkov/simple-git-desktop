# Merge lane handover (S6: a merge that opens only changed folders)

Written 2026-12-22 for an agent that has only this repository and the handover notes. All paths are relative to the
repository root. All results below are from Windows; nothing in this lane has run on Linux or macOS yet.

## Goal

The built-in merge engine must be no slower than Git: engine time / `git merge-tree` time <= 1.00, on the median of
interleaved runs on a quiet machine. Before S6, at 10,000 files: 99 ms for Git against 122 ms for the engine with 1,000
files changed per side, and 53 against 75 ms with 5,000. The cost was libgit2 reading every folder: a tree diff for each
side, a merge of the full trees, and checks that walked every tree.

Results must stay equal to Git's. A case the engine cannot answer like Git is refused by name.

## Branch and commits

Branch `nogit/merge-walk`, from `aa15bea1`. The tree is clean.

| Commit | What |
| --- | --- |
| `59397cf7` | Phase 1, finished: a side's changes are listed by opening only the folders whose tree ids differ (`changed_walk`); the case and submodule checks use those folders. |
| `4ab61b76` | Phase 2, `WIP:`. The code is complete, its checks are not: with one merge base and no rename to look for, the merge result is built from the opened folders. |

## What phase 2 does

`crates/sgd_core/src/native_write/merge_compute.rs`:
- `compute_inner` runs every refusal check first. Then, if the route is `Changed`, there is one base, `detect_renames` is
  false and `lifted` is empty, `FromChanges::merge` builds the result. If that returns nothing, libgit2's merge runs as
  before. Refusals are therefore the same on both routes.
- `Computed.index` is `None` on the new route and `Computed.from_changes` is true. `Computed.entries` can hold folder
  lines (mode 040000, stage 0): a tree taken whole. `Computed::files(repo)` expands them, for the tests' judges.
  `write_level` sorts a folder line as if its name ended in `/`, Git's tree order.
- `Route::{Changed, Whole}` and `compute_by(.., route)` let the twins run both routes.

`crates/sgd_core/src/native_write/integrate.rs`: `worked_tree` renders conflicts from the stage lines, not the index. It
still refuses a conflict whose name is not UTF-8.

`pick.rs` and `native_stash_apply.rs` needed no change.

**What still goes to libgit2's merge:**
1. several merge bases;
2. renames to look for (renames on, and a side with both an added and a deleted path), or a lifted rename;
3. in a folder both sides changed: a name that is a folder on one side and something else on another; a link or submodule
   changed on both sides; a file added on both sides with different content; a file to merge by content that
   `merge.default` or a merge attribute may set a driver for (`merged_as_text`); an entry with an old mode (`canonical`);
4. the switch `SIMPLE_GIT_DESKTOP_MERGE_ROUTE=whole`.

## Test evidence (against Git 2.56.1)

Phase 1 passed its twins, the merge, cherry-pick, stash, writes, pull and operations suites, clippy and rustfmt, except the
one older failure named under "Known failure".

Phase 2, on the product code of `4ab61b76`:

| Check | Result |
| --- | --- |
| `the_merge_built_from_the_changed_folders_is_libgit2s_and_gits`, 100 random histories | passed: 41 on the new route, 17 left to libgit2, 42 refused |
| `old_modes_and_empty_folders_are_kept_or_cleaned_as_git_does` | passed; four differences from Git on libgit2's route are pinned by name |
| `folders_are_kept_whole_from_the_same_number_of_paths_as_git` | passed: 1 to 5 paths cleaned, 6 to 14 kept, as Git |
| `a_driver_set_outside_the_commits_is_followed_as_before` | passed; its two assertions were swapped afterwards and it has not passed in the new order yet |
| The same four in a build with each one's piece of the merge broken | all four failed on a wrong result; the broken code is not in the commit |
| `native_merge_generated`, 100 rounds, picks and merges on | passed, no violation, the 80 count lines equal phase 1's |
| `cherry_pick` | 19 passed |
| clippy for `sgd_core`, rustfmt on the four Rust files | clean |

Stopped before the end:
- `native_merge_cases` as a whole: 8 tests had ended and passed when it was stopped. Before the path limit was added, all
  21 that ran had passed.
- `native_picks`: 5 passed, 1 failed (below), 1 had not ended. That last one is slow: the suite took 462 s in phase 1.

Not run on phase 2: the lib test of `merge_compute`; `native_stash_conflict_parity`, `stash`, `native_stash_round3`,
`native_stash_drop`, `native_stash_push`, `native_local_writes`, `native_pull`, `writes`, `operations`; more than 100
random cases; any timing.

**Known failure:** `native_picks a_remote_and_the_remote_rewrite_equal_gits`. It failed in phase 1 too, in the remote read,
not the merge: the read refuses over a `url.<base>.insteadOf` setting the test never sets. The core lane has it.

## Unfinished, file by file

- `crates/sgd_core/src/native_write/merge_compute.rs`, `integrate.rs`: nothing known to be missing. Checks owed as above.
- `crates/sgd_core/tests/native_merge_cases.rs`: the reordered driver test needs a pass. The speed test
  `merge_speed_against_git_merge_tree` prints the route now, and has not been run since.
- `CHANGELOG.md`: has a line on old modes and empty folders. It claims no speed gain; the owner wants none until it is
  measured.

## Next steps, in order

1. On Linux install `libssl-dev`, and set `SIMPLE_GIT_DESKTOP_TEST_GIT` to the full path of a Git 2.56.1. The rules for
   when a folder is opened were measured with that version; another version may differ. Use an empty file as
   `GIT_CONFIG_GLOBAL`, and `GIT_CONFIG_NOSYSTEM=1`.
2. `SKIP="--skip speed --skip timing --skip perf --skip bench --skip flush_to_disk"`, then:
   ```sh
   cargo test -p sgd_core --profile dev-opt --locked --test native_merge_cases -- $SKIP --nocapture
   cargo test -p sgd_core --profile dev-opt --locked --lib -- merge_compute $SKIP
   cargo test -p sgd_core --profile dev-opt --locked --no-fail-fast --test cherry_pick --test native_picks \
     --test native_stash_conflict_parity --test stash --test native_stash_round3 --test native_stash_drop \
     --test native_stash_push -- $SKIP
   cargo test -p sgd_core --profile dev-opt --locked --no-fail-fast --test native_local_writes --test native_pull \
     --test writes --test operations -- $SKIP
   cargo clippy -p sgd_core --all-targets --profile dev-opt --locked -- -D warnings
   ```
3. The larger random runs, when the machine is free for them:
   ```sh
   SGD_MERGE_CASES=2000 cargo test -p sgd_core --profile dev-opt --locked --test native_merge_cases -- \
     the_merge_built --nocapture
   SGD_GEN_ROUNDS=1000 SGD_GEN_PICK=1 SGD_GEN_MERGE=1 cargo test -p sgd_core --profile dev-opt --locked \
     --test native_merge_generated -- --nocapture
   ```
   100 rounds of the second took 20 minutes on a busy Windows machine. A failing case prints its number or seed
   (`SGD_GEN_SEED`).
4. When these pass, say so in a follow-up commit or in the merge commit. Do not rewrite `4ab61b76` once it is pushed.
5. The timing, in the owner's one benchmark period just before the release and not earlier. One build measures both
   routes:
   ```sh
   SGD_SPEED_CHANGED=1000,5000 SGD_SPEED_REPS=9 SGD_SPEED_IGNORECASE=true cargo test -p sgd_core --profile dev-opt \
     --locked --test native_merge_cases -- merge_speed_against_git_merge_tree --ignored --nocapture
   ```
   Run it again with `SIMPLE_GIT_DESKTOP_MERGE_ROUTE=whole` for the old route. Only after that may the changelog claim a
   gain.

## Decisions and traps

- **The switch stays in the committed code** (owner's decision), so both routes can be measured in one build.
  `SIMPLE_GIT_DESKTOP_MERGE_ROUTE=whole` is read once per process (`Route::configured`): setting it later does nothing.
  Tests use `compute_by` instead.
- **When Git opens a folder only one side changed** (measured with 2.56.1). Normally it takes the folder whole and unread, so
  old modes (100664) and empty folders stay. It opens and cleans the folders of a side that deleted a file the other side
  changed or deleted too, and those below a removed folder that got a new file. With renames on, it goes back to taking
  them whole when opening gives at least three times the paths; with `merge.renames=false` it never does. A folder changed
  alike on both sides is always opened. Code: `opens_its_folders`, `added_to_a_removed_folder`, `settle_opened_folders`.
- **Merge drivers.** libgit2's full merge follows `merge.default` and the working folder's uncommitted `.gitattributes`;
  `merge_file_from_index` called directly follows neither. Without `merged_as_text` the new route merged cleanly where Git
  reports a conflict.
- **The rename trap (phase 1).** libgit2 also takes a kind change (file to link, for example) as a rename source or target,
  so the rename search may be skipped only when there is no such change either.
- **The case rule (phase 1).** With `core.ignorecase` on, two names that differ only in capitals stop a merge only when one
  is a changed path or a folder holding one. With several merge bases the older, stricter rule stays.
- **The "taken" thresholds** in the first twin come from the first run's counts less a margin (new route taken: 41 seen, 35
  required, per 100). If one fails, find out why the route is taken less often; do not lower it to pass.
- Test names must not contain the skip words (speed, timing, perf, bench, flush_to_disk), or they never run.
- libgit2 refuses `.git` or `..` parts in any tree; the new route does not read untouched folders. The working-folder
  writer still refuses them before writing anything
  (`a_name_git_never_writes_in_a_folder_taken_whole_is_refused_before_anything_is_written`).

## Known differences from Git, all older than phase 2

- Where a file became a folder and renames are looked for, libgit2 merges and cleans folders Git keeps. These are the four
  pinned cases.
- An old mode directly in a folder both sides changed sends the merge to libgit2, which rewrites old modes in every folder.
- `merge.default` or an uncommitted `.gitattributes` naming a custom driver: Git runs the driver (`merge.default` checked
  with 2.56.1); libgit2 falls back to a text merge without saying so. The libgit2 half is from reading its code: there is
  no test. A refusal by name would fit the engine's rule; that is for the lead to decide.

## What needs Windows

None of the functional checks above needs Windows. The timing does need a Windows run as well, because the speed rule
applies there too, with `SGD_SPEED_IGNORECASE=true` (the default there and on macOS).

## Notes to read

- `docs/RUST.md`, "Tests" and "Commands"; `AGENTS.md`, the rules for tests and for the user's data.
- The module comment at the top of `crates/sgd_core/src/native_write/merge_compute.rs`.
- `artifacts/nogit/design/S6-submodule-check.md`, the design note, if it was published with these notes. The drafts beside
  it (`S6-phase1-draft.patch`, `S6-phase2-draft.py`) are out of date: the commits replace them.
