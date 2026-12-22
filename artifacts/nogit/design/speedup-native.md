# Native "Speed up": a watcher-driven status in place of Git's file monitor and untracked cache (design note)

Status: approved by the lead on 2026-12-21, with the conditions in section 5. Branch for the work: `nogit/speed`.
Order: task 1 (S7/S3 single-writer speed) first, then this in the order of section 6, with T1-T6 (T7 once the formats
lane has merged). Measurements only at night.

## 1. What exists today

- **Git's speed-ups** (`crates/sgd_core/src/speed_up.rs`): "Speed up Git" sets `core.fsmonitor=true` and
  `core.untrackedCache=true` in the repository's local config and runs one status to warm them. The native route refuses
  them (`no_speed_up_in_native`), and the workspace skips the feature when `git.is_native()`
  (`settings/speed_up_feature.rs:117`, `:260`). So in the native edition nothing speeds the status up.
- **The native status** (`native.rs::collect_changes`): two walks side by side. libgit2's `statuses()` compares the
  tracked files (one `lstat` per index entry, HEAD to index too); `native_ignore::Ignore::walk` lists every folder with
  up to 8 threads (untracked files by Git's rules, and from the listing data the tracked files whose stat no longer fits,
  `native_stale`). Cost grows with the whole tree on every refresh, also when one file changed.
- **The watch** (`sgd_workspace/src/workflow/checkout_watch.rs`, platform watchers in
  `sgd_app/src/platform/file_watcher.rs` and `notify_watcher.rs`): the working tree, the common Git directory and the
  checkout's own Git directory, each a recursive watch on a thread of its own (Windows: `ReadDirectoryChangesW`, 64 KiB
  buffer; elsewhere `notify`). It keeps only a counter (`sequence`, and `sequence_under` for submodule folders). An
  unchanged counter plus an unchanged repository stamp lets a window activation skip the status entirely
  (`WorkspaceController::refresh_if_changed`); any event, an F5, or any write makes the next refresh a full one.

So the "nothing changed" case is already free. What the speed-up adds is the case "a few things changed": then only
those are looked at.

## 2. Index extensions FSMN and UNTR (data safety)

- Every native index write goes through libgit2's `git_index_write` (`index_txn.rs` via `IndexTxn::commit`,
  `native_worktrees.rs:1028`, `network_clone_files.rs:142`). libgit2 reads and writes back only TREE, REUC and NAME; an
  unknown optional extension (UNTR, FSMN, EOIE, IEOT) is skipped on read and **not written back**; `link` and `sdir`
  are declined before anything is written. No code of ours copies extension bytes.
- So the user's Git never meets a stale UNTR or FSMN token from us: it meets none, and rebuilds them (a full scan on its
  next status). Proven today by `tests/native_write/index_features.rs`:
  `untracked_cache_is_dropped_and_git_rebuilds_it`, `fsmonitor_extension_is_dropped_and_git_rescans` (a change made after
  our write is seen by Git), `fsmonitor_extension_without_daemon_is_dropped`.
- **Rule for this work: keep dropping them. The native speed-up never writes anything into the index**, and no future
  writer may pass extension bytes through. A twin (section 7, T6) re-checks it after the speed-up exists.
- Cost to the user's own Git when its speed-ups are on: one full scan after each of our index writes. Not a safety issue.

## 3. The design

### 3.1 One status cache per open checkout, in memory

Kept by sgd_core next to the engine's repository lease, keyed by the checkout's Git directory:

- the result of the last full scan, per path: the tracked files' "index vs disk" verdicts and the disk stat seen; the
  untracked files and nested repositories per folder; per folder whether a rule excludes it and whether it holds tracked
  files (`only_tracked`); the links the walk read through (`through_links`);
- the inputs it is valid for: the index file's identity (size, mtime, and its trailing checksum, whose length is the
  repository's object format's: 20 or 32 bytes, taken from the repository, never a constant), HEAD's target and tip,
  the stamps of every config file in the chain and of `info/exclude` and `core.excludesFile`, the object format, and the
  watch's generation;
- the **watch position** at which the scan started (not ended: what changes during the scan is replayed next time).

The HEAD-to-index part never reads the disk; it is recomputed when the index or HEAD changed and is otherwise kept.

Bounded: one entry per index entry plus the untracked names, about 80-120 bytes each (100k files: 8-12 MB). Dropped when
the checkout closes, and when more than one checkout is cached the least recently used one goes (limit: 2).

### 3.2 What the watch hands over

`CheckoutWatch` grows from a counter to a bounded journal: the paths of the events since a position (working tree
only; Git-directory events are summarised as "something in the Git directory changed"). At most 50,000 paths or 8 MB;
more, or a lost buffer (`None`), or a failed handler, marks the journal **overflowed** from that position on.

