# G3 review of nogit/main (d7f3fa7..202d98e)

Opus reviewer, 2026-12-21. Read in the worktree `C:\dev\sgd-wt\nogit-test-git`, detached at 202d98e. Nothing in it was
committed or changed; the probes were scratch files, saved as patches in `artifacts/nogit/g3-probes/`, and the worktree
was restored (`git status`: only `target-g3/`). No timing or performance test was run, and SGD_MEASURE was never set.
The two probe builds went through `cargo-slot.ps1` with `CARGO_TARGET_DIR=target-g3`. C: had 58 GB free before the
first build and 53 GB before the second. The Git oracle was Git 2.56.1 (MinGit), with a private global configuration.

## Verdict

**G3 does not pass yet.** Two High findings block it. Both are small, local fixes:

- **H1:** a true merge that cannot make its commit (no identity, or a date the engine cannot read) has already written
  the merge result into the files and the index. Git refuses before it touches anything.
- **H2:** when the first checkout of a newly cloned submodule fails, the take-back deletes files the engine never wrote.

Severity counts: High 2, Medium 0, Low 3.

Concurrency in the speed fixes (W, S3, S3b and W2): I found no lost worker errors, no out-of-order merges and no
missing serial fallback. Details are under "Checked and fine".

---

## H1 (High): a merge without a usable identity leaves the merge result staged, with no merge in progress

- **Where (202d98e):** `crates/sgd_core/src/native_write/integrate.rs`.
  - `merge_branch_run` calls `land(...)` at 501-514. It writes the working files and commits the index.
  - It then calls `finish_merge` at 528-541.
  - `finish_merge` resolves the committer, the author and their signatures only at 632-634. The `?` there returns before
    `keep_merge` or any other state handling.
  - `merge_branch` (360-377) puts ORIG_HEAD back on an `Unsupported` error as if nothing had changed.
- **What goes wrong:** Take a repository with no `user.name`/`user.email` in its Git configuration. Someone using the
  app's own identity picker for commits is in this case, because `Git::merge_branch` gets no identity from the app (see
  `header_actions_branches.rs:152`). Merging a diverged branch then:
  1. writes the merged files;
  2. stages the whole merge as ordinary staged changes and leaves AUTO_MERGE;
  3. fails with "Author identity unknown …";
  4. writes no MERGE_HEAD and does not move the branch.

  Git checks the identity before the real merge (`builtin/merge.c`: "We are going to make a new commit",
  `git_committer_info(IDENT_STRICT)`), fails with exit 128 and changes nothing.

  After the engine's failure, the Changes view shows the merged content as if the person had staged it. A commit made
  from it is a plain single-parent commit: the merge parent is lost, so the next merge of that branch merges the same
  changes again. A retried merge, once the identity is set, is refused: "Your local changes … would be overwritten by
  merge".

  The same order breaks a `GIT_COMMITTER_DATE`/`GIT_AUTHOR_DATE` that Git reads and the engine does not (for example
  `2023-11-14T22:13:20`, with no zone). Then:
  - Git merges and commits.
  - The engine returns `Unsupported` "can't commit yet …" after the files and index have changed.
  - `merge_branch` also deletes ORIG_HEAD, the restore for "nothing was changed".
- **Evidence:** probe `g3-probes/g3-merge-identity.patch`, output in `g3-merge-identity.out.txt`. The probe builds two
  copies of one diverged history (side changes `a.txt`, main changes `b.txt`), then runs `merge_branch` through Git and
  through the engine.
  - **No identity** (user.name and user.email unset, `user.useConfigOnly=true`):
    - Git: `Err("Committer identity unknown … fatal: no email was given and auto-detection is disabled")`,
      `a.txt = "a\n"`, status clean, state files `[ORIG_HEAD]`.
    - Engine: `Err("Author identity unknown … fatal: unable to auto-detect email address")`, `a.txt = "a side\n"`,
      status `M  a.txt`, state files `[ORIG_HEAD, AUTO_MERGE]`, no MERGE_HEAD, no lock files.
  - **Date `2023-11-14T22:13:20`:**
    - Git: `Ok(())`, a clean merge commit.
    - Engine: `Err("Simple Git Desktop can't commit yet: GIT_COMMITTER_DATE is in a form that is not read yet …")`,
      flagged `Unsupported`; status `M  a.txt`, state files `[AUTO_MERGE]` (ORIG_HEAD removed).
