# S7 and S3 at one and two workers: why slower than Git, and the fix (design note)

Status: for the lead's decision, from the call counts (section 2). The per-call timings in section 3 are provisional
(earlier runs and a busy-machine smoke run); the cost experiment and the before/after measurement run on the next quiet
night after the move to D:. Nothing in the speed fix changes product code before the lead's OK. Branch `nogit/speed`
(from 202d98e).

## 1. The gap (night-1221, valid runs, W2 build 84c2b03)

S7, ratio ours/Git at 10 / 1,000 / 6,000 changed files of 6,000:

| writers | 10 | 1,000 | 6,000 |
|---|---|---|---|
| 1 | 0.72 | **1.81** | **1.50** |
| 2 | 0.70 | **1.02** | **1.09** |
| 4 | 0.60 | 0.58 | 0.55 |
| 8 | 0.60 | 0.50 | 0.52 |

At one writer: Git 132 / 565 / 4,701 ms, ours 95 / 1,023 / 7,074 ms. Per changed file at 6,000: Git about 0.78 ms
all in, ours about 1.18 ms. The 10-file column is already under 1.00, so the fixed cost per operation is not the
problem; the cost grows with the files.

S3 at one worker (1,000 files, 20,000 ignored): 1.54 clean / 1.43 forced (Git 3,875 ms, ours 5,957 ms). Phases
(`perf/s3-1220`): guarded 209 ms, proved 60 ms, ignored-gone 3,556 ms (20,000 files, 0.178 ms each), files-gone
130 ms. The delete of the ignored files is the whole gap.

## 2. Calls per changed file (code reading; Windows)

