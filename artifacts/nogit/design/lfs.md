# Git LFS without git-lfs and without Git

Design note, 2026-12-23, lane `lfs`, from `0b1a9348`; approved the same day with the changes of section 10, which win over the older text. **R** = run here (git-lfs 3.0.2, Git 2.56.1, a local logging
server, disposable repositories), **S** = read in our source, **M** = only remembered.

## 1. What is true today

- **Our push runs `.git/hooks/pre-push` through `sh`, in `push_negotiation`, before the pack (S, `network_native.rs`).** With git-lfs's hook that is
  `git lfs pre-push`: the app then starts Git and git-lfs indirectly. Without git-lfs on the PATH the hook ends with 2 and the push fails (R, with Git).
- **Without that hook nothing is checked:** Git pushed a pointer, exit 0, no LFS request (R). Our clone installs no hook (S), so our push of a commit with
  pointers made elsewhere does the same. This hole exists now, before any staging.
- git-lfs writes its four hooks as a side effect of the clean filter (R), not of a clone (R). An own `pre-push` stays, silently (R).
- `post-checkout`, `post-commit`, `post-merge` also call `git lfs`. In worktree add a failing `post-checkout` is reported as an error (S).

Checked again with git-lfs 3.8.1 on 2026-12-25: 38 odd pointers give the same answers, and the tests that compare with git-lfs (`native_lfs_*`,
`native_status_lfs`) pass with it. No difference between the two versions was found; what only this table says was not run again.

| git-lfs 3.0.2 (R) | We |
| --- | --- |
| Clean passes a pointer through byte for byte: CRLF, no last newline, blank lines round it, the old `hawser` version, `ext-0-...`. With an unknown key it is content. An empty file is an empty blob | the same |
| Smudge of a missing object: exit 2, Git stops; `GIT_LFS_SKIP_SMUDGE`, `lfs.fetchexclude`, `lfs.skipdownloaderrors`: the pointer is written, exit 0 | the same, with a notice; the stop comes before anything changes |
| Smudge checks the stored object's **size only**: same size, wrong bytes are written to the working file | SHA-256 checked: refused by name |
| Pre-push refuses a missing object, or one with a wrong size. **Same size, wrong bytes: uploaded, exit 0** | SHA-256 checked before the upload: refused by name |
| Pre-push reads every small blob of the new commits, whatever the attributes say, and not only the tip | the same |
| It leaves out what `refs/remotes/<remote>/*` has: after one incomplete push the next one checks nothing | the same (a difference would block people Git lets through) |
| An object missing here but present on the server: allowed | the same |
| Locks: 404 is ignored; another person's lock on a pushed file stops the push only with `locksverify=true`, else a warning | the same, the warning as a notice |
| Redirect to another host: `Authorization` dropped, **the batch answer's other headers (`X-Secret`) sent along** | all of the batch's headers dropped |

`.lfsconfig`: ignored as unsafe (R): `storage`, `concurrenttransfers`, `basictransfersonly`, `setlockablereadonly`, `<url>.locksverify`, `http.*`,
`credential.*`, extension and custom transfer programs. Honoured (R): `url`, `<url>.access`, `skipdownloaderrors`, `allowincompletepush`. Not reported as ignored, effect not
seen: `pushurl`, `fetchinclude/exclude`, `remote.<n>.lfsurl`. Order: working file, index, HEAD; the person's own configuration wins.

## 2. The order of opening

**May staging open before upload exists? Only behind step 0.** Each step is useful alone, and what is not open stays refused by name.

0. **Push guard.** In `push_negotiation`, after the lease and fast-forward checks, before `mark_pack_sent`: walk the new commits (not in `refs/remotes/<remote>/*`) and
   collect pointers from blobs up to 1024 bytes. Any pointer: refused, naming the files; nothing sent. It covers push, publish and rewrite, which share `Engine::push` (S). It closes
   today's hole. Price: until step 4 a person with git-lfs and its hook, for whom the push works today, is refused too (question 1).
1. **Read-only local.** The unstaged comparison: Git shows two pointers as text (R). Pure computing, nothing stored.
2. **Smudge and clean from the local store.** Switch, pull, merge, pick, stash, worktree add when every object is present, else refused before the first change; then staging.
   The first staged LFS file also writes git-lfs's hooks where none exist (as R), because a later `git push` in a terminal would otherwise publish pointers alone.