- **Test gap:** every t5d merge twin runs with a full identity and a raw date (`native_dated`), so the tests never
  reach this order.
- **Fix direction:**
  - Resolve the committer and the author, and build both signatures (`identity::resolve` and `identity::signature`), in
  `merge_branch_run` before `land`. The place is after the fast-forward branch: Git checks only for a real merge, and a
  fast-forward needs no identity.
  - Pass the signatures into `finish_merge`.
  - Add a twin with no identity, and one with an ISO date that has no zone.
  - For cherry-pick (`pick.rs:312-317`), the late check matches Git's place. Git also fails after the files and leaves
    CHERRY_PICK_HEAD, which the engine writes at 257-258 before `commit_pick`. That path is fine apart from the
    unreadable-date `Unsupported` case: it can say "can't commit yet" while a pick is staged. Mentioning the stopped pick
    in that message would be enough.

## H2 (High, needs a race): a failed first checkout of a new submodule deletes files the engine never wrote

- **Where (202d98e):**
  - `crates/sgd_core/src/submodule_checkout.rs`, `write_new_files` (74-120). At 85-94 it pushes every path of the commit
    into `written.files`, before `prove_move` (97) and before the writer runs (106).
  - `crates/sgd_core/src/submodule_clone.rs`, `check_out_new_files` (440-487). At 475-478 it adds all those paths to
    `created.files`, whatever the result.
  - `Created::undo` (90-142) then calls `remove_file` (114) on each one.
- **What goes wrong:**
  1. `checked_folder` (204-243) checks that the submodule's folder is empty before the clone.
  2. The clone then runs over the network, for seconds to minutes.
  3. If another program (an editor, a build tool, a sync client) creates a file in that folder meanwhile, at a path the
     submodule tracks, the first checkout refuses: "untracked working tree files would be overwritten by checkout".
  4. The take-back then deletes that file: the path is in `created.files`, although the engine never wrote it.
  5. The error tells the person to "move or remove" a file that is already gone.

  The same list is used when the writer stops halfway, or when the index save fails after the writer kept a file
  "made by another program" (`worktree_writer.rs:1052`). In each case a file the writer explicitly left alone is
  deleted. Git's `submodule update` leaves untracked files alone when its checkout refuses.
- **Evidence:** probe `g3-probes/g3-submodule-take-back.patch` (a test appended to `tests/native_submodules.rs`), output
  in `g3-submodule-take-back.out.txt`. The test's progress callback writes `libs/lib/lib.txt` at the clone's first
  report ("Connecting", after `checked_folder`). Result:
  - `Err("error: The following untracked working tree files would be overwritten by checkout:\n\tlib.txt\nPlease move
    or remove them before you switch branches.\nAborting")`
  - `lib.txt after: None`, `folder after: Some([])`.
- **Test gap:** `a_failed_add_takes_back_exactly_what_it_made` and the S3/S7 take-back tests never have a file in the
  folder that the call did not write.
- **Fix direction:**
  - Record only what the writer created. On success that is `applied.written`. On a stop there is no such list today:
    `Stopped` (worktree_writer.rs:239) carries only notices, a cause and `changed`. Add the paths the writer created
    with `create_new` to it.
  - Do this after `prove_move`, never from the plan.
  - Alternatively, have `undo` compare each file's identity (file id, or size and mtime from the writer) before removing
    it.
  - Add the probe above as a test.

## L1 (Low): case twins written by two workers get the wrong notice

- **Where:** `native_write/worktree_writer.rs`. The twin notices are at 941 and 1016, the "made by another program"
  notice at 1052. `parallel_chunked` is at 1322.
- **What goes wrong:** On a case-insensitive disk, two paths of the branch that differ only in capitals can fall into
  different 32-file chunks (they sort apart). The worker that comes second gets `AlreadyExists` from `create_new`, so the
  person reads "was made by another program … shows as changed" instead of "differs only in capitals … was not written".
  Nothing is overwritten (safer than before W), only the wording is wrong.
- **Evidence:** by reading.
- **Fix direction:** fold the names of the planned writes once before chunking. Keep twins in one chunk, or mark the
  later twin up front.

