# W: the shared working-file writer (`worktree_writer::write_job`): design note, not yet implemented

Author: implementation agent, 2026-12-19/20. Waits for the lead's approval; no code of the writer has been changed.
Source of the numbers: `artifacts/nogit/perf/night-1219/summary.md` (lead's phase split and `write-experiment.log`).

## 1. What costs the time (per file, 6,000-file switch)

| Step in `write_job` today | Calls | Cost |
| --- | --- | --- |
| `walk_parents`: `symlink_metadata` of every folder from the root to the parent, plus `is_link` -> `is_reparse_point` (a second call) per folder | depth x 2 | 16 % of thread time |
| `make_temporary`: `create_exclusive_with` + write + `symlink_metadata` of the temporary | 3 | 34 % |
| second look `see(&path)` (`symlink_metadata` + `is_link` again) | 2 | 4 % |
| `clear_readonly` (`symlink_metadata` again) | 1 | part of the 4 % |
| `rename_with_retry` over the target | 1 | 46 % |
| `symlink_metadata(&path)` after the rename (the "somebody saved it" check) | 1 | in the 4 % |
| `is_link` on top of each look | 3-5 | in the above |

Alone, one thread spends 1.6-1.75 ms a file; with 8 threads each step is about 5x slower (the NTFS metadata lock and
Defender both serialize), so 8 threads give only 2.3x (10.7 s -> 4.6 s). The experiment program that does what Git does
(delete the old file, create the new one with `create_new`, write, look at the open handle) takes 0.35 ms a file, `git
checkout-index -a -f` 0.51 ms, our current order without the parent walk 0.72-0.75 ms.

## 2. Proposed order per file (in place, as Git does)

For a regular file or an executable (`mode` 100644/100755), after the unchanged proof and `Token` checks:

1. **Parent folders.** `Worker` keeps `checked: HashSet<PathBuf>` (the folders it has looked at and found to be real
   folders, not links). A folder in the set is not looked at again; a missing folder is made (`create_dir`) and added.
   The every-32 root look (`root_holds`, `ROOT_LOOK_EVERY`) stays and also clears the set (see 3.1).
2. **Second look.** One `symlink_metadata(path)`; `is_link` is read from that metadata's attributes
   (`FILE_ATTRIBUTE_REPARSE_POINT` via `MetadataExt::file_attributes()`; `file_type().is_symlink()` elsewhere), no second
   system call. The result is compared with `job.seen` exactly as `see()` is today (`Kind`, length, mtime).
3. **Remove the old file** when the look found a file or a link (`clear_readonly` first, using the same metadata's
   `permissions().readonly()`; no extra look; `remove_file`, and on Windows `remove_dir` for a link to a folder as now).
   A folder the proof saw empty goes through `remove_empty_tree` as now.
4. **Create** with `OpenOptions::create_new(true)` at the target name itself (`create_exclusive_with` kept for the
   existing sharing-violation retry), **write** the converted content, take the **metadata from the open handle**
   (`File::metadata()`, no path lookup), and fill the index stat from it (`stat_of`), after `File::sync` is NOT called
   (Git does not either).
5. For a symbolic link (`SYMLINK`) and a gitlink the old code path stays (temporary + rename for the link, `create_dir`
   for the gitlink): they are rare, and a link cannot be created over a file.

`create_new` is the guard that replaces the temporary name: if somebody created the target between steps 3 and 4 the call
fails with `AlreadyExists` and the file is reported `Kept` (it changed while the move ran), exactly as step 2's mismatch
is. Nothing is overwritten that the proof did not see.

## 3. What each check protects, and how the new order keeps it

| Check | Protects | In the new order |
| --- | --- | --- |
| Every parent looked at, none a link/junction/file | Writing through a link that replaced a folder (a symlink/junction race: `a/` becomes a junction to `C:\Windows`) | Looked at **once per worker per folder**, not per file. The window between a look and a write grows from one file to one move. Closed by 3.1. |
| Root look every 32 files (`root_holds`) | The checkout's root replaced (moved away, junction put in its place) | Unchanged; it also clears the worker's folder set, so every folder is looked at again after at most 32 files. A swapped folder can therefore be written through for at most 32 files, where today it is for one file. See 3.1: I ask for the lead's decision. |
| Second look equals the proof's `seen` | A save between the proof and the write is never overwritten ("changed while ... and was left as it is") | Kept: the look is the same, the same comparison; `create_new` closes the gap after it (a file that appeared is never replaced). The remaining gap is delete -> create (microseconds), the same as Git's. |
| Temporary file + rename | (a) a crash leaves no half-written file; (b) a hard link keeps the other name's content; (c) a file held open by another program is detected before anything changed | (a) lost for the single file being written when the process dies in the middle: the file holds a part of the new content and its index entry is the old one, so it shows as changed. The `sgd-written` record (paths the move meant to write, `save_record`) already makes a retried move accept or redo these files; Git has the same property. (b) kept: the old name is removed, not written into, so the other link keeps its bytes. (c) `can_replace` (open with DELETE access, in the proof) stays in the proof where it is today; the delete in step 3 fails the same way if the file is opened in between, and the file is `Failed`/`Kept` with the file's name. |
| `clear_readonly` | A read-only file is replaced like Git does (Git removes it, `unlink` after `chmod`) | Same call at the same point (step 3), from the metadata of step 2. |
| Case-only renames, `fold_twins` | Two names that differ in capitals on a case-insensitive disk: the second would replace the first | Unchanged: `twins` is checked at step 2 as now; with `create_new`, an existing twin makes the create fail with `AlreadyExists` which maps to the same "differs only in capitals" notice. |
| Entry stat for the index, and "racily clean" stamps | The index must not say a file is clean when it could have been written again in the same tick | Today the stat comes from the temporary file's metadata and a re-look after the rename (`WroteUntrusted` when it moved). With the open handle the stat is that of the file as written and no path look follows, so a later save in the same tick cannot be told apart by this writer. The index writer's own racy rule (`smudge_racy`, `mark_fresh` in `IndexTxn`, Git's rule: an entry whose mtime is not older than the index file's is size-zeroed) already covers that case at commit time, and the switch/pull twins compare the index bytes with Git's. |
| Temporary names recorded (`record_temps`, `remove_stale_temps`) | A crash leaves `sgd-tmp` names that the next call removes | Not created any more for files; kept for links. |

### 3.1 The one real trade-off: the parent-folder cache

A per-worker cache of checked folders gives most of the 16 %. It weakens the "a folder is replaced by a link while
we write" defence from per file to per 32 files (the root look). Options, in order of my preference:

- **A.** Cache, flush the set at each root look (every 32 files). Cost: a race window of up to 32 files.
- **B.** Cache only the folder's file identity: keep `(path, volume serial, file index)` from the first look and, instead of
  a `symlink_metadata` per file, check once per 8 files with an open handle. More code, small gain over A.
- **C.** No cache; instead cut the per-folder cost: one `symlink_metadata` per folder per file, with `is_link` from the
  attributes (no second call). Keeps today's guarantee; saves only the duplicated call.

I recommend **A** with the flush every 16 files (not 32), and a test that replaces a folder with a junction between two
files and expects at most 16 files written through it (zero today are written). If the lead wants no widening at all: **C**.

## 4. Threads

Today `worker_count = min(items/24 + 1, cpus, 8)`. After the per-file cost drops, the metadata lock matters more. The
plan: measure 1, 2, 4, 8 workers on 6,000 changed files (switch, the S7 cell) and on a 20,000-file pull (S5), interleaved
with Git, and take the count with the lowest median wall time and the lowest CPU, per cell, not a guess. Work is split
**by folder** (a worker gets whole folders, not alternating files): that makes the folder cache effective and keeps two
workers from creating the same folder (`FOLDER_ATTEMPTS` retry stays as the safety net). The order of the results (the
`Vec<Option<R>>` of `parallel`) and the notices stay in the proof's order, so the twins' byte comparison is unaffected.

## 5. Tests that must keep their bytes, and new ones

Existing twins that exercise this writer and must stay byte-identical with Git's folders: `native_switch*`,
`native_pull`, `native_merge*`, `native_stash_*`, `native_conflict_side`, `g2fix*` (held-open files, read-only files,
links, crash points `failpoint`), `worktree_writer` unit tests. New ones:

1. a folder replaced by a junction/symlink between two files of one worker: nothing is written outside the checkout and
   the writes through it stop within the flush interval (A) or at once (C);
2. a same-name file created between the second look and the create: `Kept`, content untouched;
3. a hard-linked file keeps the other link's content after the move;
4. a read-only file, a file held open (Windows), a link replaced by a file and a file by a link, case twins: the existing
   twins, plus the in-place variant's failure at "create" (disk full): `Outcome::Full`, with the old file already gone and
   named in the notice (Git has the same state);
5. a dying process at each step: a retried move writes the files again (the `sgd-written` record).

## 6. Expected gain and how it is proved

From the experiment: 0.35 ms a file in place against 0.72-0.75 now (one thread), so about half, before the thread count
is tuned; the S7 cell (6,000 changed) should move from 2.2x to about 1.0-1.2x. The remaining gap is the proof's 0.2 ms a
file (item 5 of the queue, separate). Proof: S7, S5, S1-with-untracked cells, interleaved with Git, at least 9 pairs, CPU
load logged per pair, memory counted; only 19:00-06:30 through the slot with `SGD_MEASURE=1`.

## 7. What I need decided

1. In place for files (section 2), links and gitlinks unchanged: approve?
2. Parent-folder cache: A (flush every 16 files), B or C?
3. Thread count by measurement (section 4), folders per worker: approve?