3. **Download** what the store lacks, before the first working file changes. A clone writes pointers first, as now, then downloads and replaces those still untouched.
4. **Upload.** Replaces the refusal of step 0. Git-lfs's own hook text (exact match with the known versions) is then not run, ours does its work; any other hook runs as
   today, and ours checks as well. The same for the three `post-*` hooks once step 5 does the read-only bit.
5. **SSH** (`git-lfs-authenticate`), lockable files read-only (R: set after a commit; a file is made writable by locking, which we do not offer), `lfs.storage`, alternates' stores.

## 3. The danger: rules and their proofs

1. **Clean:** copy the file into `lfs/tmp` while hashing, flush, rename to `objects/aa/bb/<oid>`, flush the folder; only then write the blob and the index. The oid is that of the bytes copied, so an
   edit in between can't mismatch. An object already there is trusted only after its hash is checked; a wrong one is replaced by the good copy.
2. **A replaced or removed working file may be the only copy.** "Unchanged against its pointer" is not enough: if the store lacks the object (or has another size), the file is stored
   first (rule 1), and only then may the writer delete it. git-lfs does not do this (M).
3. **Smudge:** all objects of a move are present and hashed before the first file changes; hashed again while written. A mismatch then is a named failure, and the old content is in the store by rule 2.
4. **Download:** to `lfs/tmp`, size and SHA-256 checked, flushed, renamed. A pointer whose size is not the object's is refused.
5. **Upload:** a success needs, for each object, a hashed upload accepted by the server and its `verify`, or the server's answer without an upload action (it has it). A missing entry, an extra one, an
   unknown transfer or an error for one object stops the push before the pack.
6. We never delete an object from the store. Failpoints at each step, and a kill between any two, must leave the content in the working file or the store.

## 4. Seams

New `crates/sgd_core/src/lfs/`: `pointer.rs` (from `native_lfs.rs`), `store.rs`, `filter.rs`, `outgoing.rs`, `settings.rs`, `batch.rs`, `http.rs`, `upload.rs`, `hooks.rs`.

- **`native_convert.rs`: `plan()` keeps answering `Err(Unconverted)` for `lfs`.** A new `plan_with_lfs()` is called by each reader when it is opened, so a reader nobody looked at stays
  closed. Order as Git: in, clean then line ends on the pointer; out, line ends then smudge.
- `staging.rs`: `store_file`, `refuse_filtered_staging`. `worktree_guard.rs`: the proof collects objects and rule 2. `worktree_writer.rs`: `write_in_place_with` takes bytes **or** a stored object to stream;
  `written_size` is the pointer's size. `guards.rs`: `refuse_attribute_files_naming_filters` lets `filter=lfs` alone through. `native_patch.rs`: step 1.
  `network_native.rs`: one call. `network_clone_files.rs`: step 3. Each owner is told before an edit.

**HTTP.** `ureq` 3 with rustls and the system's verifier is in the app for the update check (S). Proposal: `sgd_core` uses the same crates: no new package in `Cargo.lock`, only a new edge
(question 2). libgit2's HTTP is not callable for this. Not covered by ureq: the Windows account (NTLM, Negotiate), refused by name. A certificate the person trusted by
fingerprint needs a verifier of our own through ureq's connector (to be proved by the first build).

## 5. Security

- Settings go through `check_remote` and `proxy_for` unchanged: `sslVerify=false`, client certificates, CA files and unusable proxies stay refused.
- A sign-in comes from `candidates()` for exactly the scheme, host and port asked. No automatic redirects: at most 3 by hand, never https to http, all credentials and batch headers dropped on
  another origin. For an `href` on another origin only the batch's headers are sent; git-lfs asks for a new sign-in there after a 401 (R), we stop with a named error.
- `lfs.url` from `.lfsconfig`: http(s) only, never http when the remote is https; another host is named in the sign-in dialog. `file:`, `ssh:` and custom transfers from it are refused.
- Limits: batch answer 4 MB, 100 objects a batch, error text 1 KB and cleaned, headers 32 (none that HTTP itself needs, no line breaks), a download ends at the pointer's size. Paths only from 64 lower-case hex digits.
- Tokens, `href` queries and headers never appear in errors, traces or notices.

## 6. Memory, Cancel, progress

