# F2 and F4: the reference store (design note for S0b, reftable reads and reftable writes)

By formats-ref, 2026-12-22. For the coordinator's review. No product code, no builds.

**Sources.** Our code: `nogit/main` at 17b313e5, searched again by name. libgit2 2.0.0: the copy vendored on
`nogit/formats-b` (067cfa04), `third_party/libgit2-sys/libgit2/`, read only. Paths starting with `src/` or `deps/` below
are in that folder; `R:` is `src/libgit2/refdb_reftable.c` and `S:` is `deps/reftable/stack.c`. Paths such as
`native_write/head.rs` are in `crates/sgd_core/src/`.

**How sure each statement is.** *Probed* = seen today in small disposable repositories, with Git 2.56.1 and a copy of the
existing probe program (libgit2 2.0; section 9). *Read* = from the source only. *From memory* = Git's own C source, which
is not on this machine.

## 0. The answer in one page

1. **Do not write reftable through libgit2's normal write functions.** Its table library (from the Git project) is good; the
   libgit2 layer above it has defects that lose data. Two were reproduced today:
   - **All references lost, HEAD included** (Windows): in a repository whose path has a non-ASCII letter, libgit2 sees an
     empty store. A fetch of one tag then replaced the whole store with a table holding only that tag (3.4, defect A).
   - **`Reflog::write` breaks the store for Git**: Git then aborts after nearly every write, `git pack-refs` fails, and two
     HEAD reflog entries disappeared silently (3.2).
2. **Recommendation for F4:** one added function in our vendored libgit2, "apply these changes as one table per
   store" (patch 9), called only by `RefStore`. It solves transactions, reflog writes, the HEAD compare-and-swap, the wrong
   HEAD log in linked worktrees and the time zone together. A second patch (11) fixes the Windows paths and is needed
   **before F2 opens any reftable repository**, because reads are wrong too.
3. **HEAD:** the approved rule works. After a switch has changed files, a refusal leaves files and index of the target and
   HEAD where the other program put it; switching again finishes it (probed with Git). **This differs from Git, which
   overwrites the other program's HEAD without a word** (probed).
4. **S0b can start whatever the F0 answer is:** it is a move of today's code and does not mention libgit2 2.0. It must wait
   for the merge lane's `integrate.rs`, `pick.rs` and `native_stash_apply.rs`, or leave those three for a last commit.
5. **Size:** S0b 2 days, F2 2.5 days, F4 6 days, F5's reference part 1 day: 11.5 days, against 9.5 in formats.md (section 7).

No release is affected: `format_not_read_yet` (`native_open.rs:234` on `nogit/formats-b`) refuses reftable on opening.

## 1. The seam (S0b)

### 1.1 The API

`crates/sgd_core/src/ref_store.rs`. One value per repository and worktree, made from an open `Repository` or, for reads that
have none, from a `RepositoryLocation`.

```rust
pub(crate) enum Backend { Files, Reftable }          // from extensions.refStorage, read once per handle

pub(crate) struct RefStore<'r> { repo: &'r Repository, common: PathBuf, git_dir: PathBuf, backend: Backend }

/// HEAD, ORIG_HEAD, CHERRY_PICK_HEAD, REVERT_HEAD, AUTO_MERGE, BISECT_HEAD. MERGE_HEAD and FETCH_HEAD are not here: they
/// are files in both backends.
pub(crate) enum RootRef { OrigHead, CherryPickHead, RevertHead, AutoMerge }

pub(crate) enum Value { Id(Oid), Symbolic(String) }
pub(crate) enum Expect { Any, Absent, Is(Value) }

impl RefStore<'_> {
    // reads
    fn head(&self) -> Result<HeadState>;                              // this worktree
    fn head_of(git_dir: &Path, common: &Path) -> Option<Value>;       // any worktree or submodule, no Repository needed
    fn root(&self, which: RootRef) -> Result<Option<Oid>>;
    fn log(&self, name: &str) -> Result<Vec<LogLine>>;                // newest first, with the backend's own key
    fn has_log(&self, name: &str) -> Result<bool>;
    // writes
    fn lock_head(&self, expected: &HeadState) -> Result<HeadGuard>;   // section 3.3
    fn update(&self, batch: Batch) -> Result<Applied>;                // values and log lines together
    fn set_root(&self, which: RootRef, id: Option<Oid>) -> Result<()>;
    fn drop_log_entry(&self, name: &str, key: LogKey) -> Result<()>;  // stash drop
    // files and stamps
    fn stamp_inputs(location: &RepositoryLocation) -> StampInputs;    // what stamp.rs, stash.rs and pool_stamp add
    fn lock_files(location: &RepositoryLocation) -> Vec<PathBuf>;     // lock_residue, lock_owner
    fn new_worktree(common: &Path, admin: &Path, head: &str) -> Result<()>;
}

pub(crate) struct Batch { edits: Vec<Edit> }
pub(crate) struct Edit { name: String, expect: Expect, change: Change, log: Vec<LogLine> }
pub(crate) enum Change { Set(Value), Delete, VerifyOnly }
```

