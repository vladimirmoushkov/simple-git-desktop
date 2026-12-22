# M1: where the History memory goes at 1,000,000 commits (note, no fix yet)

Fixture: the generated `large` tier (`artifacts/fixtures/large/repo`, 1,000,000 commits, 100,000 tracked paths, 936 MB, a 57 MB `commit-graph`), unchanged. Free space on C: was 58 GB
(limit 35 GB); nothing larger than that fixture was used, nothing was written to it (reads only).

## 1. The numbers (ours against BUILD004, same fixture, trace `mem` events)

`run-perf-checkpoint.ps1 -DryRun -Only history-1m` with `SGD_TRACE_MEMORY_DETAIL=1`, candidate = `perf/candidate-memdetail` (nogit/memory-detail 09906e9). One run per build (a dry
run; memory does not depend on the CPU, and the warm-up run had the same shape): `perf/m1-1221/run1/history-1m*/`.

| Phase | Build | Working set | Private | Mapped pack | Mapped idx | Other mapped | Image (exe) |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| usable | BUILD004 | 136 MB | 112 MB | - | - | - | - |
| usable | ours | 562 MB | 148 MB | **262 MB** | **96 MB** | 3 MB | 54 MB |
| end of History | BUILD004 | 139 MB | 115 MB | - | - | - | - |
| end of History | ours | 716 MB | 259 MB | **262 MB** | **140 MB** | 3 MB | 55 MB |

The detail adds up (148 + 262 + 96 + 3 + 54 = 563). Of our 562 MB at `usable`, 358 MB is mapped pack and idx; our private memory is only 36 MB above BUILD004's.
BUILD004 does the same reads in Git child processes whose memory is not in the app's working set (`git rev-list --count HEAD`: about 1.8 s on the busy machine, using the commit-graph;
the polled peak, 7 MB, is unreliable, do not quote it). The rule still says ours must not be worse, and 562 to 716 MB is.

## 2. Where it goes, by structure and call

A probe (`crates/sgd_core/tests/native_memory_probe.rs`, ignored, Windows) opens the fixture with `Git::native` and prints the breakdown after each read the app makes
(`SGD_M1_STEPS=<read>` runs one read in a fresh process):