## L2 (Low): the pinned removal walk is proven on NTFS only

- **Where:** `native_write/path_removal.rs`: `pin_folder` 443-465, `empty_pinned` 469-584, `PARALLEL_ENTRIES` 374.
- **What goes wrong:** On Windows the per-entry re-check was dropped in favour of the handle pin: the folder is opened
  without delete sharing, and that is taken to hold every folder above it. The tests
  (`a_held_folder_pins_itself_and_every_folder_above_it`, `a_big_folder_cannot_be_swapped_while_workers_empty_it`) prove
  this on NTFS. The code does not check the file system. On an SMB share served by a non-Windows server, or on
  WinFsp/FUSE-style drivers, the server or driver may not enforce the rename of an ancestor with open handles below it.
  On those drives the guarantee is unproven. ReFS (Dev Drive) is very likely the same as NTFS but is not tested.
- **Evidence:** by reading. Nothing was run on such a drive.
- **Fix direction:** read the volume's file-system name once per removal (`GetVolumeInformationByHandleW` on the pinned
  handle). Keep the pin-only walk for NTFS and ReFS, and use the per-entry checks elsewhere. Alternatively, record the
  assumption in `docs/` and the design note.

## L3 (Low): tests that claim more than they check

- `t5d_merge.rs`: every twin runs with `native_dated` (identity and raw date set), so "the answer … the index … must be
  the same" is never tested when the commit cannot be made. That is H1.
- `native_submodules.rs::a_failed_add_takes_back_exactly_what_it_made`: the name promises "exactly what it made", but no
  test has anything in the folder that the call did not make. That is H2.
- `network_clone_files.rs` `run_jobs` (214-268): the worker-panic test injects the panic before a block is taken
  (227). A panic inside `rewrite` (in-place write, 377ff.) is not covered: the serial redo would then report a
  half-rewritten file as "kept". A real panic there is unlikely, so this is a note only.

---

## Checked and fine

- **No Git launched.** Production code spawns only:
  - `hooks.rs` (`sh`, and `taskkill /PID … /T /F` on a hook cancel, by PID);
  - `process.rs`'s CLI runner, which refuses without an executable in native mode;
  - `diagnostics_report.rs` (OS version tools);
  - `speed_up.rs` (`/sbin/mount`).

  The other `Command::new` calls are inside `#[cfg(test)]`.
- **W (ac23a10, ba75b07):**
  - Each write converts the content first, then takes a second look, `remove_old` (with retry) and `create_after_delete`.
  - `AlreadyExists` makes it keep the file and add a notice.
  - On a full disk the notice names the lost old file.
  - The stat comes from the open handle.
  - The per-worker folder cache is flushed every 16 writes (asserted ≤ 16) and at each removal's root look. That leaves
    the accepted window of ≤16 files through a swapped junction.
  - `parallel_chunked` merges results by index and resumes worker panics, under the IndexTxn guard (index.lock and the
    private copy are removed on unwind).
  - Removals run before empty folders, and those before writes. Large files are written one at a time. Links are written
    serially on Windows. `entries < writes` gives `Stopped`.
- **S3 (ec7b0b9):**
  - The pin is a handle with share mode 3, backup semantics and the open-reparse-point flag.
  - A reparse point or a non-folder is settled as a link or file and never entered.
  - `anchor.holds` and `top_parent.unchanged` are checked before the pin is dropped.
  - Between the drop and `remove_dir`, only an empty folder or a junction itself can be removed.
  - On Unix, `delete_folder_checked` per entry is unchanged.
- **S3b (b6d8fea, b72e024):**
  - The parallel path applies only at ≥256 loose entries and never when a failpoint is armed (failpoints are
    thread-local).
  - Notes are merged in listing order, and a worker panic is caught by the caller.
- **W2 (84c2b03, 202d98e):** I checked the conditions of the approval:
  - one gate closure for the loop and the look-ahead;
  - `is_path_ignored` called on the caller thread only;
  - chunks keyed by case-folded folder;
  - a `Disk` per worker, with no state merged back (only answers);
  - an unreadable listing re-recorded in serial order;
  - when the look-ahead has no answer, `disk.look` is used as a fallback;
  - the twin test with two unreadable folders in different chunks.

  No writes happen during the proof, so a `.gitignore` change between the two looks only makes an answer unused.