Three choices worth your attention:

- **`update` takes its log lines from the caller.** Today libgit2 decides whether a log is written. Its rule skips no-op
  updates, which Git does log (`stay_on_branch`, `native_write/branches.rs:998`), so the engine already writes those by hand.
  `RefStore` gets one `should_log(name)` (`core.logAllRefUpdates`, the prefixes, or a log that exists).
- **`HeadGuard` is not always a lock.** With files it is today's `HeadLock`, with `HEAD.lock` held from `lock_head`. With
  reftable it holds only the expected value, and the final write compares it (3.3). Callers use the same code.
- **No atomicity is promised across worktrees.** A commit in a linked worktree changes the branch (main store) and HEAD's log
  (the worktree's store): two tables. Git has the same limit.

### 1.2 The files backend is today's code

| Moves to `ref_store.rs` | From |
| --- | --- |
| `HeadLock`, `LogEntry`, `now_line` | `native_write/head.rs` (whole file, 166 lines) |
| `HeadState::read`, `packed_entry`, `delete_ref`, `moved` | `native_write/refs.rs:24-211` |
| `update_ref` | `native_write/identity.rs:202-228` |
| `remove_log`, `StagedLog`, the temporary-name rename | `native_write/branches.rs:169-249, 563-590, 803-860` |
| `write_state_file` and `write_file`, for root references only | `integrate.rs:335`, `merge_state.rs:350-379` |
| `push_entry`, `drop_entry` | `native_stash.rs:123-223` |
| the "refs" parts of the stamp and the lock scan | `stamp.rs:71-75, 94, 102, 119`; `operations.rs:33-50` |

The functions keep their bodies, error texts and failpoints (`create:ref`, `switch:head`, ...). A move commit must show as a
move in `git diff --color-moved`; every change of behaviour is a separate commit.

### 1.3 Every reader and writer today

Owner marks: **[merge]**, **[refresh]**, **[core]** = being changed by that lane now, **[sha]** = formats-sha's file after F0,
**[mine]** = in my list. No mark = nobody's; **S0b needs your word to edit those**. "Today" says what happens on a reftable
repository if it were opened.

**Writers of HEAD (`HeadLock`)**

| Site | Use | Lock held over the files? |
| --- | --- | --- |
| `native_write/branches.rs:375-401, 437-441` | create a branch, also before the first commit | no |
| `branches.rs:531-534, 636-772, 888-898, 1428-1433` | rename, unborn rename, finish an interrupted rename | no |
| `branches.rs:1007-1012` | switch to the same branch (log line only) | no |
| `branches.rs:1094-1240` | **switch** | **yes** |
| `native_write/commit.rs:351`, `native_write/rewrite.rs:97, 169, 389` | commit, undo, squash | no |
| `integrate.rs:470, 616` **[merge]**, `pick.rs:889` **[merge]** | merge, cherry-pick and its abort | no: taken after the files |
| `network_pull.rs:273-371` | **pull, fast-forward** | **yes** |
| `submodule_checkout.rs:164-237` | **submodule update** | **yes** |
| `native_worktrees.rs:1015, 1038-1043` **[mine]** | worktree add writes HEAD, ORIG_HEAD and `logs/HEAD` as files | new folder |
| `network_native.rs:1479, 1498, 1553` **[sha]**, `submodule_clone.rs:409, 427` | clone, through libgit2 | new repository |

**Writers of references and logs**

- `native_write/identity.rs:211` `update_ref`: the single writer of branches, through `repo.transaction()`. **On reftable
  every branch write fails today**, not only the fetch (3.1).
- `native_write/branches.rs:122-131` (MERGE_AUTOSTASH to `refs/stash`), `169-249`, `647-697`, `803-860`, `1314-1440`.
- `native_write/rewrite.rs:66-141`: removes a log file (98), writes ORIG_HEAD (124-129).
- `native_stash.rs:123-223` **[mine]** (push and drop; they refuse reftable at 131 and 166), `native_stash_push.rs:281, 395-405`.
- `network_refs.rs:369-386` **[mine]** `write_clone_logs`, the only product use of `Reflog::write`; `401-535, 716-764` the fetch
  transactions; `965` the remote's HEAD.
- `network_packed.rs` **[mine]**: all of it is about files. Not used on reftable, where any valid name can be stored.
- `network_native.rs:1470-1565` **[sha]**: clone. Line 1565 deletes the `logs` folder, which on reftable deletes nothing.
- `native_worktrees.rs:451-465` **[mine]**: undoing a failed worktree add.

`push_entry` and `drop_entry` also refuse a `refs/stash` that is in `packed-refs` and an active `reference-transaction` hook. S0b
keeps both refusals; on reftable the first has no meaning.

**Root references written or deleted as files**

`branches.rs:93-97`; `commit.rs:381-390, 449`; `merge_state.rs:393-411` (ORIG_HEAD, AUTO_MERGE, CHERRY_PICK_HEAD);
`integrate.rs:253, 305, 368-376, 412, 445, 466, 588, 600-604` **[merge]**; `pick.rs:243-245, 261-265, 495, 602, 641, 709, 883`
**[merge]**; `native_stash_apply.rs:392` **[merge]**; `native_stash_push.rs:126-136`; `network_pull.rs:164-173`.
On reftable Git ignores such files, so a cherry-pick stopped by us would be invisible to Git, and Git's to us.

**Readers**

| Site | Today on reftable |
| --- | --- |
| `inventory.rs:355-380` (worktree list) | every worktree shows as an unborn branch `.invalid` |
| `native_write/guards.rs:246-281` `branch_uses` | finds no branch in use, so **deleting or switching to a branch checked out elsewhere would not be refused** |
| `parse.rs:192-215` `operation`; called at `native.rs:1053` **[refresh]**, `reads.rs:232` and `revisions.rs:100, 626` **[core]**, `cherry_pick.rs:49`, `stash.rs:134, 175`, `network_native.rs:1231` **[sha]** | a merge is seen, a cherry-pick or revert is not |
| `cherry_pick.rs:494-530`, `network_pull.rs:84` | the stopped pick is not seen |
| `stamp.rs:65-130` **[mine]** | nothing moves: the window does not refresh after a commit or fetch elsewhere |
| `stash.rs:24-37` **[mine]** | already has `reftable/tables.list` |
| `stash.rs:76-121` **[mine]** | declines reftable; without Git there is no second route, so the list is an error |
| `operations.rs:17-50`, `native_write/lock_owner.rs:440-573` **[mine]** | do not know `tables.list.lock` |
| `submodules.rs:211-235`, `submodule_details.rs:477-525`, `submodule_clone.rs:280, 326` | a submodule's HEAD is `.invalid`; its stamp never moves |
| `native_worktree_remove.rs:192, 320`, `native_patch.rs:1326`, `layout.rs:31` | read the HEAD file |
| `native.rs:424-450` `pool_stamp` **[refresh: check before editing]** | uses the HEAD file for `includeIf "onbranch:"`, so a pooled handle keeps the old branch's settings |
| `native_write/commit.rs:549` | right (through libgit2) |
| `checkout_watch.rs:184-215` **[refresh]** | right: it watches the whole Git folder except `objects`, index and fsmonitor. No change needed |

`crates/sgd_workspace` and `crates/sgd_app` read no reference files. No change needed, because they read files that stay files or go
through libgit2 or the command line: `sync_commits.rs:213-218` (FETCH_HEAD), `network_pull.rs:71` (MERGE_HEAD),
`submodule_native.rs:231, 354`, `revisions.rs:97-125, 617` **[core]**, `transport.rs:290` **[core]**.

**Lane conflicts at 17b313e5.** `merge` has uncommitted work in `integrate.rs`; `refresh` in `native.rs`. No other lane has
touched the unmarked files.

## 2. Reftable reads (F2)

Reads need no lock: the library re-reads `tables.list` and retries for up to 3 s when a table vanished (S:369-438).

**How to read another worktree's HEAD.** Opening a `Repository` per worktree would parse the configuration each time. Patch 9
therefore also exports a read function that takes a store folder and a name (`worktrees/<id>/reftable`, `HEAD`). The files
backend keeps reading one small file.

| Read | On reftable | Twin (Git writes, we read; then compare with Git's answer) | Why it fails today |
| --- | --- | --- | --- |
| HEAD of every worktree | record `HEAD` in the main store, or in `worktrees/<id>/reftable` | `git worktree list --porcelain`: on a branch, detached, unborn, a locked one, a missing folder | the HEAD file says `refs/heads/.invalid` |
| `branch_uses` | the same read | switch to and delete a branch checked out elsewhere: refused, as by Git; also during a rebase and a bisect (those stay files) | finds nothing |
| Root references | records of the worktree's own store | `git for-each-ref --include-root-refs` | looks for files |
| Operation state | CHERRY_PICK_HEAD, REVERT_HEAD from records; MERGE_HEAD, `sequencer/`, `rebase-*` stay files | conflicts of merge, cherry-pick (one, several), revert, rebase; in main and linked worktree | picks and reverts are not seen |
| Stash list | log records of `refs/stash` | `git stash list --format=...`, with dates in `+0530` and `-0330`; 0, 1, 50 entries; after `git stash drop stash@{1}` | declines |
| Lock scan | `reftable/tables.list.lock` and `*.ref.lock` of both stores | a planted lock is reported; a new table is not | not looked for |
| Refresh stamp | `file_stamp` of `tables.list` of the main store and of each worktree's | for each of `git commit`, `update-ref`, `switch` (main and linked), `fetch`, `stash`, a conflicted pick: the stamp moves; for `git status`: it does not | nothing moves |
| `includeIf "onbranch:"` | add `tables.list` of this worktree to `pool_stamp` | `git switch` elsewhere, then `user.name` equals `git config user.name` | the handle is reused |

- The stamp is coarser than with files: any reference update moves "references", "HEAD" and "worktrees" together, and so does
  compaction without a change. The result is one extra refresh, never a missed one.
- libgit2 itself evaluates `onbranch:` correctly in both worktrees when it opens (probed with a linked worktree).
- **Time zones are read wrong** without a patch: Git stores `+0200` as the number 200; libgit2 takes 200 minutes, +0320 (R:1512;
  the write side is probed, 3.4 C). This affects the dates in the stash list.
- **The path defect (3.4 A) must be fixed first:** in a folder named `prö` every read says "no HEAD, no branches" without an
  error (probed).

## 3. The hard decisions for F4

### 3.1 Transactions

**Facts.**
- The backend has no `lock` and no `unlock`: `/* TODO: transaction API */` (R:1866). `git_refdb_lock` then fails with "backend
  does not support locking" (`src/libgit2/refdb.c:427-439`). Because `update_ref` uses a transaction too, commits, branch
  creation, undo and stash fail as well as the fetch.
- With files, a libgit2 transaction is all-or-nothing only while locking. The commit goes through a hash map, writes one
  reference after another and returns at the first error (`src/libgit2/transaction.c:349-365`): a full disk in the middle leaves
  some references moved. A table does better, since it appears with one rename.
- `reftable_stack_add` locks, reloads, calls back, and commits (S:677-741). A comparison made in the callback is therefore a
  true compare-and-swap.

| Option | For | Against |
| --- | --- | --- |
| **T1** `lock`/`unlock` in the backend; collect, write the table at the last unlock | callers unchanged | `unlock(success = 0)` means both "unchanged" and "abandoned" (`transaction.c:355-360, 388-393`), so an abort in the middle cannot be told apart; `reflog_write` inside a transaction (350-353) waits for its own lock and fails after 100 ms; no way to say "write only a log line" or "only if HEAD is X" |
| **T2** a "commit all" operation in `transaction.c` | small, could go upstream | still no HEAD check, log-only lines or log deletions; changes the files path too |
| **T3** one new function: apply a list of edits as one table per store | says exactly what `Batch` says; the files path stays untouched; replaces patch 10 and defects B, C, D below | about 350 lines of C of our own; not general enough for upstream |

**Recommendation: T3 (patch 9).** For each edit: name, expected value (any, absent, id or symbolic), new value (id, symbolic,
delete or only verify), log lines to append, log keys to delete. Steps: group by store; lock all stores
(`reftable_stack_addition_new`), always in the same order; compare all expected values and check name conflicts
(`refs/heads/a` against `refs/heads/a/b`); write one table per store with min = max = next index; commit store by store, the one
with the branch first, HEAD's log second. A failure before the first commit changes nothing.

- If the second store's commit fails (a linked worktree), the branch has moved and one line is missing in HEAD's log. The
  function reports it as "done, log not written", not as a failure.
- If the table is committed but the reload or the compaction after it fails, libgit2 reports a failed write (S:824-841). Ours
  must report success, else a commit that was made is shown as failed and made twice.
- The fetch's "all or nothing" becomes real: 1,000 references are one table and one rename.

Keep the `transaction()` route for files. Changing it is not needed for F4.

### 3.2 `Reflog::write` and `UINT64_MAX`

**What it does.** When the log has entries, it deletes each at its old index, appends all entries again numbered from the highest
index **of this log** + 1, and declares the table as covering `UINT64_MAX` to that number (R:1597-1632). The minimum is there
to pass the check "minimum must not be below the next index" (S:931-934).

**Why that breaks Git later.**
1. **The index runs backwards.** The next index is the last table's maximum + 1 (S:973-980). If the log is older than the rest of
   the store, that maximum is too low, for every writer, Git included.
2. **Compaction fails.** It takes the minimum of the first and the maximum of the last table (S:997-998) and refuses a reference
   outside them (`deps/reftable/writer.c:365-368`), an "API error". Compaction runs after the commit, so the write is done but
   reported as failed (S:838-841); Git treats that error as a bug and aborts.
3. **Entries are lost.** A log entry's key is (name, index). When the backward index reaches a number already used, the new entry
   replaces the old one. The library allows this on purpose (`writer.c:451-459`).

**Probed**, in four of four repositories where a branch had an old log and 6 to 12 later updates had been made:
- `tables.list` ends with `0xffffffffffffffff-0x00000000000c-....ref`; Git's next table is `0x0d` although `0x15` was in use.
- Git: `Assertion failed: ret != REFTABLE_API_ERROR, file refs/reftable-backend.c, line 1689`, exit 127, on `update-ref`,
  `branch -D` and `commit`, although each was carried out.
- `git pack-refs`: `error: unable to compact stack: misuse of the reftable API`, exit 255. It does not repair the store.
- After eight commits the indices had caught up and Git worked again, but **two HEAD log entries were gone** (13 expected, 11
  there).
- `git refs verify` reported nothing at any time, so **it cannot serve as the only oracle**.
- When the log is the newest thing in the store, nothing goes wrong. This explains why the first spike saw it only once.
- A repair exists: `git refs migrate --ref-format=files` worked on a damaged store. Lost entries stay lost.

**The fix.** The engine never calls `Reflog::write` on reftable; patch 9 writes logs correctly:
- append: one record at the next index;
- delete (stash drop): one deletion at the entry's own index, and the next newer entry written again **at its own index** with
  its "old" id corrected. Git does correct it (probed: drop the middle one of three, then migrate to files and read the log), as
  our files code does (`native_stash.rs:199-211`);
- clone: the references are written with the right lines at once, so there is nothing to correct afterwards.

Also take **patch 10** (four lines in R:1597-1610: minimum = next index, new entries numbered from there) so that a later caller
cannot fall into this. It is worth reporting upstream; that is the owner's decision. `reflog_delete` and `reflog_rename` have
related faults (they use element 0 of an empty list, R:1691 and R:1757, and an index below the next one): never call them.

### 3.3 The HEAD lock

**What Git does (probed on files and reftable, with the same result).** `git switch` checks, writes files and index, and only
then updates HEAD, **with no expected old value**. A hook that moved HEAD to `other` between the two was overwritten: exit 0,
"Switched to branch 'target'", HEAD = target. If Git cannot get the lock at that point (`HEAD.lock` with files, or
`tables.list.lock` with reftable), it stops with `fatal: unable to update HEAD`, exit 128: **files and index are the target's,
HEAD is the old branch**, and everything shows as staged changes. `git switch target` again finishes it. With reftable Git
ignores a `HEAD.lock`.

**Options for reftable**

| Option | Consequence |
| --- | --- |
| H1 hold `tables.list.lock` over the files | every reference update in the repository, a fetch in a terminal included, fails after 100 ms while a long switch runs |
| **H2 (approved)** check, write files, then lock, compare and write | a refusal can come after the files changed |
| H3 overwrite as Git does | equals Git; silently discards another program's move of HEAD |
| H4 on refusal, put the files back | a second write over files that others may have edited; unsafe |

**Recommendation: H2**, with these rules:

1. Check HEAD first, as today, before any lock.
2. Take `index.lock`, prove the files, then **check HEAD again just before the first file is written**. While `index.lock` is held,
   every competing `git switch`, `commit`, `merge` or `reset` fails. What remains is a program that moves only HEAD:
   `git symbolic-ref`, `git switch -c`, `git branch -m` of the current branch, or anything between the index rename and the
   HEAD write (one hook call).
3. After the index is saved, apply one batch: HEAD from expected to target, with the log line, compared under the store's lock.
4. Compare **HEAD's own value** (the branch name, or the detached id), as today; not the old branch's tip. A commit that
   arrived on the old branch is not harmed by leaving it.
5. If HEAD already names the target, accept it and write the log line. The wanted state is reached.

**What a refusal means then**

| | After a refusal |
| --- | --- |
| Files and index | the target's |
| HEAD | where the other program put it |
| Status | the difference between the two branches, staged |
| Risk | a commit now would put the target's content on the other program's branch. The message must say so |
| Way out | switch to the target again: accepted, because the index equals the target (probed with Git; ours needs the twin) |
| Hooks | `reference-transaction aborted`; no `post-checkout` |
| Merge state files | not cleared (`leave_branch_state` runs only after success) |
| A branch just made from a remote one | stays, as today |

Proposed text, next to today's `moved_to` (`branches.rs:1224`), whose "HEAD still names" would be untrue here:
"The files and the index are now those of '{name}', but another program moved HEAD to '{now}' meanwhile, and it was left there.
Do not commit yet: switch to '{name}' again to finish, or to '{now}' to go back."

The same state arises if the store's lock is still taken after 100 ms. There HEAD is unchanged, Git ends the same way, and
today's text is right. I would retry for up to 1 s there, since the files are already changed (Git gives up after 100 ms).

**Pull.** The branch is compared with its old id (`network_pull.rs:365`), as Git does (from memory). HEAD's name goes in as
`VerifyOnly` in the same batch for the main worktree. In a linked worktree HEAD is in the other store: verified while both
locks are held.
**Submodule update.** Git overwrites HEAD here too. Same rule and same difference as for the switch.
**Merge, cherry-pick.** They already take the lock after the files (`integrate.rs:607-624`), so nothing changes.
**Files backend.** Stays as it is: `HEAD.lock` over the whole switch. The rule applies to reftable only.

### 3.4 Other defects found in libgit2's reftable layer

| | Defect | Evidence | Fix |
| --- | --- | --- | --- |
| **A** | **Windows, path with non-ASCII letters: the store looks empty, and a write can replace it.** The library calls the C runtime's `open` and `unlink`, which take the path in the system's code page, while lock and rename use libgit2's own UTF-8 functions (`deps/reftable/system.c:30, 120, 217` against S:113, 391 and `blocksource.c:139`; `reftable-system.h` maps neither). "File not found" means "empty store" (S:115-121, 391-402) | **probed**: in `prö`, a fetch of one tag left `refs/tags/z` as the only reference; HEAD and `main` were gone. A fetch of a branch failed, only because it looks HEAD up first, and left a temporary file | **patch 11**: map `open` and `unlink` to `p_open` and `p_unlink` in `reftable-system.h`. Plus a guard in `RefStore`: if `tables.list` is not empty but the store has no tables, refuse |
| **B** | Linked worktree: a commit writes HEAD's log line into the **main** worktree's HEAD log. One table for the branch's store takes both lines (R:954-971) | **probed**: `git reflog` in the main worktree showed the other's two commits, its own lacked them | patch 9 (HEAD's line goes to the worktree's store) |
| **C** | Time zone stored in minutes instead of hhmm (R:433, R:1512) | **probed**: written at +0200, Git shows `+0120` | patch 9 for writes, two lines (patch 12) for reads |
| **D** | An update to the same value writes no log line (R:849-879) | read | patch 9 |
| **E** | Pattern search starts at the wrong place: `git__strndup(glob, glob - pos)` has its operands swapped (R:772), so names that sort before `*` can be skipped (a remote `#x`). The function returns 0 even after an error (R:797) | read | two lines (patch 12) |
| **F** | A failed reload leaks the store and its open tables (R:172-177) | read | one line (patch 12) |
| **G** | The settings `reftable.*` and `core.sharedRepository` are not read | read | patch 9 takes them as options from `RefStore` |

Patches 11 and 12 and defect E matter for F2 already.

## 4. Concurrency with a running Git

**Writers.** One lock file per store, created exclusively; the wait is 100 ms, only for "exists" (`system.c:115-142`), as Git's
default. After that `LockHeld`, with the existing message and nothing changed. `RefStore` should honour
`reftable.lockTimeout`. We never delete a lock we did not make; `lock_owner.rs` only learns to name it. The switch's owner
file stays, together with `index.lock`; there is no `HEAD.lock` to mark.

**Readers.** No lock. On Windows the library cannot use its shortcut (no inode number, S:487-491, 580-603), so each access reads
`tables.list` again: one small file read per reference lookup. Code that looks up many references should iterate once.

**Deleting tables on Windows.** The library maps a table and closes the file handle. Probed on this Windows 11 with NTFS:

| Reader has | Delete the file | Replace it by rename | Remove its folder |
| --- | --- | --- | --- |
| the handle open, shared for reading and writing only | fails (32) | fails (5) | fails |
| **the handle closed, the view mapped (this library)** | works | works | works |

So an idle handle in our pool (kept up to 30 s, `native.rs:379-380`) does not stop Git from compacting or deleting, or us from
removing a worktree. **Not verified** on Windows 10, on FAT or on a network share, where a mapped file may refuse deletion. The
library allows for that: failures to delete are ignored (S:1501-1511), and a reader that later closes a dropped table deletes
it (S:180-198, 319-336). The remaining risk is worktree removal, so `native_worktree_remove.rs` should close the pooled handles of
that worktree first. One line, harmless elsewhere.

**Compaction.** Ours runs after a write: it locks the list, then the tables, releases the list, merges, takes the list lock again,
checks that its tables are still listed, renames, and deletes the old ones (S:1166-1530). Git's does the same, being the same
library. If both run, one gets "locked" or "outdated", which is not an error. Recommendation: leave automatic compaction on
with Git's factor (`reftable.geometricFactor`). Without it, every commit would leave a table for Git to clean up.

**Crash.** Before the rename of `tables.list`: a leftover lock and an unlisted table; the lock is reported as today's
`index.lock` is. After it: the write is complete.

**Twins for this section** (functional, small counts by day):
- Git runs `update-ref` in a loop beside our batches; afterwards every reference holds its last successful writer's value, the log
  has one line per success, every refusal changed nothing. Check values and log lines, not only `refs verify` (3.2).
- A lock planted by the test: refused, nothing changed; gone after 50 ms: succeeds.
- `git pack-refs` in a loop while we read the whole list: always complete.
- A pooled handle is open while Git compacts, and while we remove that worktree: no table or folder is left.

## 5. Twins

Each runs on files and reftable; the SHA-256 kinds come from S0c. Oracle: Git 2.56.1. The engine works on one copy, Git on the
other, then: `for-each-ref --include-root-refs`, `reflog show --all` with raw dates (time normalized, **zone compared**),
`symbolic-ref HEAD` in every worktree, `status --porcelain=v2`, `fsck --strict`, `refs verify --strict`, and **three further Git
writes plus `pack-refs`, all exit 0**. That last step is what finds damage of the 3.2 kind.

| Phase | Cases (all fail on reftable today) |
| --- | --- |
| F2 | the table in section 2, plus **a repository path with `ö` and with a letter outside the code page** |
| F4 | commit (also first, amend, detached, in a linked worktree: both HEAD logs); branch create, delete, rename (also of the current one, to a name inside itself, with a log); switch (also same branch, from a remote branch, HEAD moved before the files, HEAD moved after them, HEAD already at the target, store lock held at the end); undo, squash; merge and pick with conflict, continue, skip, abort, and Git continuing ours and we Git's; stash push, apply, drop of the first, middle and last entry; worktree add, remove, failed add; submodule update |
| F4 | no log wanted (`core.logAllRefUpdates=false`), and a log that exists despite it |
| F4 | an old log in a store that has moved on (3.2) for every operation that touches a log |
| F5 | fetch with new, moved, forced, pruned and tag references; one refused reference changes nothing; clone; remote HEAD |

Names that could not be files on Windows (`aux`, `Main` beside `main`) are stored on reftable; the fetch twin compares them too.

## 6. Speed cells (night only; none run)

Against Git 2.56.1, on fixtures with 10 and 10,000 references, reftable: branch list; the stamp of a refresh with 1 and 20 worktrees;
HEAD of 20 worktrees; commit; branch create and delete; switch between equal trees (the reference part); fetch of 1,000
references; stash list with 50 entries. **Files, before and after S0b**: the same cells, to show the move costs nothing.

What I expect to matter, from reading: each nested lookup in libgit2's write path opens the store a second time, because the first
is in use (R:172-190 with R:924-935). Patch 9 avoids that.

## 7. Steps and size

Each line is one commit; each must build and pass the focused tests alone.

**S0b, files only, no behaviour change: 2 days** (formats.md: 1.5; the sites of 1.3 are in 33 files)
1. `ref_store.rs` with `head.rs`, `refs.rs` and `update_ref` moved in; old names re-exported.
2. `head()` and `head_of()`: inventory, guards, submodules, worktree removal, layout, patch.
3. `root()` and `set_root()`: commit, branches, merge_state, stash push, pull; `operation` and the pick reader.
4. Logs: `log`, `has_log`, `drop_log_entry`; stash and rename use them.
5. `stamp_inputs` and `lock_files`: stamp, stash stamp, lock scan, pool stamp.
6. `update(Batch)` over today's transaction; branches, rewrite, commit and fetch call it.
7. The three merge-lane files, after that lane is merged.

**F2: 2.5 days**
1. Patches 11 and 12, each with a test that fails before it. **Reftable stays refused until this commit is in.**
2. The read function of patch 9; HEAD of every worktree; `branch_uses`.
3. Root references and the operation state. 4. Stamp, pool stamp, lock scan. 5. Stash list.
6. Open reftable for reading; every write refuses by name.

**F4: 6 days** (formats.md: 5)
1. Patch 9, tested directly against Git (1.5 days). 2. Patch 10.
3. `update` on reftable: commit, branch create and delete, undo, squash (1 day).
4. `HeadGuard` on reftable: switch, pull, submodule update, with the new text (1 day). 5. Rename (0.5).
6. Root references: merge, pick, stash apply (0.5). 7. Stash push and drop (0.5). 8. Worktree add and remove (0.5).
9. The concurrency twins (0.5).

**F5, reference part: 1 day.** Fetch as one batch, without `network_packed`; clone, remote HEAD.

## 8. If the answer is to stay on libgit2 1.9.x (Route A)

| Holds unchanged | Changes |
| --- | --- |
| Section 1 (S0b) completely: worth doing even if reftable never comes, because it puts the reference files in one place | Section 2's reads come from our own table reader; the table of what to read and the twins hold |
| 3.3, the HEAD rule, the message, the consequences | 3.1 and 3.2: the patches fall away. Our writer follows the same rules: one table per store, min = max = next index, commit before reporting |
| Section 4's protocol and Windows results; our writer must also map and close, or share for deletion | 3.4: A to G do not arise (`std::fs` takes Unicode paths), but all seven stay as twins |
| Sections 5 and 6 | Sizes as in the first design: F2 7 days, F4 12 days; S0b still 2 |

With Route A libgit2 1.9 cannot find a branch in such a repository at all, so every libgit2 call that resolves a name itself
(revision parsing, `head()`, `reflog`) must go through `RefStore` first. That search has not been made.

## 9. Differences from Git, and what is not verified

**Would differ from Git**
1. **Switch and submodule update: refused when HEAD was moved during the operation; Git overwrites it.** By the approved rule.
2. Pull: also refused when HEAD's **name** changed during the pull. As today with files.
3. After the files are written, we would wait up to 1 s for the store's lock; Git waits 100 ms (`reftable.lockTimeout`). Proposal.
4. A fetch changes all references or none. Git can write some and report the others. As today with files.
5. Table file names, block layout and the moment of compaction may differ. Content is the same.
6. If the reload or compaction after a finished write fails, we report success; Git aborts.

**Not verified**
- Patches 9 to 12 are designs; nothing was built, and no test of ours ran.
- Defects D, E, F, G and the read half of C are from reading only.
- The statement about Git marked "from memory": that a fast-forward compares the branch's old value.
- The order in which Git commits the two stores of a linked worktree.
- Deleting mapped tables on Windows 10, FAT and network shares; anything on macOS and Linux.
- That our own switch finishes from the refused state (probed with Git only).
- That patch 11 is complete for paths over 260 characters.
- All speed statements.

**Questions for the coordinator**
1. May S0b edit the files without an owner (section 1.3)?
2. Difference 1 is approved in principle. Is the text in 3.3 acceptable, and the 1 s wait (difference 3)?
3. Should defects A, B, C and `Reflog::write` be reported to libgit2? The owner would have to do that.

**How the probes were made** (to repeat them as tests): repositories with `git init --ref-format=reftable` and three commits,
own `GIT_CONFIG_GLOBAL`, no system configuration, all in a temporary folder.
- A: the same repository as `plain`, `prö` and `pröbe-Ж`; `formats-probe-20 refdb`, then `fetch <repo> <plain>
  refs/heads/main:refs/tags/z`; `git for-each-ref`.
- 3.2: `git branch probe-a HEAD~1`, two logged `update-ref` on it, then 6, 7, 9 or 12 logged updates of other branches;
  `formats-probe-20 refwrite`; then `git update-ref`, `branch -D`, `pack-refs`, eight empty commits, `git reflog`.
- 3.3: a `reference-transaction` hook that at `preparing` for HEAD runs `git symbolic-ref HEAD refs/heads/other`; and lock files
  made by hand.
- Stash drop: three stashes, `git stash drop stash@{1}`, `git refs migrate --ref-format=files`, `logs/refs/stash`.
- B: `formats-probe-20 write` in a linked worktree, then `git reflog` in both. C: `git reflog --date=raw`.
- Windows: a script that maps a file with and without its handle open, then deletes, replaces and removes the folder.