| Read (alone, fresh process) | Private | Mapped pack | Mapped idx | Total resident |
| --- | ---: | ---: | ---: | ---: |
| open, `read_sync_tips`, `list_unpushed_commits` | 1 MB | 0 | 0 | 10 MB |
| `history_page` 0 and 1 (50 rows each) | 1 MB | 0 | 2-3 MB | 13 MB |
| **`count_commits(HEAD)`** (History's total) | **378 MB** | **510 MB** | **140 MB** | **1,038 MB** |
| **`read_pending_tip(.., local_only)`** (the composer's newest unpublished commit) | **378 MB** | **510 MB** | **140 MB** | **1,038 MB** |

History itself is cheap (13 MB). The cost is **two reads that walk all 1,000,000 commits**:

1. `native::try_count_commits` (`native.rs:2177`): a libgit2 `Revwalk` over the whole history. libgit2 keeps a node per visited commit (about 380 bytes each with its parents:
   the 378 MB private) and reads every commit object out of the pack (all commit pages and the whole idx end up resident). The commit-graph is **not used** (0 MB of it mapped).
2. `native::range_set` (used by `try_pending_tip` with `local_only`, `try_read_range`, `range_walk`): the same walk with `hide(remotes)` plus a `HashSet<Oid>` of the result
   (about 64 bytes an entry; this fixture has no remote-tracking branches, so the set is the whole history).

They run on background threads after `usable` (`history_workflow.rs:1341` count, `composer_view_model.rs:912` pending tip), which is why the trace shows the walk half-done at
`usable` (262 MB of pack) and more at `end`; in the probe the walk finishes at 1,038 MB. The memory stays after the `Revwalk` is dropped (the heap is kept; touched pages of mapped files stay in the working set).

## 3. Named cause

The engine answers "how many commits" and "what is not on any remote" by walking every commit through libgit2's revwalk, which allocates a node per commit and parses every commit
object from the pack, without the commit-graph. At 1,000,000 commits: 378 MB private plus 650 MB of mapped pack and idx that stay resident.

## 4. Proposed fix (not started; needs your approval)

1. **Read the commit-graph ourselves for the whole-history questions.** Per commit it gives parents as positions and the commit time and generation number. With it:
   - `count_commits(tip)`: a bit vector of N bits (125 KB for 1M) and a stack; count the bits. No per-commit allocation, no object read; only the mapped graph (57 MB at most, reclaimable).
   - `range_set`: bit vectors for `include AND NOT reachable(exclude)`; the `HashSet<Oid>` becomes a bit vector plus lookup by position; `walk_order` takes commit dates from the graph.
   - Fallback to today's route where there is no graph, a graph that does not cover the tip (the few newer commits are joined by object), grafts or replace refs (Git ignores the graph then), or a corrupt file (never answer from it).
   - Expected: the count in tens of milliseconds, a few MB private plus the mapped graph.
2. **Bound the pack windows (safety net):** `git2::opts::set_mwindow_size` / `set_mwindow_mapped_limit` (for example 32 MiB windows, 128 MiB in all) so a long fallback walk cannot keep the whole pack resident.
   Costs re-mapping in the fallback; measure before keeping (History open must stay at or under BUILD004; the same dry run shows first diff done at 0.10x).
3. Not proposed: trimming the working set after a walk (it hides the number, frees no heap, and costs page faults).

Twins for 1, against Git 2.56.1 in disposable repositories with `git commit-graph write`: counts and ranges equal `git rev-list --count` and `A..B` on a linear history, merges (octopus),
`--split` chains, a graph that does not cover the newest commits, no graph, grafts and replace refs (declines as today), a truncated graph (falls back); plus the probe on the 1M fixture
(`count_commits` and `pending_tip` from 1,038 MB to under 100 MB expected) and the app's `mem` events at `usable` / `end`.

## 5. Not covered

- The private 148 MB at `usable` is not fully explained (the quiet reads are 1 MB): the rest is the Changes read of 100,000 paths and the GPUI window; it needs a heap profiler (none installed) and comes after 1 and 2.
- The image pages (54 MB) belong to a 200 MB dev-opt executable; measure with `--release` before counting them.

## 6. What is left after steps 1 and 2 (agent "writer", 2026-12-22; from the code, no new numbers)

Read at nogit/main (after c4caeeb8 and 1fb09746) and in `perf/m1-1221/run1`. Step 1 gives the handle of a whole-history
walk back; step 2 reads the commit-graph, and the probe has about 10 MB left after the count and the pending tip. **The
app itself has not been measured since.** Every app number in section 1 is from before both steps.

### 6.1 The remaining gap, on paper

At `usable`, if the mapped pack (262 MB) and idx (96 MB) are gone, ours is 148 + 3 + 54 = 205 MB against 136 MB. So about
**70 MB** may be left, in two parts:

- **Private.** Section 2 compares our *resident* private pages (148 MB) with BUILD004's *committed* ones (112 MB). Like for
  like, committed: ours 177 MB, BUILD004 112.5 MB, so 65 MB more, not 36. At `end`: 285 against 115 MB.
- **Image.** 54 MB, from a 199 MB dev-opt executable. BUILD004 has 23 MB for everything that is not private.

### 6.2 What could explain it

Private, the likely ones first:

1. **The two walks themselves.** Both were running at `usable`, so an unknown part of the 65 MB is revwalk nodes that step 2
   removed. The gap may be mostly gone. That is why the app must be measured before anything is built.
2. **The commit-graph as a private copy.** `CommitGraph::open` reads the whole file with `fs::read`: 57 MB here, private,
   where Git maps it. The count and the pending tip each read it, on background threads right after `usable`; if they
   overlap that is 114 MB, just when the `mem` event is taken. It is freed after each read, so this would be a peak, not a
   resting value. If it shows, the fix is small: a read-only mapping, or one shared copy for both reads.
3. **The status of 100,000 paths.** libgit2's index, our lists and the cache of parsed trees live in the app now, not in a
   Git process. libgit2's object cache may grow to 256 MB for all handles together, and the pool keeps up to two handles per
   folder.
4. **Heap that is free but not returned.** There is no allocator of our own; after large reads the Windows heap may keep
   pages. Only a comparison of "in use" with "committed" can tell.

Mapped files, if they are not gone in the app although they are in the probe:

5. **Packs are shared between handles.** libgit2 has one pack object for all handles, with a reference count
   (`git_mwindow_get_pack`, `git_mwindow_put_pack`). `Lease::discard` unmaps the pack only if no other handle has it open.
   The probe has one handle; the app has several at once.
6. **Idle handles are closed late.** The 30 s limit is checked only when the next handle is opened (`Native::open`). In an
   app left alone, up to two handles per folder stay open with everything they have mapped, however long it is idle.

Image: a release build is smaller, but by how much of the 54 MB is unknown.

### 6.3 The mwindow bounds: don't set them yet

What libgit2 does today on 64 bit: windows of 1 GiB and 8 GiB in all, so a pack below 1 GiB is mapped whole and each page
touched stays resident while the pack is open.

What the bounds would and wouldn't do:

- They bound **pack windows only**. The idx is mapped whole, outside this accounting (`pack.c`, `git_futils_mmap_ro`), and
  revwalk's nodes are private memory. Of the 1,038 MB of a full walk (section 2), the bounds reach the 510 MB of pack. With
  128 MiB in all, about 650 MB stay.
- The limit is soft and process-wide: windows in use are never closed, and all threads share it. Smaller windows also mean
  more mapping calls, under one global lock, for clone, fetch, status and History alike.
- Where the graph is used, there is no walk left to bound.

They would matter where the graph is **not** used: no graph file, a shallow repository, alternates, `core.commitGraph` off,
SHA-256 names. The first is probably the common one: as far as I remember, Git writes a graph in `git gc` but not in a
plain clone, and our clone doesn't write one. **So a large, freshly cloned repository still peaks at about 1 GB during the
count**, and that is the most important thing left of M1. The bounds halve the pack part at best. Better fixes, for a
separate decision: count on a walk of our own without libgit2's nodes, or stop the exact count at a limit when there is no
graph.

### 6.4 Two cells for the final benchmark period

**Cell `m1-app`: `history-1m` with the memory detail.** `run-perf-checkpoint.ps1 -Only history-1m,history-20k`, BUILD004
against a **release** build of nogit/main plus 09906e93 (the trace's memory detail, only on nogit/memory-detail; it needs
a throwaway merge). `history-20k` shows what does not depend on the size of the repository.

| Outcome at `usable` and `end` | Then |
| --- | --- |
| working set at or below BUILD004's | M1 is closed for repositories with a graph |
| mapped pack or idx still large | causes 5 and 6: close idle handles on a timer, and discard every idle handle of the folder |
| private higher on `large` only, at `usable` but not at `end` | cause 2: map the graph |
| private higher on `large` only, in both | cause 3, then 4: bound the object cache, with its own before and after |
| private or image higher on both sizes | a fixed cost of the engine and its libraries: name it, decide whether to accept it |

**Cell `m1-walk`: the probe's walk without a graph, with and without bounds.** `native_memory_probe`, count and pending tip, on
the 1M fixture, each in a fresh process, with four settings: graph on and off, bounds at the default and at 32 MiB / 128 MiB.
It prints the peak and the resting working set, and the time. The probe needs a small change (tests only): switches for the
bounds and for `core.commitGraph=false` in its own global configuration, and the peak counter; the fixture stays untouched.
The bounds are worth having only if the peak without a graph falls by at least a third and the time grows by less than
10 %. On paper the peak would fall by about 37 %; I can't predict the time.

To have ready before that period: for `m1-app`, a release build of the candidate with 09906e93 merged; for `m1-walk`, the
probe's change and its exe (`m1-walk.exe`). Memory doesn't need a quiet machine, but the times in `m1-walk` do. The
runner's existing `m1-small-*` and `m1-large-*` cells (the time of the reads after a count) belong to the same period:
they show what giving the handle back costs. Until `m1-app` has run, nobody should say that M1 is solved in the app.

### 6.5 The smallest way to bound the count without a commit-graph (for your decision; nothing is measured)

**Smallest: stop counting at a limit.** In `try_count_commits` (`native.rs`, History part, so the formats-sha lane), only on the
route without a graph: after 100,000 commits give the handle back and answer "no total". About 5 lines there, and
`count_commits` must then not go on to its other route. The workspace already copes: History shows the range without a
total when the count fails (`history_workflow.rs`, `read_count`).

- **Peak, on paper: about 220 MB instead of 1,038 MB.** A tenth of the private memory (38 MB) and of the pack pages (51 MB),
  but most of the idx (up to 140 MB): it is sorted by id, so 100,000 lookups touch nearly every page of it.
- **Time:** about a tenth of today's walk.
- **Cost:** a repository with more than 100,000 commits and no graph shows no total. The Git edition shows one there. "100,000+"
  instead needs a new answer type through core and workspace, and a render.

**Next size up: count exactly with a walk of our own.** A set of the ids seen (about 45 MB for a million, 65 MB while it
grows) and a stack, each commit read with `odb.read`, only its parents parsed, and a fresh handle every 50,000 commits. About
60 lines, and a test against `git rev-list --count` with merges, grafts, replace refs and a shallow repository.

- **Peak, on paper: about 100 MB private.** The mapped pack is let go with each handle only if no other handle has that pack
  open (6.2, cause 5). In the app one often has, and then up to 650 MB of mapped pages stay resident. Those are clean file
  pages that Windows can take back at any time, not committed memory.
- **Time:** about today's walk, since the same objects are read, plus some 20 reopened handles. Unknown until measured.
- **Cost:** no visible change.

**A correction to section 2.** It puts all 378 MB of private memory down to revwalk nodes. `git_commit_list_parse` reads each
commit through `git_odb_read`, which also keeps it in libgit2's object cache (commits up to 4 KB, 256 MB in all). So part
of the 378 MB, perhaps more than half, is that cache. It doesn't change the choice above, because both ways give the handle
back, but a probe should separate the two before anyone optimises the nodes.

**The pending tip** walks the same way only where there is no graph *and* no remote-tracking branch; with one, the walk ends
where the published history begins. A limit there would change the answer (is there an unpublished commit?), so it would need
the second way, not the first.

**My recommendation:** the second way if the total must stay, because it costs the user nothing. The first is right as a
stopgap for a release that can't wait. Writing a commit-graph ourselves would make the count cheap for good, but it is a write
to the user's repository that Git's own `clone` doesn't do, so it is a larger question.
