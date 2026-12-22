# Formats: SHA-256 and reftable repositories (design note, phase 1; no product code)

Branch nogit/formats (worktree `C:\dev\sgd-wt\nogit-network`) at a7fe11c. Oracle: Git 2.56.1 (MinGit), with Git
2.46.2's `git daemon` as a second server. Every probe ran in disposable repositories under `%TEMP%\simplegit-formats-*`
with a private Git configuration. Probe sources: `artifacts/nogit/formats-probes/` (a throwaway crate built twice: with
and without git2's `unstable-sha256`, outside the workspace, through the build slot).

## 0. The answer in one page

**Both formats can be supported before the release, but not cheaply, and the route matters more than any detail.**

1. **New since the brief was written: libgit2 2.0.0 is out (19 Dec), and git2 0.22.0 / libgit2-sys 0.19.0+2.0.0 were
   published on crates.io on 20 Dec.** Its release notes: SHA-256 is "not enabled as an optional experimental build-time
   capability" any more (one build reads both; SHA-1 stays the default); reftable is supported (opened automatically, per
   the API reference of `git_refdb_backend_reftable`), built from `deps/reftable`, which is **Git's own reftable library**
   (BSD-3-Clause, "Copyright (c) 2020, Google LLC"), compiled unconditionally by libgit2-sys 0.19.0's `build.rs`. It also
   fixes exactly the SHA-256 gaps found below (PR #7568 "push object-format, commit-graph, pack index and
   multi-pack-index"; #7591 object-format at the end of a ref packet).
2. **Security, independent of this task: libgit2 1.9.8 (15 Dec; libgit2-sys 0.18.9+1.9.8, 16 Dec) fixes 15 advisories that
   1.9.7 has**, among them checkout writing or removing files outside the working folder through symlinks in crafted
   trees (GHSA-9346-3g96-rxw8, -45q8-xj86-49x5, -cfj8-gwwr-ghw4, -vvqg-227f-7j3w, -j8hq-x7pm-v8fm and more), a CR/LF
   injection into proxy CONNECT requests, a pack size-limit bypass, and two SHA-256 ones (below). The engine uses
   libgit2's checkout for clone and for worktree add (`native_worktrees.rs` `checkout_tree`), so a malicious remote
   reaches it. **Recommendation to the lead: take 1.9.8 now** (a drop-in patch release; our six libgit2 patches re-applied),
   whatever is decided here. Needs the owner's OK to download one crate.
3. **Two routes:**
   - **Route B (recommended, after a 2-day spike): move to libgit2 2.0.0.** SHA-256 and reftable come from libgit2 and
     Git's own reftable code (format, stack, locking, compaction written by Git's authors). Our own work shrinks to the
     ~120 places where *our* code assumes SHA-1 or reads/writes ref files (section 1.4, 2.3). Cost: an ABI-breaking major
     version two days old, our six libgit2 patches and the git2 patches re-applied, API changes ported, every suite and
     speed cell re-run. Needs the owner's OK to download two crates.
   - **Route A (fallback; what the brief asked): stay on 1.9.x**, turn on `unstable-sha256`, patch libgit2 for push
     object-format, SHA-256 commit-graph and multi-pack-index (and take 1.9.8's fixes), and **write reftable ourselves in
     Rust** (reader, writer, stack, locking, auto-compaction, a `git_refdb_backend` in FFI, plus a libgit2 patch so a
     backend can build a reflog). About three times the work of Route B in reftable alone, and the risk sits in our code.
4. **Cost to SHA-1 users** (section 1.6): to be measured at the libgit2 level, interleaved, on a 30,001-commit / 10,000-file SHA-1
   fixture. **The measurement is set up but the slot refused it (machine busy, 30 min); numbers pending** (1.6). Whatever the route, `git_oid` grows from 20 to 33 bytes (git2's `Oid` too), so both routes
   pay it; Route B's spike must measure 2.0 itself with the G2 checkpoint before anything merges.
5. Phases (section 3): **reads first** (a SHA-256 or reftable repository opens and shows History, Changes, branches;
   every write refused by one guard with a clear sentence), then writes, then network. Sizes: Route B about 20 agent
   days in all, Route A about 35.

### What the probes showed (libgit2 1.9.7 with `GIT_EXPERIMENTAL_SHA256`, against repositories Git 2.56.1 made)

| Area | Result | Evidence |
| --- | --- | --- |
| One binary, both formats | **yes**: the same process opened a SHA-1 and a SHA-256 repository; `repo.object_format()` from `extensions.objectformat` | probe `read`; `repository.c:1933-1957` |
| Loose objects, packs, `.idx` v2 with 32-byte ids | read: revwalk, trees, refs (packed), reflog, index, status, diffs, short ids, merge-base, describe all PASS | probe `read` on `s256` |
| `.rev` files | ignored by libgit2 (harmless; it computes nothing from them) | no reader in `src/libgit2` |
| `multi-pack-index` | **refused silently** (Git writes object-id version 2; libgit2 accepts only 1), falls back to the `.idx` files: correct, slower | header bytes `4d49 4458 01 02`; `midx.c:192-195`; `odb_pack.c:530-536` |
| `commit-graph` | **refused silently** (same version byte), so every walk parses commits: correct, slow (the M1 cost, always). And `commit_graph.h:63` sizes the checksum for SHA-1 while `commit_graph.c:240` copies 32 bytes: a crafted SHA-256 graph with version byte 1 overflows the heap (GHSA-938v-4265-7754, fixed in 1.9.8) | header `4347 5048 01 02`; `commit_graph.c:224-226` |
| Index read/write, commit, branch, annotated and light tags, in-memory merge and cherry-pick, stash save, checkout | PASS; `git fsck --strict` clean; `git log`, `git stash list`, `git reflog` read them | probe `write` on `s256` |
| `Oid::from_str` of a 64-hex id | **FAIL** "too long": `from_str` always parses SHA-1; `from_str_ext(…, repo.object_format())` works | probe `read` |
| Fetch SHA-256 ← SHA-256 (git://, Git 2.46.2 daemon and Git 2.56.1 upload-pack) | PASS, `fsck` clean | probe `fetch` |
| Clone of a SHA-256 remote | PASS (libgit2's clone connects first and sets the format, `clone.c:440-449`) | probe `clone` |
| **Push SHA-256 → SHA-256** | **FAIL** on both servers: receive-pack says `fatal: error: unsupported object format 'sha1'`: libgit2 never sends `object-format=` in the push capabilities (`smart_protocol.c:795-845`) | daemon and server logs |
| Fetch SHA-1 ← SHA-256 and SHA-256 ← SHA-1 | downloads, then fails with "error reading from the zlib stream" / "missing trailer at the end of the pack": no clean check before the transfer | probe `fetch` |
| **Push SHA-1 → SHA-256** | **the process dies, 0xC0000374 (heap corruption)**, over git:// and the local transport (GHSA-cwpg-43gc-2778, fixed in 1.9.8). Today's SHA-1-only build refuses cleanly ("unknown remote object format 'sha256'") | exit code from PowerShell |
| `Remote::object_format()` | right only **while connected**; after the connection guard drops it falls back to SHA-1 (`smart.c:54-73` frees the capability) | probe, before/after lines |
| Reftable with `refstorage` allowed but no backend | opens; `head()` fails on `refs/heads/.invalid`; `references()` returns **0 references without an error** (an empty branch list, silently) | probe `refdb` on `rt` |

Git's own messages for the cross-format cases (the engine must give these, before any transfer):

| Case | Git 2.56.1 |
| --- | --- |
| fetch, SHA-1 client, SHA-256 server (protocol 2, Git's default) | `fatal: mismatched algorithms: client sha1; server sha256` (exit 128) |
| fetch, SHA-256 client, SHA-1 server | `fatal: mismatched algorithms: client sha256; server sha1` |
| fetch over protocol 0 | `fatal: Server does not support this repository's object format` |
| push across formats | `fatal: the receiving end does not support this repository's hash algorithm` |

BUILD004 ran Git with its default protocol (2 for fetch), so the engine answers with the first two lines and the push line.

## 1. SHA-256

### 1.1 What `unstable-sha256` changes (git2 0.21 / libgit2-sys 0.18.8)

- **The ABI**: `GIT_EXPERIMENTAL_SHA256` is defined (`libgit2-sys/build.rs:143-145`); `git_oid` gains a `kind` byte and a
  32-byte array (`lib.rs:227-233`), so **`git2::Oid` grows from 20 to 33 bytes** (probe `info`), `git_odb_stream`,
  `git_indexer_options`, `git_repository_init_options` and new `*_options` structs gain an `oid_type`, and several functions
  take an extra argument (`git_oid_fromstrn`, `git_odb_hash`, `git_index_new/open`, `git_odb_new`, …). Our crates call
  only safe git2 (no `libgit2_sys` or `raw::` call in `crates/`), so they compile unchanged; the danger is behaviour.
- **git2 API defaults stay SHA-1** (`oid.rs`, `index.rs`): `Oid::from_str` (40 hex only), `Oid::hash_object`,
  `Oid::hash_file`, `Index::new`, `Index::open` all mean SHA-1. Their `_ext` twins take an `ObjectFormat`.
  `Repository::object_format()`, `RepositoryInitOptions::object_format()` and `Remote::object_format()` exist; `ObjectFormat`
  becomes exhaustive (`Sha1`, `Sha256`). `Oid::from_bytes` picks the type by length (20 or 32).
- **libgit2 1.9.7 itself** reads the format from `extensions.objectformat` at open (`repository.c:1933`), and the object
  database, packs, index, refs, reflogs, trees, diff, merge and the transports carry it. Gaps (probed above): commit-graph
  and multi-pack-index (version 2 refused), push (no `object-format` capability), no cross-format check (crash on push),
  GHSA-938v (commit-graph checksum overflow). Route A must patch all four; 1.9.8 fixes the crash and the overflow, 2.0 all.

### 1.2 One binary for both

Yes in both routes. Route A: the feature is a build switch, and `repo->oid_type` comes from each repository's own
configuration; nothing is process-wide. Route B: built in.

### 1.3 What libgit2 supports (1.9.7 + feature), area by area

Object database, loose and packed, `.idx` v2: yes. `.rev`: ignored. Index (read, write, checksum): yes. Commit-graph: no
(refused, silently; walks parse every commit). Multi-pack-index: no (refused, falls back). Fetch, clone: yes
(protocol 0 over every transport). Push: no (needs the capability patch). Merge, cherry-pick, diff, status, stash,
checkout: yes. Cross-format: no check (refusal is ours to add, before `connect`'s answer is lost).

### 1.4 Our own code that assumes SHA-1 (inventory; file:line at a7fe11c)

Counts in product code (tests excluded): `Oid::from_str(` 41, `Oid::from_bytes(` 10, `hash_object(` 11, `hash_file(` 3,
`Index::new()` 6, `Index::open(` 8, `ZERO_SHA1` 11, `len() == 40` 7, `len() != 40` 3, `[u8; 20]` 7, 40-zero constants 2.
One helper solves most of them: `fn format(repo) -> ObjectFormat` and `parse_id(repo, text)`, `hash_blob(repo, bytes)`,
`zero_id(repo)`, `empty_tree(repo)`, `open_index(repo, path)`; then a lint test greps `crates/` for the SHA-1-only calls.

**Own file parsers and writers (format-specific bytes):**

| Where | What it assumes | Change |
| --- | --- | --- |
| `index.rs:1-2,14,140ff` (`IndexEntry.id: [u8; 20]`, `const ID: usize = 20`) | the index reader: 20-byte ids and a 20-byte trailer; used by status, staging guards, `native.rs:677,1443,1507,1654`, `native_patch.rs:385,391,641,1308`, `native_convert.rs:228` | id length from the repository's format (`Vec`/`[u8; 32]` + len, or a small `ObjectId` type); trailer 32 bytes |
| `native_worktrees.rs:861-926` `reorder_cache_tree` | TREE extension with 20-byte ids, `len - 20` trailer, **writes a SHA-1 checksum** | per-format id and trailer, SHA-256 digest; until then skip it on SHA-256 (it only reorders) |
| `patchformat.rs:380-440` `closest_in_pack`, `common_hex_prefix`, `from_hex` | reads pack `.idx` itself with 20-byte entries (abbreviation length) | entry width 32 on SHA-256 (`.idx` v2 layout is otherwise the same) |
| `native_write/commit.rs:264` | the empty tree `4b825dc6…`, SHA-1 | SHA-256 empty tree `6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321`, or hash `b""` per format |
| `native_write/merge_compute.rs:162`, `staging.rs:217,221,815`, `worktree_guard.rs:701,712,727`, `index_txn.rs:674,1111`, `native.rs:1447,1467`, `native_patch.rs:724,946`, `native_worktree_remove.rs:314` | `hash_object` / `hash_file` = SHA-1: on SHA-256 every file looks changed, and a computed id never matches | `_ext` with the format |
| `index_txn.rs:215,259,450,653`, `native_conflict_side.rs:92,94`, `native_stash_push.rs:341`, `native_worktrees.rs:314,797`, `native_worktree_remove.rs:339-358`, `commit.rs:425` | `Index::open` / `Index::new` = SHA-1 (opening a SHA-256 index fails on its checksum; a new one is SHA-1) | `open_ext` / `new_ext` |
| `native_stash.rs:22,110,154,200` | stash reflog parser: `<40> <40>` columns, 40-zero id | width from the format |
| `network_refs.rs:572,610,727,944,954`; `native_write/branches.rs:534,762,767,1237,1249,1431`; `rewrite.rs:97`; `submodule_checkout.rs:231,259`; `index_txn.rs:940`; `native_worktrees.rs:561` | zero ids (`ZERO`, `ZERO_SHA1`) in reflog lines and in `reference-transaction` hook input; Git uses the format's zero id | `zero_id(repo)` |
| `inventory.rs:367,371,375` | HEAD state: unborn = `"0".repeat(40)`, a branch id must be 40 long, a detached HEAD must be 40 hex: **on SHA-256 the title bar loses HEAD** | lengths 40 or 64 per format |
| `history.rs:30,120`; `native_patch.rs:1005,1008` | the native route only for 40-character ids: **on SHA-256 History and the commit diff would decline** | 40 or 64 per format |
| `native.rs:2081,2097,2128,2151,2166,2184,2373`; `native_picks.rs:49,87,169,186,455,456`; `native_stash_apply.rs:163`; `stash.rs:108`; `submodule_details.rs:263,339`; `branches.rs:114,1391`; `commit.rs:450,459` (MERGE_HEAD / CHERRY_PICK_HEAD); `integrate.rs:396`; `pick.rs:519,591,642,694,722,730`; `refs.rs:116,146` (loose and packed refs); `rewrite.rs:157,312,327`; `worktree_writer.rs:578`; `network_native.rs:291` (FETCH_HEAD), `1224,1225`; `network_packed.rs:102` | `Oid::from_str` (SHA-1 only; on SHA-256 it fails, so reads decline and writes stop with "not a commit id") | `parse_id(repo, …)` |
| `parse.rs:367`, `submodule_details.rs:517`, `sgd_workspace/src/workflow/history_rules.rs:225` | already accept 40 or 64 | none |
| `native.rs:1711-1712` | status declines `extensions.objectformat` | lift in phase F1 |
| `native_open.rs:233-242` | maps libgit2's "unknown object format" to Unsupported | keep for other formats |

**Formats of files the engine writes or reads that carry ids:** packed-refs (`refs.rs:104-129`, `network_packed.rs`), loose
refs, reflogs (`head.rs:17-28` `now_line`, `native_stash.rs`, `branches.rs`), `MERGE_HEAD`, `ORIG_HEAD`, `AUTO_MERGE`,
`CHERRY_PICK_HEAD` (`merge_state.rs:393-410`, `pick.rs`, `integrate.rs`, `native_stash_apply.rs:392`,
`native_stash_push.rs:126`), `FETCH_HEAD` (`network_native.rs:286,847`): all are hex text written with `Oid`'s
`Display`, so they become right once the ids are parsed per format. Hook input lines likewise (zero ids above).

**The commit-graph reader solo writes for M1** (`design/M1-memory.md` 4.1): must read version 2 graphs: header byte 5 =
2, `OIDL` entries 32 bytes, `CDAT` entries 32 + 16 bytes, a 32-byte SHA-256 trailer; `commit-graph-chain` names are
64 hex. Without that it must decline on SHA-256 (as libgit2 does) and fall back.

**Network** (`network_*.rs`): the engine uses libgit2's transports (pkt-line, ref advertisement and packs are libgit2's,
`network_native.rs:1-20`), so our own code only needs: the cross-format refusal **while connected** (compare
`connection.remote().object_format()` with `repo.object_format()` before `download` and before `push`), the clone
stage repository created with the remote's format (our clone is "an empty repository plus our own fetch",
`network_native.rs:1433`), FETCH_HEAD and reflog ids per format, and `init.defaultObjectFormat` / `GIT_DEFAULT_HASH` for
Initialize (`native_write/init.rs:74-76`; Git 2.56.1 honours both, probed).

**Submodules (gitlinks):** a gitlink holds an id of the superproject's format. The readers compare gitlink text with the
submodule's HEAD (`submodule_details.rs`), which already accepts 64 hex. A submodule in the other format: Git does not
support it; the engine declines it by name (to be twinned in F6).

**Stash, the engine's own writers:** covered by the rows above (stash reflog parser, zero ids, `hash_object`, `Index::new`).

### 1.5 Interoperability

The engine refuses a fetch, pull, clone-into-existing or push between formats **before the transfer**, with Git's lines
(table in section 0). In Route A this check is also our only protection against GHSA-cwpg's crash, so it goes into
libgit2 as well (a patch in `push.c`/`remote.c`: refuse when `git_remote_oid_type` differs from `repo->oid_type`).

### 1.6 The cost to SHA-1 users

Two sources: (1) every `git_oid` and `git2::Oid` grows from 20 to 33 bytes (tree entries, revwalk nodes, index entries,
`HashSet<Oid>`, our `Vec<Oid>`s); (2) `git_oid_cmp`/`equal`/hashing compare the type byte and choose the length at run
time. Both routes pay both (libgit2 2.0's `git_oid` is the larger one always).

**Measured** (libgit2 level, the probe's `bench`: a whole-history revwalk reading every commit, the HEAD tree walk, index
read, status, 200 tree diffs; 3 rounds per run, 6 interleaved runs per build, `SGD_MEASURE=1`, slot log start CPU in the
table): see the table below (filled in from `%TEMP%\simplegit-formats-bench\bench-results.txt`).

**Not measured yet.** The slot refused the run at 00:06 on 22 Dec (`refused MEASURE pid 10964 BUSY cpu 100/100/96%
(over 25% for 30 min)`); two other lanes' measurements were refused the same way that evening. Everything is ready to
run in one call once the machine is quiet (about 2 minutes of quiet time; no build needed):

```
$env:SGD_MEASURE='1'; pwsh -NoProfile -File <slot>/cargo-slot.ps1 pwsh -NoProfile -File C:/dev/simple-git-desktop/artifacts/nogit/formats-probes/bench_formats.ps1
```

The two probe binaries (`formats-probe-sha1.exe` and `formats-probe-sha256.exe`, libgit2 1.9.7 without and with
`GIT_EXPERIMENTAL_SHA256`) and the fixtures (`sha1`, 42 MB, and its SHA-256 twin, 52 MB, made by Git 2.56.1 from the
same `gen_stream.py` stream) are in `%TEMP%\simplegit-formats-bench\`, outside every worktree; results go to
`bench-results.txt` there. For scale only (one unmeasured dry run of the SHA-1 build on the SHA-1 fixture, busy
machine): walk 454.5 ms, tree 16.9, index 17.3, status 38.2, 200 diffs 502.2; peak working set 64.4 MB, private 48.8 MB.
The measured numbers decide nothing alone: the G2 checkpoint below is the gate.

What is still to measure before any merge (Route B spike exit, or Route A's first phase): the G2 checkpoint
(`tools/nogit/run-perf-checkpoint.ps1`, ≥5 rounds) of the candidate with and without the change, interleaved, and the
M1 memory trace on the 1,000,000-commit fixture: our `HashSet<Oid>` (`native.rs` `range_set`) and libgit2's revwalk
nodes grow with the `Oid`.

## 2. Reftable

### 2.1 What Git does (Git 2.56.1, probed)

- `extensions.refStorage = reftable`, `repositoryformatversion = 1`; compatibility files: `HEAD` = `ref: refs/heads/.invalid`,
  `refs/heads` **a file** ("this repository uses the reftable format"), `reftable/tables.list` and
  `0x<min>-0x<max>-<random>.ref` tables (12-hex update indices). Header `REFT`, version 1 for SHA-1, **version 2 with
  hash id `s256` for SHA-256** (probe `both`: `5245 4654 02 …` then `7332 3536`).
- **Per-worktree stack:** `.git/worktrees/<id>/reftable/` holds that worktree's `HEAD` (and `refs/worktree/*`,
  `refs/bisect/*`), with its own `HEAD`/`refs/heads` stubs; shared refs (`refs/heads/side` created by `worktree add -b`)
  go to the main stack. The main worktree's HEAD is a record of the main stack.
- **Root refs live in the table:** with reftable, `ORIG_HEAD`, `CHERRY_PICK_HEAD`, `AUTO_MERGE` (and `REVERT_HEAD`,
  `BISECT_*`) are records, **not files**; only `MERGE_HEAD` and `FETCH_HEAD` stay files (probe `rt-pseudo`: a conflicted
  cherry-pick leaves no `CHERRY_PICK_HEAD` file; `for-each-ref --include-root-refs` lists it).
- Consequence for `speedup-native.md` 3.7 ("operation state ... same" for reftable): only `MERGE_HEAD` (and the
  `rebase-*`/`sequencer/` folders) stay files; `CHERRY_PICK_HEAD`, `REVERT_HEAD`, `ORIG_HEAD` and `AUTO_MERGE` change
  `tables.list` instead, so the stamp row above covers them once `tables.list` is in it.
- Auto-compaction after each write: tables of one transaction each, merged geometrically (factor 2,
  `reftable.geometricFactor`); seen live (`0x01-0x03`, then `0x01-0x05`, `0x01-0x07` …).
- Settings: `reftable.blockSize` 4096, `reftable.restartInterval` 16, `reftable.indexObjects` true,
  `reftable.geometricFactor` 2, `reftable.lockTimeout` 100 ms (Git documentation, `config/reftable.adoc`).
- `init.defaultRefFormat` and `GIT_DEFAULT_REF_FORMAT` choose the format for `init` **and `clone`** (probed). Git 2.56.1's
  default is still `files`; Git 3.0 changes it to reftable. `git refs verify` and `git refs migrate` exist (oracles).
- Format and protocol: Git's `Documentation/technical/reftable` (read online): `tables.list.lock`, new table renamed in,
  list rewritten and renamed; readers re-read the list when a table is missing; on Windows a table still open cannot be
  deleted, so cleanup removes unlisted tables later.

### 2.2 Options

**a. A refdb backend written in Rust, plugged into libgit2 1.9.x.** What it takes:
- `git_refdb_backend` is bound (`libgit2-sys/lib.rs:1827-1893`), and so are `git_refdb_new`, `git_refdb_set_backend`,
  `git_repository_set_refdb` (`lib.rs:2424-2425,4497-4506`); `git_reference__alloc` / `__alloc_symbolic`
  (`include/git2/sys/refs.h:31,43`) are exported but **not bound**: add them to our `lib.rs` patch.
- **`reflog_read` must return a `git_reflog`, which has no public allocator** (`include/git2/sys/` has no `reflog.h` in
  1.9.7): a libgit2 patch is needed (export `git_reflog__alloc` and an append), or our code never asks libgit2 for a
  reflog on reftable (it does: `network_refs.rs:381`, `commit.rs:549`).
- `GIT_OPT_SET_EXTENSIONS` ("refstorage") so the open does not fail — and a backend installed on **every** handle
  right after open (about 40 `Repository::open*` sites, `native.rs`, `native_write/*`, `network_native.rs`, …: one
  `open_repository` helper), because without it libgit2 answers from the stubs (0 branches, no error; probe).
- libgit2's `git_transaction` calls `lock`/`unlock` per ref: to write one table per transaction (Git's rule) the backend
  must defer the records until the last lock is released.
- Our own Rust reftable: reader (blocks, restart points, prefix compression, `r`/`g`/`i` blocks, obj blocks may be
  skipped when reading by name, zlib log blocks), merged view of the stack, writer (block size, restart interval,
  indexes, version 1/2), the stack protocol with `tables.list.lock` and Git's 100 ms timeout, auto-compaction with
  factor 2 and per-table locks, Windows cleanup of unlisted tables, per-worktree stacks, root refs. Size: 10-15 days to
  Git's level, with a long tail of interop twins. Risks: every bug is a table Git cannot read.
- Also: `includeIf "onbranch:"` reads the HEAD file directly in libgit2 (`config_file.c:680`), so on reftable it never
  matches: decline a reftable repository whose configuration has `onbranch` includes (Route A), or patch it.

**b. libgit2 2.0.0 (recommended).** Reftable comes with libgit2: Git's reftable library under `deps/reftable`
(BSD-3-Clause), compiled unconditionally (`libgit2-sys` 0.19.0 `build.rs`: "The reftable reference backend is
unconditionally built by libgit2"); the backend is selected when the repository is opened. What remains ours: the
inventory in 2.3 (our own file readers and writers), lock semantics (2.4), and proof by twins. What must be checked in the
spike, because the release notes do not say it: per-worktree stacks, root refs in the table, auto-compaction after
writes, the lock timeout, whether a `git_transaction` becomes one table, reflog deletion records, Windows deletion of
open tables, `onbranch` includes, and speed.

**c. Considered and dropped:** vendoring Git's `reftable/` C library into our libgit2-sys and writing the backend glue
ourselves (Route A's reader/writer replaced by Git's code): that is what libgit2 2.0 already did and tested; doing it
again on 1.9 is the worst of both. A Rust crate: none known with reftable writing (gitoxide reads no reftable); a new
crate would also need the licence audit.

### 2.3 Our own code that reads or writes refs as files (inventory)

These bypass libgit2's refdb, so neither route covers them without changes. Each moves behind one `RefStore` (files:
today's code, unchanged, so SHA-1/files behaviour does not move; reftable: through libgit2's ref API in Route B, our
writer in Route A).

| Where | What | Reftable |
| --- | --- | --- |
| `native_write/head.rs` (all; `HeadLock`) | `HEAD.lock` created exclusively, held across a switch's file changes, renamed over `HEAD`; `logs/HEAD` appended | HEAD is a record; the lock is `tables.list.lock` (see 2.4) |
| `native_write/refs.rs:104-195` `delete_ref`, `packed_entry` | loose file + `packed-refs.lock` + empty folders | one deletion record + log deletion |
| `native_write/branches.rs:95,114,124,228-241,346,531-565,636-690,762-767,811-842,1318-1431` | branch create/delete/rename: reflog files moved or removed, temporary `sgd-renaming-*` refs, worktree HEAD files read and rewritten | rename = deletion + creation records (spec), reflog copied as log records |
| `native_write/rewrite.rs:96-98` | undo/squash: delete ref, remove its log file | records |
| `native_write/merge_state.rs:393-410`, `pick.rs:261,486,592,631,700`, `integrate.rs:336,368,444,591`, `commit.rs:381,389,449,458`, `native_stash_apply.rs:392`, `native_stash_push.rs:126-127` | `ORIG_HEAD`, `CHERRY_PICK_HEAD`, `AUTO_MERGE` written/read/removed **as files** | **records** in the table (`MERGE_HEAD` stays a file) |
| `parse.rs:196-202` `operation`, `cherry_pick.rs:504` | "Cherry-pick in progress" from the `CHERRY_PICK_HEAD` / `REVERT_HEAD` files | **must read the store**: otherwise a reftable repository mid-cherry-pick shows no banner and Commit does the wrong thing (a read-phase safety item) |
| `network_pull.rs:71,85` | refuses a pull during a merge / cherry-pick by file | `CHERRY_PICK_HEAD` from the store |
| `inventory.rs:264,267,305,357-376` | HEAD of the main checkout and of every worktree read **from the files** | read each worktree's HEAD record (its own stack); today it would show `.invalid` |
| `native.rs:428`, `native_patch.rs:1314`, `guards.rs:266`, `native_worktree_remove.rs:320`, `branches.rs:1353,1424`, `submodules.rs:211-223`, `submodule_details.rs:476-510` (already declines reftable) | HEAD file text | through the store |
| `stamp.rs:71-74,94,103,117,119` | change stamp: `packed-refs` + the `refs/` tree, HEAD files: **in a reftable repository a ref change (Git's or ours) does not move the stamp** (the watch's counter still moves, so nothing is skipped while the watch runs; a stamp-only check misses it; also found by the speed-up lane, `speedup-native.md` 3.7) | add `<common>/reftable/tables.list` and every `<common>/worktrees/<name>/reftable/tables.list` (a compaction or a write always rewrites the list; the `.ref` names inside it change with every write); the HEAD stub never changes |
| `stash.rs:27-31,48,76-93` (stamp already has `tables.list`; reader declines reftable), `native_stash.rs:131-135,166-186`, `native_stash_push.rs:281` (refuse reftable today) | `refs/stash` + `logs/refs/stash` as files | stash list from log records; push/drop write records (drop writes log deletion records, as Git's `stash drop`) |
| `native_worktrees.rs:453-457,996-1043` | worktree add writes `worktrees/<id>/HEAD`, `ORIG_HEAD`, `logs/HEAD`, a `refs/` folder | Git creates the stubs (`HEAD` `.invalid`, `refs/heads` file) and a per-worktree `reftable/` stack with HEAD (+ its log) |
| `network_refs.rs:375-381` `write_clone_logs` (removes the `logs` folder, appends via libgit2), `:427` (packed-refs read), `:459,734,744` (transactions) | clone logs and the fetch transaction | the transaction becomes one table; `logs/` has no meaning |
| `network_packed.rs` (all) | names that are no file names go to `packed-refs` | **not needed**: reftable stores any valid name; bypass |
| `network_native.rs:286,847,1562-1566` | `FETCH_HEAD` (stays a file in reftable), clone cleanup of `logs` | `FETCH_HEAD` unchanged |
| `operations.rs:34-45`, `native_write/lock_owner.rs:440-445,536` | leftover-lock scan (`HEAD.lock`, `packed-refs.lock`, `refs/**/*.lock`) | add `reftable/tables.list.lock` and `reftable/*.lock` (compaction) of every stack |
| `sgd_workspace/src/workflow/checkout_watch.rs:181-215` | watches both Git folders recursively (except `objects/`, the index, fsmonitor) | `reftable/` events already count; nothing to change |
| `native_write/init.rs:74-76`, clone's stage init (`network_native.rs:1433`) | new repositories are files/SHA-1 | follow `init.defaultRefFormat` / `GIT_DEFAULT_REF_FORMAT` and `init.defaultObjectFormat` / `GIT_DEFAULT_HASH` |

Reads through libgit2 (`find_reference`, `references_glob`, `refname_to_id`, revparse, revwalk globs, branch lists,
`describe`, the fetch's `transaction`) are covered by the backend in both routes.

### 2.4 Concurrency with Git

- Git's writers take `tables.list.lock` (one lock for the whole stack), wait at most `reftable.lockTimeout` (100 ms) and
  fail. Compaction locks each table (`<table>.lock`) and re-takes the list lock to commit. Readers never lock: they
  re-read `tables.list` when a listed table is missing.
- **We must never corrupt a stack Git is updating:** only ever create `tables.list.lock` exclusively (the existing
  `lock_file::create_exclusive`, junction-safe), write a table under a new unique name, rename the lock over the list,
  delete only tables we compacted away (and on Windows only when nobody has them open; otherwise leave them, as Git
  does). A lock held by someone else is `LockHeld` with nothing changed, the same message as today's `index.lock` case.
- **Design decision for the lead:** today `HeadLock` holds `HEAD.lock` from before a switch changes files until HEAD
  moves. With reftable the equivalent lock is the whole stack's: holding it for a long checkout makes every Git ref
  update in the repository (a `git fetch` in a terminal) fail after 100 ms. Proposal: for reftable, check HEAD before
  the files change, then take `tables.list.lock` only for the final write and **compare-and-swap** HEAD (refuse "HEAD
  moved" if it changed meanwhile). This matches Git's own order (Git writes refs after the files) and keeps the "no
  overwrite of a competing writer" rule. The difference: a competing HEAD move during our switch is found after the files
  changed (Git has the same window).
- Twin: a Git loop (`git update-ref` 1,000 times) beside our writes; afterwards `git refs verify --strict` clean, every
  ref is what its last successful writer wrote, every refusal changed nothing.

### 2.5 Speed

Cells: open and branch list with 10,000 branches and 10,000 tags (reftable vs `git for-each-ref`, and vs the same
fixture in files format); a single branch create/delete; a commit (HEAD + branch + two log records, one table); fetch
updating 1,000 remote branches (one table, not 1,000); the refresh stamp. Route B uses Git's reader, so the reads should
be close to Git; our own extra cost is the per-handle backend setup (Route A) or nothing (Route B).

## 3. Phase plan (sizes in agent days; reads first)

| Phase | Content | Route B | Route A |
| --- | --- | ---: | ---: |
| **F0** | Route decision. B: spike on a branch with git2 0.22 / libgit2-sys 0.19 (needs the owner's OK to download): re-apply our six libgit2 patches and the git2 patches, port the API (checkout progress callback returns int, single payloads, `GIT_CONFIG_LEVEL_PROGRAMDATA` gone — `config_programdata_ignored.rs`, status/diff now update index stat data — must stay off for our reads, `git_reference_cmp`), all suites, the probe matrix of section 0 and 2.2b's open questions, G2 checkpoint vs 1.9.x at night. A: 1.9.8 + `unstable-sha256` + patches (push capability, commit-graph v2, midx v2, cross-format refusal), G2 checkpoint with/without the feature | 2-3 | 3-4 |
| **F1** SHA-256 reads | the format helper; every row of 1.4 that reads (index reader, `.idx` reader, inventory, history/diff length checks, `from_str`, `hash_*`, `Index::open`), lift `native.rs:1711`; **one write guard** (`native_write` entry, push, pull, clone-into): "this repository uses SHA-256, which the built-in engine does not write yet; nothing was changed" | 3 | 3 |
| **F2** reftable reads | `open_repository` helper (A: backend on every handle); the read rows of 2.3: HEAD of every worktree, operation state from root refs, the stamp (main and per-worktree `tables.list`), stash list from log records; lock scan | 2 | 7 (reader + backend read side + reflog patch) |
| **F3** SHA-256 writes | the write rows of 1.4: zero ids, stash parser, cache-tree reorder, empty tree, `Index::new_ext`, hooks' input, Initialize's default format | 4 | 4 |
| **F4** reftable writes | `RefStore` with files (unchanged) and reftable; HeadLock decision (2.4); branch create/delete/rename, commit, switch, undo/squash, merge/cherry-pick root refs, stash push/apply/drop, worktree add/remove with per-worktree stacks, clone/init format | 5 | 12 (writer, stack, compaction, locks, transactions, Windows cleanup) |
| **F5** network | cross-format refusal while connected; clone stage in the remote's format; push capability (A: our patch); fetch's transaction as one table; `network_packed` bypass on reftable; FETCH_HEAD per format | 2 | 3 |
| **F6** worktrees and submodules on both formats, `onbranch` includes, leftovers | | 2 | 3 |

**Twins of every phase** (Git 2.56.1, fixtures made by Git; a generator stream like `gen_stream.py` makes the same
history in each format):
- F1/F2: the same fixture in four kinds (files/SHA-1, files/SHA-256, reftable/SHA-1, reftable/SHA-256); the engine's
  History page, commit list, status, diff and branch/worktree lists against `git log --format`, `git status
  --porcelain=v2`, `git diff`, `git for-each-ref --include-root-refs`, `git worktree list --porcelain` on each; a Git
  cherry-pick stopped on a conflict in a reftable repository → the engine shows the banner (fails today).
  Stamp twin: in a reftable repository (main stack, and a linked worktree's own stack), Git 2.56.1 updates a ref
  (`git update-ref`, `git commit`, `git switch` in the worktree) → our stamp moves (fails today); the same twin on
  the files backend passes before and after.
- F3/F4: each write done by the engine on one copy and by Git on a twin copy, then compared: `git fsck --strict`,
  `git refs verify --strict` (reftable), `for-each-ref --include-root-refs`, `git reflog show --all` (times normalised),
  `git ls-files -s --debug` (index), the working files, the hook inputs (a recording `reference-transaction` hook).
  Cross-tool: the engine writes, then Git reads and updates (`git commit`, `git branch -m`, `git pack-refs`/compaction,
  `git refs migrate --ref-format=files` and compare); Git writes, then the engine reads and updates. The concurrency
  twin of 2.4.
- F5: the fixture servers (Git's upload/receive-pack; MinGit has no `http-backend`, so the probe's git:// bridge or Git
  2.46.2's `http-backend`): fetch/clone/push per format pair; refs, FETCH_HEAD, reflogs and `fsck` against Git's fetch
  into a twin; the cross-format lines of section 0 exactly.

**Speed cells added**: per phase, the existing G2 cells run on the SHA-256 and reftable fixtures against Git 2.56.1
(History first page, commit count, status at 10,000 files, a commit diff, branch list at 10k refs, commit, switch,
branch create/delete, fetch of 1,000 refs, clone); **plus the SHA-1/files regression cells**: the whole existing
checkpoint, candidate against the parent commit, interleaved. Ratio ≤ 1.00 against Git everywhere, and no SHA-1
regression.

## 4. Risks

- **libgit2 status:** Route A builds on "experimental" code with two known memory-safety bugs in 1.9.7 (GHSA-938v
  overflow, GHSA-cwpg crash, both reproduced or located here) and a silent fallback for commit-graph and midx. Route B
  builds on a two-day-old ABI-breaking major release: unknown regressions, and every one of our patches must be
  re-proved. Either way, the format work must start from 1.9.8 or 2.0, never from 1.9.7.
- **Impossible without patching libgit2 (Route A):** the push `object-format` capability (`smart_protocol.c:795`), the
  version-2 commit-graph and midx (`commit_graph.c:224`, `midx.c:192`), the checksum overflow, a cross-format check in
  push/fetch, a public reflog allocator for a custom refdb backend, `onbranch` on reftable. Route B: none known; the spike
  confirms.
- **Behaviour changes in 2.0 that touch our rules:** status/diff "attempt a best-effort update of the stat data in the
  index" (our reads must not write the index behind `IndexTxn`'s back: turn it off through `git_index_update_t`);
  ProgramData configuration removed (we have a test that pins today's behaviour).
- **Speed:** the larger `Oid` costs every SHA-1 user something (1.6); if the G2 checkpoint shows a regression, the only
  ways out are compensating speed-ups elsewhere or the owner's decision. SHA-256 repositories on 1.9.x walk without the
  commit-graph (Route A must patch it, or SHA-256 History counts will be far slower than Git's).
- **Memory:** `Oid` 20 → 33 bytes in every collection of ids (M1's `range_set` at 1,000,000 commits: about +13-16 MB
  of set entries, plus libgit2's revwalk nodes).
- **Licences:** Route B adds no crate; `deps/reftable` is BSD-3-Clause (Google LLC), compatible with GPL-3.0-or-later; it
  must be named in `THIRD-PARTY-NOTICES.md` and in the generated `THIRD-PARTY-LICENSES.txt` (libgit2-sys's own entry
  covers the crate; check that `python tools/gpui/licences.py check` still passes after the `Cargo.lock` change). Route
  A adds none either: its log blocks need zlib and a CRC-32, and `flate2`, `miniz_oxide`, `libz-sys` and `crc32fast` are
  already in `Cargo.lock` (through other crates; a direct dependency of `sgd_core` still goes through the audit).
- **Scale of the change:** about 120 call sites in our code plus the `RefStore` refactor of every ref writer; the existing
  SHA-1/files suites must pass unchanged at each phase (the files backend of `RefStore` is today's code, moved, not
  rewritten).

## 5. Evidence files

- `artifacts/nogit/formats-probes/` — the probe crate (`formats-probe.patch`: `Cargo.toml`, `src/main.rs`), the git://
  bridge (`mini_daemon.py`), the fixture stream generator (`gen_stream.py`), the bench runner (`bench_formats.ps1`) and
  the raw outputs.

## 6. Route B spike (2026-12-22, branch `nogit/formats-b`; numbers still to measure)

libgit2-sys 0.19.0+2.0.0 and git2 0.22.0, both `.crate` checksums matching crates.io, our six patch groups re-applied
(the `lib.rs` declaration moved next to `git_credential_ssh_key_from_agent`; one `util/net.c` hunk applied with fuzz
and was read: 2.0's own control-character check on a redirect path stays) plus two new ones:

- **Patch 7, `diff_generate.c`:** 2.0 writes the index on a status or workdir diff with default options (a best-effort
  stat refresh). Probe on a stale checkout: unpatched 2.0 rewrote the index (bytes and mtime) with default options, and
  still did with `GIT_OPTIONAL_LOCKS=0` (`Repository::open` does not read the environment); patched, it does not.
  `tests/native_index_untouched.rs`: libgit2 defaults, the engine's status, comparison and refresh, plus a control
  (a refresh asked for does write, so the fixture is stale).
- **Patch 8, `repository.c`:** 2.0 reserves a SHA-256 id's length below every repository folder on Windows
  (`MAX_PATH`), 24 characters more than 1.9, so a deep SHA-1 repository stopped opening ("path too long";
  `native_conflict_attrs` found it). The patch keeps 1.9's reservation.

**The API port** was small: 22 errors in `sgd_core`'s lib (10 sites: `ConfigLevel::ProgramData` is gone, `StringArray`
items are `Result<&str>`, `Branch::name`, fallible `pathspec`/labels/`initial_head`/`custom_headers`/proxy `url`),
6 sites in tests, 3 in `sgd_app`'s minigit, none in `sgd_workspace`. The open gate now refuses SHA-256 and reftable
repositories by name (`native_open::format_not_read_yet`): 2.0 opens them, and the engine's own code still assumes
SHA-1 ids and references as files until F1-F6.

**Reftable on 2.0 (probe on Git-made fixtures):** reads match Git (references, HEAD, revwalk, reflogs, status, a linked
worktree's own stack with ORIG_HEAD, CHERRY_PICK_HEAD and AUTO_MERGE; MERGE_HEAD and FETCH_HEAD stay files). Writes of
one reference, symbolic HEAD and a reflog append pass `git refs verify --strict`. Two gaps for F5:
1. **No transactions:** `git_transaction` fails with "backend does not support locking" (`refdb_reftable.c`: "TODO:
   transaction API"). The fetch applies its references in one libgit2 transaction (`network_refs::apply`), so a fetch
   into a reftable repository fails. Fix: implement lock/unlock in the backend (a libgit2 patch) or a reftable path
   in `network_refs`.
2. **Reflog rewrite:** `Reflog::write` on a reference that already has entries writes a table whose
   `min_update_index` is `UINT64_MAX` (`refdb_reftable_write_reflog_table`). Once, Git 2.56.1 then aborted on
   `branch -D` (`reftable-backend.c:1689`, `ret != REFTABLE_API_ERROR`); after `git pack-refs` the repository was fine,
   and a second try did not reproduce it (libgit2 had compacted the stack). `network_refs::write_clone_logs` uses
   `Reflog::write`. Fix in the backend, or append log records through a transaction.

**SHA-256 on 2.0:** reads, writes, `commit-graph verify`, `multi-pack-index verify`, a local push (1.9.7 refused it),
clone and fetch all pass against Git-made repositories.

**Other changes to carry:** HTTPS on macOS is OpenSSL checked against the system trust store (SecTrust), no longer
SecureTransport: `network_policy`'s macOS handling of `http.sslCAInfo`/`sslCAPath` needs a review on a Mac (not
testable here). A proxy URL with a NUL byte is now an error from git2 (today ignored, so the connection would go
direct: F-phase, make it stop the operation).

**Branch state (2026-12-22 06:00):** `nogit/formats` = `f86070c5` (libgit2 1.9.8) + `6b621e6a` (the two refusals in
plain words, below). `nogit/formats-b` = those + `8f63c0bd` (the port) + `6cc9fc62` (patch 8) + `067cfa04` (the open
gate). Tests on 2.0: the focused set (lib and 46 test binaries, transport tests on) gave 1053 passed, 4 failed; the four
were the engine version test, the two "path too long" cases and the SHA-256 open, and all pass after the three
commits (lib 324, conflict_attrs 12, open 16, network_native 18, transport 26, g2 6, security 5, index_untouched 3).
The full `sgd_core` set, `sgd_workspace` and `sgd_app` tests on 2.0 are not run yet (`cargo check` of both is clean).

**Measurement still to run** (night, after the move): `formats-probes/bench_formats_b.ps1`, 1.9.8 against 2.0
interleaved on the SHA-1 fixture (binaries `formats-probe-198.exe` and `formats-probe-20.exe` are in
`%TEMP%\simplegit-formats-bench\bin`), and the G2 checkpoint cells on `nogit/formats-b`.

### Known differences from Git (libgit2 1.9.8 and later)

- A tree that lists one name twice (a link and a folder `a`) is refused with a sentence of the engine; Git checks it
  out (its fsck only warns, `duplicateEntries`).
- A remote whose address has an encoded control character in its user name, password, host, port, path, query or
  fragment (`%00`, a line break) is refused before anything is sent; Git connects with `%00` as the user name.