Streams in 1 MB pieces, never a whole file; at most 3 transfers and one large hash at a time. A test caps memory with a sparse file of several GB. Cancel is asked per piece and wakes a waiting
socket; it leaves only a file in `lfs/tmp`. After an upload a cancelled push leaves unused objects on the server, as git-lfs does. Free space is checked before a download. Progress: "Uploading/Downloading LFS objects", bytes.

## 7. Stays refused by name

Pointers with extensions when written out, `lfs.extension.*`, custom transfer programs, `lfs-standalone-file` (git-lfs copies objects into a remote that is a folder, R; a later step), tus,
the pure SSH protocol, other filters, line staging of LFS files, a merge of two changed LFS files (a conflict of pointers, as Git; a twin test decides).

## 8. Tests

Twin tests beside git-lfs: pointer bytes, store tree and modes, index, working files, status of Git afterwards; each row of section 1. A Rust test server that logs, with faults: wrong hash, short, long, endless,
500, 401, redirects, missing and extra objects, silence. The push: after every fault the server's reference has not moved. Proof of the rule "no program": a `git` and `git-lfs` first in PATH that fail and record.
Not testable here: Windows and macOS (CI), real GitHub or GitLab servers, git-lfs newer than 3.0.2.

## 9. Questions

1. Step 0 refuses everybody's push of new LFS commits until step 4 lands. Recommended, if no build is released in between; otherwise the hook keeps running and step 0 applies only without it.
2. `ureq` and `rustls` as dependencies of `sgd_core`?
3. `filter=lfs` with no `filter.lfs.*` configured (git-lfs never installed): Git stores the raw file (R). Recommended: LFS all the same, because the goal is to work without the program. It differs
   from Git: a Git without the setting then shows such files as changed. If `filter.lfs.clean` names anything but git-lfs: refused.
4. `allowincompletepush` from a cloned `.lfsconfig`: git-lfs honours it (R). Recommended: only from the person's own configuration.

## 10. Decided (coordinator, 2026-12-23)

- **Order: 0, 1, smudge from the local store (2), download (3), upload together with staging (4), then 5.** No state in between lets anybody make pointers that can't be uploaded.
- **Step 0 refuses only where nobody would upload:** no `pre-push` hook, one Git ignores (not executable), or one that names git-lfs nowhere we can see (itself, or one level down: a file it
  starts, `pre-push.d`, husky, lefthook, pre-commit). A hook that calls git-lfs runs as in Git, and its exit code decides. A pointer anywhere in the history of the remote-tracking branches is
  not new. The text does not say that files are missing, because only the server knows.
- **Step 4 ends the guessing:** the new pointers go to the batch API; what the server has passes, the rest is uploaded, and what is neither there nor here stops the push. The text of the hook
  then decides nothing but whether git-lfs's own hook, whose work is done, still has to run.