- **IndexTxn (index_txn.rs):**
  - the lock is created through `lock_file::create_exclusive_with`;
  - `smudge_racy` compares racily clean entries the way `git add` reads them (conversion through the engine's
    converter), on files opened with `FILE_FLAG_OPEN_REPARSE_POINT`;
  - `warm_up` threads are bounded (4-64, 64 KiB buffers);
  - `add_trusted` writes through a detached index (no libgit2 work-tree scan), and only for ≥64 entries with the same
    spelling.
- **Merge refusals and state:** these are as before and twin-tested: ORIG_HEAD written first, AUTO_MERGE on refusals
  for staged changes, `keep_merge` on a hook refusal or an empty message, and a cleanup value checked before anything
  else.
- **Cherry-pick:**
  - CHERRY_PICK_HEAD and MERGE_MSG are written before `commit_pick`, so an identity failure leaves a visible pick, as Git
    does.
  - `stopped_after_commit` rewords a decline after an earlier commit of the same call.
  - Abort with a moved HEAD removes the sequencer and returns Ok, as Git does (Git's warning is not shown).
- **Pull (network_pull.rs):**
  - fast-forward only;
  - refuses unmerged files, MERGE_HEAD and CHERRY_PICK_HEAD before the fetch;
  - refuses a branch moved during the fetch, and declines `merge.autostash`, `submodule.recurse`,
    `merge.verifysignatures` and other `mergeoptions` by name;
  - ORIG_HEAD is written first (Git's order), the proof is made again under the index lock, and HEAD.lock is held with
    the symbolic reference checked;
  - the "halfway" errors name what was and was not changed;
  - hooks get `aborted` on every stop.
- **Fetch references (network_refs.rs, network_packed.rs):**
  - names that cannot be files, and case-confusable names, go to `packed-refs` under `packed-refs.lock`;
  - a failure after libgit2's commit names what was written and what was not;
  - with a reference-transaction hook, those names are declined before anything is written;
  - atomic and plain batching follow Git 2.56's announcements.
- **Clone staging sweep (network_stage.rs):** it removes only folders with a staging name, with a marker of ours that is
  unlocked and older than the first look. The removal is `remove_dir_all`, which on Windows neither follows links nor
  changes the attributes of hard-linked files (tested). Unmarked folders are only named.
- **Clone attribute pass (network_clone_files.rs):**
  - at most 8 threads, in blocks of 64;
  - results are kept by index, and jobs a worker never finished are redone serially;
  - every rewrite checks size and mtime and refuses links and reparse points.
- **Submodules:**
  - `checked_folder` and `checked_git_dir` refuse links (CVE-2024-32002);
  - the stage `.git` is renamed into `modules/<name>` only when the target does not exist, and the tree is adopted only
    then;
  - `undo` does not go through links;
  - `remove_empty_section` changes `.gitmodules`/config only under `config.lock`, with an exact header match.

  The one exception is H2.
- **Opening (native_open.rs):** `core.worktree` is accepted only when it names the folder the repository was found in.
  It is read from `config.worktree` only with the extension on, and declined by name when set only in a user or system
  file.
- **Workspace:**
  - Cancel is offered for stage, unstage and commit only in native mode, and the token reaches the engine;
  - the cherry-pick message after "Stash and cherry-pick" always names the stash;
  - pull notes are shown after success.
- **Network/auth:** this range changes no production code for TLS, SSH or credentials (0b85a48 is tests only, and they
  check that a Negotiate proxy never gets the Windows account). Proxy test logs record the scheme only.
- **Earlier findings:** the S3, S3b and W2 approval conditions in `remaining.md` hold in the code at 202d98e. The other
  fixes I read (submodule add undo, the racy LFS cache `5a1c66c`) are in place.

## Probe files

- `artifacts/nogit/g3-probes/g3-merge-identity.patch` and `.out.txt`: H1. Test binary `native_local_writes`, filter
  `g3_probe`.
- `artifacts/nogit/g3-probes/g3-submodule-take-back.patch` and `.out.txt`: H2. Test binary `native_submodules`,
  filter `g3_probe`.

Temporary folders from my runs were deleted. The folders from other agents' runs in %TEMP% were left alone.