### 3.3 A refresh with the speed-up

1. **Barrier.** Before trusting the journal, the watch is drained (3.4). If the barrier does not finish within 500 ms:
   full scan.
2. Full scan when any of these holds: no cache; the watch is not complete or has failed since the cache's position;
   the journal overflowed; the watch generation changed (another checkout was opened, a watch restarted); the object
   format, a config stamp or an exclude-file stamp changed; HEAD moved and the index changed in the same step (a switch,
   by us or by another program) **and** the journal holds more than 1/8 of the index entries; more than 1/8 of the
   index entries are in the journal anyway; the checkout has links the walk read through (`through_links` non-empty: a
   change behind a junction raises no event below the junction).
3. Otherwise, incrementally:
   - **tracked files**: each journal path that is (or folds, with `core.ignorecase`, to) an index entry is looked at
     again exactly as the full scan looks at it (libgit2 status with an exact pathspec list and
     `disable_pathspec_match`, then our stale/racy rules for those paths). Entries whose index stat changed while their
     path is not in the journal are compared in memory against the disk stat the cache holds (this is what Git's FSMN
     token means: no event, so the disk is as it was).
   - **untracked**: each folder that is a journal path or the parent of one is listed again by `Ignore::list` (the same
     function the walk uses); a folder that is new, or was renamed in, is walked whole. A journal path that is a
     `.gitignore` (or `.gitattributes`, which the status reads for conversions) re-walks that folder's subtree.
     Events below a folder that a rule excludes and that holds no tracked file are dropped by prefix (a build writing
     `target/` costs a hash lookup per event).
   - **submodules**: a journal path inside a submodule's folder marks that submodule; Git-directory events below
     `modules/<name>` mark it too. A marked submodule's row is read again (its own status), the others keep theirs.
   - HEAD-to-index: from the cache unless the index or HEAD changed.
4. The result is the same `RepositoryStatus` a full scan gives. It replaces the cache, at the position the barrier
   returned.

Writes never use the cache: the switch, stash, discard, commit and removal keep their own proofs and look at the disk
themselves. Only what the Changes view shows (and a "Stage all" that stages the paths it shows, each read again at
staging) comes from it.

### 3.4 The barrier: why no event is missed

A status must see every change made before it started. File systems queue a change notification inside the operation
itself (NTFS reports a name change during the create or rename, a write at the handle's cleanup), but the watcher thread
picks it up later. Two ways to close the gap:

- **Windows: a drain, no cookie.** All roots of a checkout are serviced by **one** thread (today one per root; this is
  a change to `file_watcher.rs`). The drain request: for every root, `WaitForSingleObject(read_event, 0)`; a completed
  read is processed and re-issued, and the loop repeats until no root has a completed read. Sound because a change made
  before the request either completed the pending read (its event is set) or, while no read was pending, sits in the
  handle's kernel buffer and completes the re-issued read at once. One thread is needed so that the processing order of
  the roots does not matter.
- **macOS and Linux: a cookie.** A file `sgd-cookie-<pid>-<n>` created in the Git directory and removed after its event
  arrives; all roots in one `notify` watcher (one FSEvents stream: event IDs are ordered per volume; one inotify
  descriptor: one queue). The watch ignores the cookie names. For a linked worktree whose Git directory is outside the
  working tree this needs the single stream too.
- Linux's inotify is not recursive: a folder made and filled before its watch is added raises nothing for its files.
  **Proposal: Linux gets no incremental status in this round** (as Git, which has no file monitor on Linux); its
  refreshes stay full scans. Revisit with fanotify (needs privileges) or a re-list of every new folder.

### 3.5 The directory-mtime untracked cache (Git's UNTR idea)

Considered and **not proposed** for Windows and macOS:
- Its use is the first status after the app starts (no watch history). But the tracked files then need a stat each
  anyway (no event history to trust), and on our walk the listing that gives the untracked names also gives the tracked
  files' stat data (`native_stale`): the folder is read once for both. A cache of folder mtimes would replace one listing
  by one stat per folder and save only the rule matching (CPU), not I/O.
- A persisted cache would be a file of our own (never the index, never `.git`): under the app's local data folder,
  keyed by the Git directory's path, bounded. It adds a format, a racy-time rule (a folder changed in the same tick as
  the scan), and a test of the file system's folder times (Git's `--test-untracked-cache` takes about 14 s). Not worth it
  for the start; reconsider if the measurement (section 8) shows the first status as the slow case.
- On Linux the same reasoning holds; Linux simply keeps full scans in this round.

### 3.6 Fallbacks (all go to a full scan, which is today's code)