- `ureq` and `rustls` in `sgd_core`, versions and features of the app, behind one trait: tests use a local server or a fake, none can reach a real network.
- `filter=lfs` counts without `filter.lfs.*`; another program there is refused. `allowincompletepush` only from the person's own configuration.
- For a later `git push` in a terminal only `pre-push` is written (git-lfs's exact text, where there is none), and the person is told once. An existing one of another kind is not touched, with
  a notice. No `post-*` hooks: without git-lfs they would complain at every commit and switch.
- Free space is checked before the first object is stored, for a switch and for staging too. The status cache is never a proof before a file goes: it is hashed again.
- `lfs.url` of `.lfsconfig` on another host: the sign-in dialog names that host, and the remote's saved sign-in is never offered to it. Partial success names the files uploaded and missing.

**The ways a working file can go (S, by a search for the callers).** Through the proof and the writer (`prove_move`, `apply`), so rule 2 belongs there once: switch and new branch (`branches.rs`),
pull (`network_pull.rs`), merge and fast-forward (`integrate.rs`), pick, abort of a merge or pick (`abort.rs`), stash push and apply, a submodule's checkout and update, the tracked files of a worktree that is removed.
Past the writer: ignored and left-over files of a removed worktree (`path_removal::remove_untracked_in`, `finish_folder`, `remove_everything`), a conflict solved by "deleted" (`conflicts.rs`, `native_conflict_side.rs`),
and **a removed submodule: its Git folder may hold the only copy of its LFS objects**. Undo of a commit changes no working file. An untracked LFS file in a stash is in no store: its content goes into the store first.
Each of them gets a test in step 2, or is refused by name.

**Two changed LFS files in a merge.** The conflict is one of pointers, as Git leaves it. Plan: "Take ours/theirs" goes through the writer, so with step 2 it writes the real content of the chosen side
and refuses, with nothing changed, when that object is missing; with step 3 it downloads it first. The conflict view shows size and id of both sides. Not built yet.

## 11. Step 2 as built

- `lfs/store.rs`, `lfs/smudge.rs`, `lfs/leaving.rs`, `lfs/space.rs`; joined to the proof in `native_write/worktree_lfs.rs`, to the writer by one call (`Source::write_to`).
- Open: switch, new branch, pull, merge, fast-forward, pick, abort, stash apply, a submodule's checkout, the tracked files of a worktree that is removed. All go through `prove_move`.
- **A conflict in an LFS file** (R, twins with Git and git-lfs for merge, pick and stash): abort, skip and "take a side" work, also where one side deleted the file. The working file (markers, a whole version, or the person's own) is
  entered as the pointer to its content (`native_write/lfs_conflict.rs`), so the move that settles the conflict puts it into the store before it goes. Whether it is an LFS file say the versions of the conflict, not the attributes.
- **A large file is written beside its place** under our temporary name, checked, and moved there when it is whole (`native_write/large_file.rs`). A failure or a kill leaves the old file, or its place free with the content in the store.
- **Cancel** is asked for every block of 256 KB, while objects are read, stored and written. With nothing changed yet the operation is cancelled; else it says that it stopped halfway, and doing it again finishes it.
- A pull that is refused after its fetch says that the commits were fetched and that files and branch are unchanged.
- **Stash push** takes changed and new LFS files (`lfs/entering.rs`, `lfs/waiting.rs`, `native_stash_large.rs`). Staging will use the same function. What git-lfs 3.8.1 does with
  each kind of content (R): an empty file stays empty and nothing is stored; a pointer of fewer than 1,024 bytes (without its last line end, with CRLF, with an extension, padded) is taken as it is; everything
  else is hashed as it lies in the folder, before any conversion of line ends, which Git then applies to the pointer; a link is not filtered; the mode is kept.
- Still refused by name: staging, `lfs.storage`, `lfs.fetchinclude/exclude`.
- Measured (R): `git switch` with a missing object ends with 128 halfway. `GIT_LFS_SKIP_SMUDGE` and fetchinclude/exclude (also from `.lfsconfig`) leave the pointer even where the object is there; `skipdownloaderrors` only where it is not.
- The proof runs twice in a switch (before and under the lock). The second one does not read an object again that the first one read whole and that is still the same file.
- Known difference (S), on the safe side: the status (`native_lfs.rs`, `compare`) calls a file with an extended pointer changed as soon as it has to read it, because it does not run the extension. Git calls it clean while its stat fits.
- **Conflicts, as they end now** (R): content that was never downloaded gives its pointer, with a notice; what the merge, the pick or the stash itself wrote is not stored; what the person made of it is, and the notice names the object by its
  real path (the whole path in a linked worktree or a submodule). A stop after the files were replaced says the same in its own message, as no later try knows it.
- **The second look** at a large file is the writer's `is_as_seen`: where the change time is another one, the content is compared with the old pointer (an edit whose times were set back stays; a changed mode does not stop the switch).
- **Sizes in the index have 32 bits** (R, Git 2.56.1): 4, 8, ... GiB are written as 2 GiB (`size_in_the_index`). No size of the index is taken for a file's length; a file is read into memory only after its own length was asked.
- A pre-push hook of lefthook does not count as an upload: it may keep git-lfs's errors to itself (its documentation). The refusal says what to run.
- The stored copy is flushed whatever `core.fsyncMethod` says; a disk without a flush for folders is no refusal.
- **Every unchanged file that a move replaces or removes is compared with its blob,** in every repository. The folder `.git/lfs`, the setting `lfs.repositoryformatversion` and the rule in the attributes can all be gone while a working file still
  has the only copy of a content; Git calls the file unchanged. The index has the working file's size, not the blob's, so it does not tell either. Cost (S, 6,000 small files without Git LFS, a busy machine): a switch takes 4 to 18 % longer than
  one that goes by size and times; the size of the blob, read from the start of its pack entry, was no quicker. Files over 64 KB are not read for this: the size of their blob is asked.
