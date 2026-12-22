# S6: why the merge's submodule check costs 30-140 ms with no submodule, and the fix

Speed lane, 2026-12-22. Source: `perf/night-1221/s6-timers.valid.log`. The fixture: 10,000 files in 100 folders,
loose objects, `core.ignorecase=false`, five interleaved reps per size. Code:
`crates/sgd_core/src/native_write/merge_compute.rs`.

## 1. What the timers say

| changed per side | git merge-tree | ours (open + compute + tree) | submodule_check, the 5 reps | median |
| --- | --- | --- | --- | --- |
| 1,000 | 99 ms | 122 ms | 138, 50, 74, 103, 31 | 74 ms |
| 5,000 | 53 ms | 75 ms | 67, 34, 36, 31, 38 | 36 ms |

The steps after the submodule check are cheap: `side_diffs` takes 10-17 ms and `merge_commits` 6-14 ms.

## 2. Why: it is the first full traversal, not anything about submodules

- `refuse_submodule_changes` calls `gitlink_paths` on base, ours and theirs. That is three full `Tree::walk`s: about
  30,300 entries, with every subtree looked up. This happens even when there is no submodule at all.
- The walk itself is cheap: one C callback per entry, about 3 ms. What costs is that this is the **first step that
  opens subtrees**. A new `Repository` has an empty object cache, so the step pays the cold read of every distinct
  folder tree.
  - At 1,000 changed per side that is 100 base trees plus 10 + 10 changed ones; at 5,000 it is 100 + 50 + 50.
  - Each tree is a loose object: an open, read, inflate and hash check, and on Windows also the antivirus's look at
    the open. The spread between reps (31-138 ms) fits file-system cost, not CPU.
- The later steps are cheap only because those trees are now cached. `side()` uses libgit2's `diff_tree_to_tree`,
  whose tree iterators expand every subtree: `diff_generate.c` builds them without `GIT_ITERATOR_DONT_AUTOEXPAND`.
  `merge_commits` goes through `git_merge__iterators` → `git_iterator_walk` over all three trees (`merge.c`, also
  auto-expanding).
- **Removing the submodule walk alone would mostly move its cost into `side_diffs`.** The time is in reading folders
  that did not change.
- **Git reads none of them.** merge-ort resolves a folder whose tree id equals the base's on one side to the other
  side's tree without opening it ("trivial directory resolution"). It does this when no rename source is relevant;
  in this fixture no side deletes anything. So Git reads the 3 root trees and writes 1.
- **The same cost is hidden in the fixture.** `refuse_case_collisions` walks every tree in full when
  `core.ignorecase=true`. That is the default on Windows and macOS, but the S6 fixture sets it to false. In a real
  Windows checkout that walk pays the cold reads first, and the submodule walk then runs warm.

## 3. Fix

**One "changed walk"** that compares two trees folder by folder and opens a folder only where the ids differ:
- equal id: skip it;
- folder on both sides: descend into it;
- anything else: record the change.

It gives the same deltas `side()` takes from libgit2 today, with `include_typechange`:
- added, deleted, modified (with modes), typechange;
- a folder replaced by a file: its files deleted and the file added;
- a gitlink replaced by a folder: the gitlink deleted and the files added.

### Phase 1: no answer changes

1. `side()` builds from the changed walk instead of `diff_tree_to_tree`. The rename pairing on top is already ours and
   stays as it is.
2. The submodule check comes from the two sides already computed. The rule is the same as today: a path whose gitlink
   value (the id of a 160000 entry, or none) changed on both sides, to different values.
   - With several bases, the loop already computes sides for every base and tip.
   - Order of refusals: if a side fails, today's full-walk check runs first, so the refusal reason stays the same.
3. Case collisions (only when ignorecase is true). A clash that involves a changed path is found from the sides: for
   each added path, look up the folded siblings along its folders in base and in the other side. A clash only between
   two **unchanged** base paths needs base walked in full. Decision below.
4. Expected effect: in the fixture, phase 1 removes the walks and libgit2's diff expansion, but `merge_commits` still
   reads every folder cold. So expect roughly -10 to -20 ms: likely not ≤ 1.00 at 1,000 changed (gap 23 ms).
   On a real Windows checkout (ignorecase=true) the gain is larger, because two full walks go.

### Phase 2: the merge itself stops reading unchanged folders

- **When it applies:** the rename-free case, which needs all of these:
  - no side has both an added and a deleted path (the existing `pairable` test);
  - no directory rename can apply;
  - no folder is changed on both sides by a kind change.
- **How the result is built:** from the two changed walks.
  - A folder changed on one side only keeps that side's tree id, unopened.
  - A path changed on one side takes that side's entry.
  - A path changed on both sides to the same entry takes it.
  - Two blobs changed on both sides go through libgit2's `git_merge_file` with the options the merge uses now. The
    attribute, renormalize and driver cases are already refused before this point.
  - Everything else goes to today's full libgit2 merge, unchanged.
- **Change to `Computed`:** besides its entries, it carries folders as `(path, tree id)`.
  - `write_level` already reuses known trees, so it writes those folders as they are.
  - `integrate::worked_tree`, `pick` and `stash apply` touch only conflicts and stage-0 entries, so they pass folder
    items through.
  - `index` (libgit2's) is built only when there are conflicts, from the changed paths.
- **Expected effect:** the cold reads of unchanged folders go, -30 to -70 ms in the fixture, which brings us under
  merge-tree.

## 4. Tests

- **Twin A** (phase 1): random tree triples compare the changed walk's sides with libgit2's diff, delta for delta. The
  triples cover folders replaced by files and back, gitlinks, links, mode changes, empty trees and capital-only
  renames. Keep today's `side()` as the oracle in the test.
- **Twin B**: `native_merge_generated` and `native_merge_cases` unchanged, with the same answers and refusal reasons.
  Add cases:
  - a submodule changed on one side with 10,000 files elsewhere;
  - a case clash in an untouched folder;
  - a clash that involves an added path.
- **Twin C** (phase 2): with the fast path forced on and forced off, the tree, conflicts, entries and report lines are
  equal. Also compare against `git merge-tree --write-tree` (Git 2.56.1) on generated histories.
- **Measurement**, at night: S6 at 1,000 and 5,000 changed, loose and packed (`SGD_SPEED_PACK`), plus a new
  `core.ignorecase=true` cell. Interleaved with merge-tree, 9 pairs, median.

## 5. Decisions for the lead

1. **Phase 1 now, or phases 1 and 2 together?** Recommendation: both. Phase 1 alone probably stays above 1.00 at
   1,000 changed.
2. **Case collisions.**
   - Keep refusing a clash between two unchanged base paths? That needs a full walk of base when ignorecase=true.
   - Or refuse only clashes that involve a changed path? The merge writes nothing in untouched folders, and libgit2's
     merge iterators are case-sensitive (`GIT_ITERATOR_DONT_IGNORE_CASE` in `merge.c`), so the clash cannot change the
     result.
   - Recommendation: the second. The twin case above proves it gives Git's result.