| Case | What happens |
|---|---|
| App start, checkout opened, watch (re)started | no cache or new generation: full scan, cache from its start position |
| Watcher buffer overflow, lost events, handler panic | journal overflowed or watch failed: full scan; the watch restarts its read |
| A switch, rebase or reset by another program | many events (over 1/8) or HEAD+index moved with many paths: full scan; else incremental is exact anyway |
| Network drive or share (`speed_up::is_network_path`), or a watch that cannot start | no speed-up for that checkout: every refresh is a full scan (as today) |
| Barrier not done in 500 ms (a flood of events) | full scan |
| Folders a rule excludes | events below them dropped unless the folder holds tracked files; a `.gitignore` change re-walks |
| Submodules | marked by path (working tree) or by `modules/<name>` (Git directory); others keep their rows |
| Case-insensitive names | journal paths matched to index entries and folders case-folded (ASCII, as Git); a rename that changes only capitals raises both names, both parents re-listed |
| Links and junctions read through | the whole checkout stays on full scans while any exist |
| Config, `info/exclude`, `core.excludesFile`, attributes files | stamp or journal says changed: full scan (attributes: re-walk of that subtree) |
| Object format or ref storage changes (a migration) | full scan; the cache records the object format |

### 3.7 Paths the watch must cover, per ref storage