"Full open" = `CreateFileW` or `NtCreateFile` + a query + `CloseHandle` (std's `symlink_metadata` is one).
"Query open" = `GetFileAttributesExW` / `NtQueryFullAttributesFile` (the kernel opens and closes inside one call).

| step | ours today | Git for Windows 2.56.1 (`GIT_CONFIG_NOSYSTEM`, no fscache) |
|---|---|---|
| proof: look | listing per folder (names only, data dropped) + `see()` = full open (`worktree_guard.rs` `Disk::look`) | preload-index: `lstat` = query open |
| proof: stat check | `stat_check` = a **second** full open | (the same `lstat`) |
| proof: can it be replaced | `can_replace` = full open with DELETE (`worktree_guard.rs:1396`) | nothing (Git finds a held file when its unlink fails, mid-checkout) |
| writer: folders above | `lstat` per folder level, cached 16 files | leading-path cache, whole checkout |
| writer: second look | `see_with_metadata` = full open | `check_path` `lstat` = query open |
| writer: delete | `DeleteFileW` (absolute `\\?\` path) | `DeleteFileW` (path relative to the working folder) |
| writer: create | `CreateFileW(CREATE_NEW)` (absolute) | `_wopen(O_CREAT|O_EXCL)` = `CreateFileW` (relative) |
| writer: write, stat, close | `WriteFile`, `GetFileInformationByHandle`, `CloseHandle` | `WriteFile`, `GetFileType` + `GetFileInformationByHandle`, `CloseHandle` |
| **opens per file** | **6 full opens** + delete + create | **2 query opens** + delete + create |

Git's relative paths are opened below its current folder: `RtlDosPathNameToRelativeNtPathName_U` hands NTFS the
current folder's handle as `RootDirectory`, so NTFS walks one name, not the whole path.

S3 per ignored file: ours `std::fs::remove_file` (= `DeleteFileW`, absolute `\\?\` path) on the listing's kind; Git's
`remove_dir_recurse`: `lstat` + `unlink` (`DeleteFileW`), absolute path. Ours does fewer calls than Git and is still
slower per file, so for S3 the path form and the process matter, not the call count (section 3).

## 3. Cost per call (PROVISIONAL)

The experiment `tests/native_write_costs.rs` (`#[ignore]`, committed fb1f447) times each variant per file, in rotated
order, next to Git's own per-file cost (`git switch` all changed minus 10 changed; `git clean`). It could not run on a
quiet machine on 2026-12-21 (CPU 96-100 % outside the slots from 22:50). What exists:

| source | numbers | validity |
|---|---|---|
| 12-20 writer timers, 6,000 changed, 1 writer (`perf/w-night-1220/w1-phases.log`) | per file: create 0.37 ms, remove 0.26, stat+close 0.11, second look 0.10, write 0.08, blob 0.025, parent 0.02 | night run, start CPU not recorded: provisional |
| 12-20 proof phases (`perf/prove-move-phases-1220.log`, before the look-ahead) | 6,000 files: look 0.6-1.3 s (`see()` 85-190 µs each), stat check 85-262 ms, replace check 78-154 ms | busy machine: provisional |
| S3 12-20 (`perf/s3-1220`) | delete 0.17-0.18 ms per file; `remove_dir_all` (handle-relative) 3.4-3.6 s and a `remove_file` loop 3.9-4.4 s for 20,000; Git's whole removal 2.8 s | quiet (3 %): valid |
| smoke run of the experiment, 120 files, 1-2 rounds | µs per file: write-inplace 427, write-git 1,225, write-std 1,277; proof-merged 82, proof-std 205; lstat-git 58, lstat-std 85 | busy, tiny: orientation only |

What the counts predict, with the provisional costs: F1 saves about 0.12-0.15 ms per file (3 opens to 1), F2 about
0.10 (the second look's open), F3 an unknown share of every remaining open (to be measured). Together about
0.25-0.3 ms of the 0.40 ms per-file gap at 6,000 files; the rest decides whether F3 is needed.

## 4. Cause

S7 at one writer: four more opens per changed file than Git (two in the proof's look and stat check, one for the
replace check, one for the writer's second look), each an absolute-path open. At 6,000 files the 12-20 timers give
per file: create 0.37 ms, remove 0.26, stat+close 0.11, look 0.10, write 0.08, blob 0.025, parent 0.02, and the
proof about 0.23 (of which the looks and the replace check about 0.2). Git pays create and remove too; it does not pay
the proof's three opens nor a full open for its second look. At two writers the same work is halved and the ratio
is near 1.0; from four writers on the parallelism hides it.

S3 at one worker: the delete call itself (0.178 ms per file against Git's about 0.14 ms for lstat + unlink). To be
settled by delete-std / delete-win / delete-rel against git-clean on the next quiet night.

## 5. The fix (proposed)

**F1. Proof: one open per file instead of three.** `Disk::look`'s final `see()`, `stat_check`'s own look and
`can_replace` become one open: `NtCreateFile` (or `CreateFileW`) with `DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE`,
share read/write/delete, `FILE_OPEN_REPARSE_POINT` (and backup semantics for folders), then one
`GetFileInformationByHandle` (kind, size, times, file index, link count): the `Seen`, the stat for `stat_check`, and
the replace answer. `Seen` and `Stat` are made by the same conversion as std's (FILETIME to `SystemTime`, `created()`
as Git's ctime) so a look and a later look compare equal.
- What each removed call protected, and how it is kept: the second look of `stat_check` re-read the file after the
  listing; the merged look is that read. The DELETE open asked "can it be replaced now"; the same open asks it.
- Answers that need the old way: error 32/33 (held without delete sharing) means held, but the look is still taken
  (by `GetFileAttributesExW`) so a held file is reported as today; error 5 (rights) and anything unexpected fall back to
  today's three calls, unchanged (`can_replace` with its read-only and `open_for_delete_only` paths).
- Timing: the replace check moves from after the hashing to the look; a program that opens the file without delete
  sharing in between was possible before too (between `can_replace` and the write) and is still caught by the writer
  (its delete fails: a notice, as Git).

**F2. Writer: the second look and the delete on one handle.** `see_with_metadata` + `remove_old` become: open with
`DELETE | FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES | SYNCHRONIZE`, share 7, no reparse following; query; compare
with the proof's `Seen` (as today); clear the read-only bit on that handle if set; `FileDispositionInfoEx` with
`POSIX_SEMANTICS | DELETE` (and `IGNORE_READONLY_ATTRIBUTE` where the system has it); close. Then `CREATE_NEW` as
today.
- Stronger than today: the look and the delete are on one object, so the file cannot be exchanged between them.
- POSIX semantics remove the name at once, so the create right after no longer meets "delete pending" (the 10 ms
  retry loop stays for other file systems).
- A link to a folder (opened as the link) is deleted the same way; the folder-link fallback `remove_dir` stays for a
  failure.
- File systems without `FileDispositionInfoEx` (FAT, exFAT, some network file systems): `FileDispositionInfo`, then
  today's path.

**F3 (if the quiet-night run shows relative opens are cheaper, write-git-rel against write-git): relative opens below a held
folder.** Each worker holds the parent folder of its current chunk open (no delete sharing, the pin S3 already uses)
and opens names relative to it (`NtCreateFile` with `RootDirectory`). This also replaces the 16-file folder cache by a
pin: a folder that is held cannot be swapped for a junction while its files are written, which is stronger than
"looked at again every 16 files". `FILE_READ_ATTRIBUTES` must be asked explicitly with `NtCreateFile` (CreateFileW
adds it; the experiment's first run failed without it).

**F4. S3: the delete of the ignored files.** If delete-rel is cheaper than delete-std: inside the pinned walk, open
each name relative to the held folder (`NtOpenFile`, DELETE, reparse point not followed) and set POSIX disposition on
that handle. The pinned walk already holds the folder; nothing else changes. Only on NTFS (see L2).

**F5. Fixed costs per operation.** The 10-file column is at 0.6-0.72 and S3's guarded/proved phases are 270 ms of
5,957: no change proposed; re-measured after F1-F4.

**Decision for the lead (D1): write in place?** write-inplace was about 3 times cheaper per file in the smoke run. It
differs from Git: the file keeps its ACL, alternate streams, file id, creation time and the spelling of its name;
programs that hold it open see the new content; a hard-linked file would change for its other name (so a link count
above 1 must fall back to delete + create, test `r4_a_hard_link_keeps_the_old_content_like_git`); a read-only file
needs its bit cleared first. **Not proposed** unless F1-F3 do not reach 1.00; then it comes back as a separate
decision with its own twins.

**Checks that go beyond Git (D2, for the lead; kept as they are by this proposal).**
- The replace check before any write (`can_replace` on every file to be replaced, refusal with "nothing was changed"):
  Git has none; it finds a held file when its unlink fails halfway (Git for Windows then asks to retry, or fails that
  file). F1 keeps the check and makes it free (it rides on the look's open). Dropping it would save nothing more.
- The second look before each write (the file is still what the proof saw): Git's `check_path` + `ie_match_stat` is the
  same idea; F2 keeps it on the deleting handle (stronger: no gap between look and delete).
- The folder look every 16 files (a folder swapped for a junction): Git keeps its leading-path cache for the whole
  checkout. Kept; F3 would replace it with a pin (stronger).
- The working folder's identity every 32 removals: Git has none. Kept (one query per 32 files).

## 6. Also in this change (review Lows and H2b)

- **H2b** (done, b1e9c28, accepted): `Applied::created` / `created_folders` and the same in `Stopped`, filled only when
  our own create succeeded; failpoint step `worktree:create:<path>`; `worker_count` is 1 while a failpoint hook is
  armed (hooks are per thread). Tests `h2b_created.rs`.
- **L1** (coded, twin running; committed when it passes): case-only twins are taken out of the parallel run and written by one worker, in index order, after the other
  small files (as the large files are). The outcome at 8 writers is then the 1-writer outcome: the second twin gets
  "differs only in capitals", never "made by another program". Twin with Git 2.56.1 on a case-insensitive checkout at
  1 and 8 writers.
- **L2** (coded, tests running; committed when they pass): `remove_untracked_in` opens the working folder once and reads its file system's name
  (`GetVolumeInformationByHandleW`); the pinned walk runs on "NTFS" only, elsewhere the per-entry checked walk
  (`delete_folder_checked`, today Unix-only, made available on Windows). Cost: one open and one query per operation
  (well under 1 ms). Unit test with an injected file-system name for the fallback.

## 7. Tests

- Twins against Git 2.56.1 in disposable repositories for F1/F2: a file held open without delete sharing (refusal by
  name, nothing changed), a read-only file, a hard link, a link to a file and to a folder, a junction put in place of a
  folder between proof and write, a file saved between proof and write, at 1 and 8 writers.
- The existing safety tests unchanged and passing: junction swap, failpoints, `native_worktree_remove*`, the writer
  tests (`g2fix3_writer`, `g2fix8_removal`, `h1_aliases`).
- Speed, before/after: the `#[ignore]` tests with `SGD_WRITERS=1,2,4,8`; a before exe (fb1f447 = 202d98e + the
  measurement hooks) and the after exe, interleaved with Git in the same night, at least 9 pairs, valid runs only.

## 8. F3 prepared (agent "writer", 2026-12-22; on paper, no code)

**Status: not built now** (coordinator, 2026-12-22: all benchmarks moved to one period just before the release).
F4 stays off by default until then.

Read at nogit/writer 0be225fe (F1, F2, F4, L1, L2 are in). F3 starts only if the `costs-a` cell supports it (8.1).

### 8.1 What the `costs-a` cell can and can't say

The writer is F2 now, so the pair that matters is `write-hdel-rel` against `write-hdel`. `write-git-rel` against `write-git`
is the second opinion. The totals are not a clean comparison, because the variants differ in more than the path form:

| Step | hdel pair | git pair |
| --- | --- | --- |
| look | **confounded**: two queries absolute, one combined query relative | clean |
| delete | clean (the same disposition on an open handle; only the close call differs) | **confounded**: `DeleteFileW` against open + POSIX disposition + close |
| create | **clean**: `CreateFileW(CREATE_NEW)` against `NtCreateFile(FILE_CREATE)` | **clean** |

So decide from the per-step medians: `create` in both pairs, plus `look` in the git pair. Proposed rule: **go** when these
two savings together are at least 10 % of `write-hdel`'s total per file, and `create` is cheaper in both pairs. Otherwise
F3 is dropped here. A cheaper combined query alone is not F3: it can be used on today's absolute handle, as a small change
of its own.

What the cell leaves out:

- it runs on one thread, so it says nothing about 4 and 8 writers (`sw48` guards those, after the change);
- the `lstat` of every folder above, which F3 also removes: once per 16 files for writes, and for **every** file for
  removals (`remove_job` calls `walk_parents`, which has no cache). A switch that removes many files gains more than the
  cell shows. The S7 fixtures only change files; a cell with 6,000 removed files is missing. It should be added to the final benchmarks if F3 is still open then.

If `sw12-after` is already at or below 1.00 in every column, F3 isn't needed for the gate. I would then leave it out: it
is about 500 lines of system-near code.

### 8.2 What changes

A new file `native_write/held_folder.rs` (Windows only; one `mod` line in `native_write/mod.rs`), used by the writer and by
the removal. It also takes over the `NtOpenFile`/`NtClose` declarations that `worktree_writer.rs` (`open_for_delete_only`)
and `path_removal.rs` (`delete_relative`) each have today.

| Today | With F3 |
| --- | --- |
| `Worker::parent` -> `walk_folders_cached`, `checked`, `since_flush` | `HeldFolders::enter(folder, create)`: a stack of open folders, from the working folder down to the current parent |
| `Worker::walk_parents` in `remove_job` | the same stack, with "open, don't create"; a missing folder still means "already removed" |
| `second_look` -> `open_for_delete(path)` | `open_below(folder, name, DELETE + read and write attributes)`; the `Seen` still comes from `File::metadata`, so it compares equal with the proof's |
| `delete_held` | unchanged: it works on the handle. Its last step, the delete by name, stays safe because the folder is held |
| `create_after_delete` -> `create_new` | `create_below(folder, name)`: `NtCreateFile`, `FILE_CREATE`, with today's short retry |
| `root_holds` every 32 removals | the working folder's own handle, compared once with `root_identity`; held, it can't be swapped |

Unchanged: links (temporary name and rename, by path), submodule folders, files over 16 MiB through the same worker code,
everything on Linux and macOS, and every rule of the proof. The names given to `NtCreateFile` are not normalised by Windows
(a trailing dot, `aux`, a `:`), so the writer's alias lock must have passed first, as it does today, and `open_below`
itself refuses an empty name, `.`, `..`, and any name with `\`, `/` or `:`.

`NtCreateFile` details that cost time when forgotten: `FILE_READ_ATTRIBUTES` and `SYNCHRONIZE` asked explicitly;
`OBJ_CASE_INSENSITIVE`; synchronous, non-alertable I/O; `FILE_OPEN_REPARSE_POINT` always; `FILE_NON_DIRECTORY_FILE` only for
the create; the same share mode as today (7).

### 8.3 Handle lifetime and sharing

- **Entering a folder.** Pop the stack to the common part of the old and new path, then open each further component
  relative to the handle above it, as a folder, without following a reparse point, sharing read and write but **not
  delete** (S3's pin). Then query the attributes: a reparse point refuses, with today's words. No path from the root is
  resolved again, so no link can be passed on the way; a path-based open followed by a check would leave that gap.
- **A missing folder** is made by the same call (`FILE_OPEN_IF`). The answer says whether we made it, which fills
  `Made::folder` exactly, and the loop for "another worker made it" (`FOLDER_ATTEMPTS`) isn't needed on this route.
- **Who holds what.** The working folder is held once for the move and shared by the workers. Each worker holds only its
  own stack: at most depth x workers handles. Two workers may hold the same folder.
- **Release.** A folder is released when the worker moves on to another one, and everything when the worker ends: before
  the clean-up of empty folders, the links, the index and any hook. A leaked handle would make `remove_dir` fail, so a
  test renames every folder right after a move.
- **What others notice.** While a folder is held, neither it nor any folder above it can be renamed or removed
  (`a_held_folder_pins_itself_and_every_folder_above_it`). Files inside can be made, saved and deleted, and watchers keep
  working (from memory; twin 6). Today such a rename succeeds and is noticed within 16 files. **A behaviour change** for
  docs/ARCHITECTURE.md: for the seconds of a large switch, renaming the checkout's folders fails with "in use".
- **NTFS only**, by the check the removal has (`pinned_walk_holds`), asked once per move. Elsewhere today's code runs.
- **Not covered by the pin, to be tested before anything else:** an *empty* folder can be turned into a junction in place,
  without a rename. A held folder is empty until its first file is written. If a create relative to the held handle
  then lands outside, the attributes must be asked again after the first create, or F3 is not stronger than today there.

### 8.4 Failures

| What | Answer |
| --- | --- |
| The pin is refused because another program has the folder open for deletion or renaming | that folder's files take today's route by path, with the 16-file look |
| A component is a link, a junction or a file | today's words, the file is not written |
| Any other status on entering | today's walk by path is asked, so the reason and the wording stay the same |
| `open_below`: name not found | missing, as today |
| `open_below`: sharing violation, access denied, delete pending, anything else | today's route by path for this file (`see_with_metadata`, `delete_by_name`, `create_after_delete`) |
| `create_below`: the name exists | "was made by another program", kept, as today. A dangling link counts as existing |
| `create_below`: disk full | stop, as today |
| `create_below`: anything else | once more by path; that error is the one shown |
| The working folder isn't the one the proof saw | "the folder was replaced", nothing written |
| A panic in a worker | the handles close with the worker |

The rule behind the table: the new route may only succeed or hand over. No message is worded from an NT status.

### 8.5 Twins and tests

First, before the writer is touched, unit tests of `held_folder.rs`: the in-place junction (8.3); a dangling link and a
dangling junction at the target of a create; each refused name; a folder link in the middle of the path.

Then, at 1 and 8 writers, against Git 2.56.1 where Git has an answer:

1. replace, add, remove, mode change, file to folder and back, names in capitals only, read-only files, hard links;
2. a file held without delete sharing, and one held with it (delete pending);
3. a junction put in place of a folder between proof and write, and during the write: refused by the system now, or
   noticed; the outside folder untouched either way;
4. a folder held by another program with delete access: the fallback, same result;
5. a folder with 5,000 files and a tree 60 folders deep; the handle count is back to where it was after the move;
6. a program that saves, renames and lists files in the held folder during the move, and our own watcher on it;
7. every folder can be renamed right after the move, after a failed one, and in a post-checkout hook;
8. a file system name other than "NTFS" (the test hook of L2): today's route, same result;
9. a counter shows that the relative route was really taken in 1 (a test that silently fell back proves nothing).

The existing safety tests run unchanged: `native_junction`, `native_writer_inplace`, `h1_aliases`, `h2b_created`,
`g2fix3_writer`, `native_worktree_remove`.

### 8.6 Order and size (estimates)

1. `held_folder.rs` with its unit tests, and the removal's `delete_relative` moved onto it: about 250 lines, half tests.
2. The writer: about 150 lines changed, tests about 300. Off by default behind an environment variable, as F4 was, so one
   exe gives both numbers in one night.
3. The night cells: `sw12` and `sw48` with it on and off, and the 6,000-removals cell. Then on by default, or out.
