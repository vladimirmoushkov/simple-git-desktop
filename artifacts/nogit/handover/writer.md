# Handover: the writer lane (`nogit/writer`)

Written 2026-12-22 for the agent that continues this lane on Linux with only the repository and these notes. Paths are
relative to the repository; design notes are named by file name (they belong to this handover, in `design/`).

## Goal

The engine's own working-tree writer must leave exactly what Git leaves, for every write that uses it, and in the end also
for a clone's checkout (S4), where libgit2's checkout still does the work. The lane also holds two paper items: F3 (writes
relative to the held folder) and M1 (memory of History's commit count).

Files of this lane: `worktree_writer.rs`, `path_removal.rs`, `worktree_guard.rs` in `crates/sgd_core/src/native_write/`,
`crates/sgd_core/src/network_clone_files.rs`, and their tests. Other files had other owners; ask before changing them.

## Branch and commits

`nogit/writer`, on top of `0be225fe` (the head of `nogit/speed`), oldest first:

| Commit | What | State |
| --- | --- | --- |
| `41768ad3` | Test: an exclusive create does not go through a dangling link or junction | passed (3 of 3 in `native_writer_inplace`) |
| `a3485ff2` | Switch: names that differ only in capitals end as Git leaves them | built; own tests passed, wider suites not run |
| `500907fd` | WIP: test of the same rule in a submodule | current version neither compiled nor run |

## The capitals fix (`a3485ff2`)

On a disk that ignores capitals, a branch may hold `C.TXT` and `c.txt`. Git writes in index order and removes what is in the
way, so the last name stays. We kept the first. `find_clashes` in `worktree_writer.rs` now plays the order through on the
names, makes folders with several spellings first, holds the losers back until everything else is written, and then asks
the disk by file identity (`Lost::is_real`) whether it has one thing under both names. If so, the loser stays out and is
named; if not, it is written. Nothing is deleted for a clash, and `core.ignorecase` is not consulted.

**Evidence, all on Windows (NTFS) with Git 2.56.1:**

- `native_local_writes`, module `l1_twins`: 3 of 4 tests failed before the fix (the fourth checks the user's own file and passed
  both times). After it, all 6 of the final set passed: 19 trees with 1 and 8 writers, repeated, comparing the files and their
  spelling, `status --porcelain=v2`, `ls-files -s --debug`, and the notices; a fast-forward by merge and by pull; untracked
  and edited files under a clashing name, and a link to a folder outside.
- Unit tests of `worktree_writer`: 20 of 20.
- Since that run the main twin was shortened (four turns instead of five, cleaning only when needed). It compiled and was not
  run again.

**Not run:** the rest of `native_local_writes`; `native_writer_inplace`, `native_junction`, `native_write_safety`,
`native_worktree_remove`, `native_worktree_add`, `native_pull`, `native_submodules`, `native_stash_conflict_parity` with the new
writer; clippy on this change; the full suites; anything on Linux or macOS; the cost of the extra look at each name on a
large branch.

## Unfinished, file by file

- `crates/sgd_core/tests/native_submodule_clash.rs`: compile and run it. Its first run failed on a wrong expectation: an
  update that leaves files out answers with an error text that says "The update is done, except for the files named above".
  The comparison with Git's files comes after that point and has never been reached.
- `crates/sgd_core/src/native_write/worktree_writer.rs`: on Windows every link gets size 0 in the index, where Git records the
  length of its target. Git then reads the link again at each status; the answer is right. Found by the twins, older than
  the fix, not changed. The twins skip the size of links for this reason.
- `crates/sgd_core/src/native_write/worktree_guard.rs`: the proof compares spellings by ASCII letters only. After switching to a
  branch with `Ö/x` and `ö/y`, the way back is refused by name, where Git goes. Not changed.

## Next steps, in order

1. Run the suites listed under "Not run", then clippy. Fix what they find before anything else.
2. Finish `native_submodule_clash.rs` and replace the WIP commit's claim with a real result.
3. Get decisions on the findings below that are not in this lane's files.
4. **The capitals gap** (`S4-writer.md`, section 13): one of the two names is already on the disk. Git switches, we refuse by name
   and change nothing. **Not to be built before the coordinator decides.**
5. **S4, the clone's checkout through our writer.** Approved for coding, not started. It waits until `nogit/speed` is in
   `nogit/main` and that is merged into this branch; on 2026-12-22 it was not. Conditions:
   - today's route stays selectable in the same build by an environment variable that is read once, so that the final
     benchmarks can compare both; section 9 of the note may still say no;
   - a file that can't be written is an error without an index, naming the files;
   - today's route stays for names that aren't UTF-8;
   - a clone's clash winners follow Git's *clone*, which differs from its switch in one row: a folder's file (`D/x`) beats a
     link (`d`). `find_clashes` gives the switch's answer, so S4 needs that exception;
   - the index lock's owner claim (`SwitchOwner`) goes in the same commit as the switch-over;
   - the `protectNTFS=false` and the composed/decomposed letter differences go into `docs/ARCHITECTURE.md`.
6. **The M1 count bound** (`M1-memory.md`, section 6.5). Without a commit-graph the count of a million commits peaks at about 1 GB.
   Two ways are described: stop at 100,000 commits and show no total, or an exact count with a walk of our own. I recommend the
   second. **It waits for a decision.** The code is `try_count_commits` in `crates/sgd_core/src/native.rs`, not this lane's file.
   All numbers in 6.5 are estimates.
7. F3 (`S7S3-single.md`, section 8) is on paper only and not to be built now. F4 stays off by default.

## Findings outside this lane's files (reported, not changed)

- `crates/sgd_core/src/native_write/integrate.rs` drops the writer's notices, so a fast-forward by merge leaves files out
  without a word. Pull does name them.
- `crates/sgd_core/src/native_worktrees.rs`: New worktree uses libgit2's checkout, not our writer. It matched Git in 15 of the 17
  trees tried. Where a link comes first (`D` as a link with `d/x`, or with `d`), it keeps the link and Git keeps the file.
- A stash apply and a merge of two sides with clashing names are refused by name, where Git goes on. Nothing changes.
- After a switch that stopped halfway on such a branch, "switch again" is refused by name, although the message advises it.
  The files already written have to be removed first. This follows from the gap in step 4.

Tests that assert our own answer, or accept a refusal where Git goes on (candidates for a comparison with Git):

- `native_local_writes/f1f2_twins.rs`: the file held open (Git is not asked); the folder link where a file was (the two answers are
  printed, and a refusal of ours passes).
- `native_local_writes/g2fix3_writer.rs`: `r2_a_file_that_is_held_open…`, `r5_a_folder_that_cannot_be_read…`; its helper `switch_both`
  accepts our refusal where Git switches, unless the caller checks the returned pair.
- `native_local_writes/g2fix3_notes.rs`: `w5_a_file_that_cannot_be_looked_at…`, and `two_added_names…` (notice only; `l1_twins` now
  covers the rest).
- `native_local_writes/g2fix4.rs`: `r7_a_name_is_listed_once…`. `g2_f02_case.rs`: the rename in capitals accepts a refusal.
- `native_local_writes/g2fix11_case.rs`: the second half asserts our refusal of a write.
- `native_clone_attributes.rs`: `paths_that_collide_in_capitals_are_named` checks the notice, not which file stays.

## Traps

- Git's own status can call a clashing file clean when both have the same length and were written within one second. Give
  clashing names contents of different lengths, or the twin depends on the clock.
- Build such trees with `git -c core.ignorecase=false fast-import`; otherwise it folds the names itself.
- libgit2's configuration search paths are set once per process. A test that needs another global configuration needs its
  own test binary, which is why the submodule test is separate.
- Git's stat data for a loser depends on timing (its real size or 0). Ours is all zeros, so it never vouches for the file that
  is there. Compare mode, id, stage and flags, not the times.
- On Windows `create_new` on a folder, folder link or junction answers "access denied", not "exists". The writer retries that for
  300 ms and calls it a failure. S4 must look at the name and treat "something is there" as kept and named.
- `l1_twins` starts several hundred Git processes: 12 minutes on the overloaded machine.

## What needs Windows, or a disk that ignores capitals

On an ordinary Linux disk both names fit, so `l1_twins` there checks only that every file is written, and its cases about the
user's own files don't run. The clash itself needs Windows, macOS, or on Linux a folder that ignores capitals (ext4 with
`casefold`, or a mounted FAT image) as the temporary folder; none of these has been tried. Dangling junctions, files held open,
read-only attributes, short names and the size of links are Windows only. Most of S4 can be written and tested on Linux, but its
clash, link-kind and junction twins need Windows before it is switched on.

## Design notes to read

- `S4-writer.md`: S4 in sections 1 to 11 (section 11 holds the approval and corrects 2.1, 3.1 and question 4 of section 10); 12 the
  capitals fix; 13 the gap.
- `S4-clone-note.md`: the earlier note that S4 follows.
- `M1-memory.md`: section 6, above all 6.5.
- `S7S3-single.md`: section 8, F3.
- `W-writer.md` and `W2-proof.md`: background on the writer and its proof.