The Git directories are already watched whole (minus `objects/` and the fsmonitor daemon's files). What matters for the
cache's validity, and what the repository stamp (`stamp.rs`) must also cover:

| | files backend | reftable backend |
|---|---|---|
| HEAD | `<gitdir>/HEAD` | `<common>/reftable/tables.list` and the `*.ref` files it names (main worktree); `<common>/worktrees/<name>/reftable/` for a linked worktree's HEAD. `<gitdir>/HEAD` is a placeholder there (`ref: refs/heads/.invalid`) and never changes |
| branch tips | `<common>/refs/**`, `<common>/packed-refs`, `<gitdir>/refs/**` (per-worktree refs) | `<common>/reftable/tables.list`, `*.ref` |
| index | `<gitdir>/index` (linked: `<common>/worktrees/<name>/index`) | same |
| excludes, config | `<common>/info/exclude`, `<common>/config`, `<gitdir>/config.worktree`, includes, global and system config, `core.excludesFile` | same |
| operation state | `<gitdir>/MERGE_HEAD`, `CHERRY_PICK_HEAD`, `REVERT_HEAD`, `rebase-merge/`, `rebase-apply/`, `sequencer/` | same |
| submodules | `<common>/modules/<name>/` (their own index and HEAD, and their reftable when they use it) | same |

Today `stamp.rs::read_stamp` reads `packed-refs` and `refs/` only: in a reftable repository a ref change does not move
the stamp (the watch's counter still moves, so nothing is skipped wrongly while the watch runs; but a stamp-only check
would miss it). That belongs to the formats lane (agent formats-opus, `nogit/formats`); this note asks it to add
`reftable/tables.list` to the stamp. The ignore list of `checkout_watch.rs` (`index`, `index.lock`) stays as it is; the
cache reads the index identity itself.

Object ids in the cache are the repository's raw ids with their length (`Oid` as git2 gives it); nothing assumes 20
bytes or 40 hex digits.

## 4. The Settings checkbox and the Clone option (native edition)

Proposal:
- The native speed-up writes nothing to the repository and nothing to the user's Git, so it is **on by default** for
  every checkout on a local disk, without an offer.
- **Clone dialog:** the "Speed up Git for this repository" checkbox is hidden in the native edition (`hide_speed_up`
  exists). The one-time offer and the notice after Add/Initialize do not appear.
- **Repository settings:** the checkbox becomes "Refresh from file changes" (per repository, stored in the app's own
  settings, default on), with the hint "Simple Git Desktop watches this repository's files and reads only what changed.
  Not available on network drives." Turned off: every refresh is a full scan. On a network drive it shows unticked and
  disabled with that reason.
- **Git's own speed-ups set by an earlier version** (`core.fsmonitor`, `core.untrackedCache` in the local config): left
  as they are (they are the user's Git's business and harmless to us: the native config check allows them). The
  Repository settings shows one line when they are on: "Git's own file monitor is on for this repository" with a
  "Turn off" button that removes the two keys natively (git2 config). Stopping a daemon the user's Git started needs
  Git's IPC (the `fsmonitor--daemon.ipc` pipe); proposed for later, with one open question for the lead below.

## 5. Decisions (lead, 2026-12-21)

1. **Linux keeps full scans this round: approved.** (The old build's speed-up on Linux was Git's untracked cache alone.)
   Condition: a Linux cell in the measurement plan (section 8), our full scan against `git status` with
   `core.untrackedCache=true` on the same fixture, written so that CI or the final gate runs it (not this machine). If
   Linux loses, inotify plus a re-list of new folders comes back.
2. **No directory-mtime cache: approved,** on condition that section 8's "first status after start" reaches ratio
   <= 1.00 against Git with its speed-ups; if not, the cache is the next step.
3. **One Windows watcher thread per checkout, with the drain: approved.** If the single thread cannot start, today's
   per-root watches are the fallback, and every refresh is a full scan.
4. **On by default, Clone checkbox hidden, Repository settings "Refresh from file changes": approved,** with the "Git's
   own file monitor is on ... Turn off" line. "Turn off" removes the two keys natively; twin against
   `git config --unset` for each key, the config file equal byte for byte. Update docs/DESIGN.md; a view test or
   self-check step for the setting; a render of Repository settings in light and dark.
5. **A running Git fsmonitor daemon at worktree removal: speak its IPC "quit"** (the old build ran
   `git fsmonitor--daemon stop`: parity). If the IPC fails or takes over 2 s, refuse with Git's advice and change
   nothing. Twin: Git 2.56.1's daemon started in a disposable worktree (test-only use of Git); our removal stops it and
   removes the worktree; no daemon process is left. After the main speed-up work.
6. The reftable stamp in `stamp.rs` goes to the formats lane (formats-opus).

## 6. Size of the work

sgd_core: the cache and the incremental path in `native.rs` (reusing `Ignore::list`, the stale rules and the libgit2
status with pathspecs), about 600-900 lines. sgd_workspace: the journal in `checkout_watch.rs` and the barrier call,
about 200. sgd_app: the Windows watcher on one thread with drain, about 150. Settings: wording and storage, about 100.

## 7. Correctness twins

- **T1 random edits, incremental against full**: a generated checkout; 2,000 random steps (create, modify, delete,
  rename, rename that changes only capitals, chmod where it matters, new folder with files, folder removed, a
  `.gitignore` edited, a nested repository made, a submodule's file changed, a file written and kept open); after each
  step the incremental status equals a full scan of ours. Seeds printed; failures shrink to the step.
- **T2 against Git 2.56.1**: the same steps on a twin copy, `git status --porcelain=v2 --untracked-files=all` (without
  and with Git's own fsmonitor) equals ours.
- **T3 the barrier**: 10,000 times: write a file, at once ask for the status; the change is always in it. Also with the
  write made by another process, and with the Git directory outside the working tree (linked worktree).
- **T4 overflow**: an injected `None` event, and a flood of 200,000 events, both end in a full scan with the right result.
- **T5 another program switches**: `git switch` by Git 2.56.1 between two refreshes: ours equals Git's status after it.
- **T6 index extensions**: with Git's own fsmonitor and untracked cache on, our writes leave no FSMN or UNTR, and Git's
  next status is correct (the existing `index_features.rs` twins, re-run with the speed-up on).
- **T7 SHA-256 and reftable**: T1 and T5 on a `--object-format=sha256` repository and on a `--ref-format=reftable` one
  (once the formats lane has merged).
- Unit tests: the journal bound and overflow, the case-folded matching, the prefix drop below excluded folders, the cache
  bound.

## 8. Measurement plan

- Fixture: generated by an `#[ignore]` speed test under `%TEMP%\simplegit-speed-*`: 100,000 tracked files of 1-4 KB in
  about 6,000 folders (depth 1-6), 20,000 ignored files in a `target/`-like folder, 2 submodules of 2,000 files. About
  0.4 GB on disk. Free-space check first: refuse below 40 GB free on the drive (the machine's floor is 35 GB). Deleted at
  the end.
- Cases, each against `git status` (Git 2.56.1, `core.fsmonitor=true` and `core.untrackedCache=true`, its daemon
  warmed) and against our full scan: no change; 1 file modified; 100 files modified in 10 folders; a new folder of 1,000
  untracked files; a `.gitignore` edited; 5,000 files changed by another program's switch; the first status after
  start.
- Interleaved turns, at least 9 pairs per case, medians, ratio ours/Git; only from 19:00 to 06:45 through the slot with
  `SGD_MEASURE=1`, start CPU at most 25 %, `.valid.log` copies. Memory: the cache's size at 100k files (private bytes
  before and after the first scan).
- **Linux cell** (decision 1): on a Linux runner (CI or the final gate, not this machine), our full scan against
  `git status` with `core.untrackedCache=true` (warmed), same fixture and cases; an `#[ignore]` test that prints the
  same EVIDENCE lines.
- Target: every incremental case at or under Git with its speed-ups (ratio <= 1.00), the first status after start too
  (decision 2), the full-scan cases not slower than today's.
