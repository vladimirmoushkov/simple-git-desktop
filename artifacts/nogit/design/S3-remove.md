# S3 worktree remove: design note (no code changed)

Source read: `native_write/path_removal.rs`, `native_worktree_remove.rs` (`plan_leftovers`, the call at ~489),
`tests/native_worktree_remove_speed.rs`, last night's `perf/night-1219/s3-wtremove-phases.log`.
Fact from the log: `worktree-remove:ignored-gone` = 13.5 s for 20,000 ignored files (0.67 ms a file). Everything else
in the removal is under 0.4 s.

## (a) What `plan.ignored` lists
`plan_leftovers` walks level by level. An ignored **folder** that holds no tracked file goes into `plan.ignored` as
that one folder (`IgnoreAnswer::Ignored => plan.ignored.push(path)`); it is walked into only if it holds a tracked file
(`holding`). The speed fixture has `ign/` ignored as a folder, so `plan.ignored == ["ign"]`: one path, not 20,000.
So the cost is not a long list; it is inside `delete_folder`, which empties the folder entry by entry. (Files ignored one
by one, as `*.log`, are listed one by one, and each then costs a full `remove_one`: verified_folder, spelled_exactly,
delete, last look. That case is slower still per file, but it is not S3's fixture.)

## (b) What happens per entry inside an ignored folder
`delete_folder` lists names only (`entry.file_name()`, the type is thrown away), then for each name `delete_entry`:
1. `failpoint(...)` (free);
2. `parent.unchanged()` = `fs::canonicalize(parent)` (opens a handle, GetFinalPathName) **and** `anchor.holds()` =
   `lock_owner::file_identity(workdir)` (opens the working folder again);
3. `symlink_metadata(entry)` (a third path lookup);
4. `remove_file` (or the link/folder branch).
Per file: two handle-opening calls on the same two folders, one lstat the listing already had, one delete. A plain delete
or `git clean` costs 0.10-0.13 ms; ours 0.67 ms. The two handle opens are the bulk (the rest of the gap is the lstat
and the `wide()` path building). `delete_folder` also canonicalizes each sub-folder and checks
`canonical.parent() == parent.canonical`.

## (c) What can be done once per folder
- The **entry type** comes from the listing: `DirEntry::file_type()` on Windows is free (it is in the find-data), on
  Unix it is `d_type` (free on the common file systems, an lstat otherwise). Kill step 3: a file is deleted straight
  away, a link is removed as a link (`FILE_ATTRIBUTE_REPARSE_POINT` is in the listing too), a folder is recursed into.
- `parent.unchanged()` once **per folder**, not per entry: before the listing, and again right before the folder's own
  `remove_dir` (that last check already exists). The root identity check likewise once per folder.
- Order that keeps the guarantee (to verify, see below): hold a handle on the folder while it is emptied.
  On Windows open it with share mode read|write but **not delete** (`FILE_FLAG_BACKUP_SEMANTICS`,
  `FILE_FLAG_OPEN_REPARSE_POINT`): while that handle is open the folder cannot be renamed, removed or replaced, so it
  cannot be swapped for a junction at all; the identity of the handle (final path, and that it is not a reparse point)
  is checked once at open. Files inside are deleted by their name under it, so the per-entry canonicalize protects
  against nothing the handle does not already prevent. I have NOT yet shown that Windows refuses the swap while such a
  handle is open: the first step of an implementation is a test of exactly that (rename and `mklink /J` over the
  folder while the handle is held, expect failure). If it does not hold, fall back to checking every N entries and
  accept the bound "at most N-1 entries deleted through a swapped folder", which is NOT equivalent to today and needs
  your decision.
- On Unix there is no such handle in std; keep `unchanged()` per entry there (the cost is a cheap `stat` pair, not
  a handle open), or open the directory and use `openat`-style deletes via `rustix`/`libc` if you want parity.

## What each check protects, and where it goes
| Check | Protects against | Once-per-folder form |
| --- | --- | --- |
| `canonicalize(parent)` equals the recorded one | a folder at any level swapped for a junction/link after it was checked, mid-delete | one check before the listing, one before `remove_dir`, plus the held handle on Windows |
| `anchor.holds()` (root's file id) | the working folder moved away and another folder renamed into its name | once per top-level path and once per folder |
| `symlink_metadata(entry)` | an entry that is a link being treated as a file/folder and followed | the listing's type (the same bits, taken at listing time) |
| `spelled_exactly` / `alias_problem` | deleting by a short name, a `.git` spelling | unchanged: still per path part, from the listing already taken |
| last look in `remove_one` ("gone is what a look finds") | a delete that said Ok but left something | unchanged, only for the top path |
| notices cap (8 a path) | a thousand held files as a thousand sentences | unchanged |

## Twins that must keep their bytes
`tests/native_local_writes/g2fix8_removal.rs` (all 12) and `h1_aliases.rs`, plus `native_worktree_remove.rs`
(59 tests) and the speed test's own assertions. Two are **not** safe under a once-per-folder check and need your call:
- `a_junction_swapped_in_at_each_step_deletes_nothing_outside` fires a failpoint named
  `remove-untracked:entry:<rel>` just before one named entry and swaps the folder for a junction there, expecting
  nothing outside to go. With the per-entry check gone, the failpoint position is only meaningful where a check still
  is (folder start / before `remove_dir`). With the held handle the swap itself fails; the test would have to assert
  that the swap is refused (Windows) instead of that the delete is refused.
- `a_folder_swapped_just_before_its_turn_is_removed_as_a_link` (swap of `build/deep` before its turn): the type
  from the listing says "folder", the swap makes it a junction; today the per-entry lstat catches it. Needs the
  recursion to re-check the child folder when it descends (one `symlink_metadata` per *folder*, not per file): I keep
  that, so this twin keeps its bytes.
The failpoint names stay as they are; I would add a failpoint at "folder entered" so the swap tests have a place.

## Expected gain, as a hypothesis to measure
Removing two handle opens and one lstat per file should take 0.67 ms toward the 0.10-0.13 ms of a plain delete.
Not measured; the phase split by timers inside `delete_entry` (canonicalize / identity / lstat / delete, summed) goes
first, at night through the slot, before any code changes.

## Approved and implemented (functional half), commit after ba75b07
- Pin test `path_removal::pin_tests::a_held_folder_pins_itself_and_every_folder_above_it` (Windows): holding the leaf
  without delete sharing makes rename and remove fail for the leaf, its parent and its grandparent, and a junction
  cannot be put in their place. Both (a) and (b) of the approval hold on this machine (passed), so no fallback.
- Every folder on the recursion stack is held; a folder that opens as a reparse point (or a file) is removed as a link,
  never entered; entry kinds come from the listing (`DirEntry::metadata`, free on Windows). Root identity is checked
  before each folder's listing and before each `remove_dir`. The pin is dropped just before `remove_dir` of the empty
  folder: a junction in that instant is removed as a link (RemoveDirectory never enters it).
- Unix keeps the per-entry check (`delete_folder_checked`). `std::fs::remove_dir_all` is race-free on both systems since
  Rust 1.58.1 (CVE-2022-21658) but stops at the first error without naming files and has no failpoints, which is why we
  keep our own walk.
- Twin change: `a_junction_swapped_in_at_each_step_deletes_nothing_outside` keeps its failpoints and its assertion
  that nothing outside is deleted; a refused swap now counts as a pass if the removal then finished (the outside
  files are checked in both outcomes).
