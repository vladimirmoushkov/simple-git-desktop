# F1: object ids of both lengths (S0a, the id seam) and SHA-256 reads (S1)

Date: 2026-12-22. Read against `nogit/main` 17b313e5, `nogit/formats-b` 067cfa04, `nogit/speed` 0be225fe and
`nogit/merge-walk` 59397cf7. Nothing was compiled or measured for this note: line numbers and Git's answers are checked,
sizes of types and costs are worked out by reading. Parent design: `formats-sha256-reftable.md`; tasks:
`handover/formats.md`, section 6.

## 0. Summary

- One new file, `crates/sgd_core/src/object_id.rs`, is the only product code that knows 20/40 and 32/64. Everything
  else asks a `Format`.
- 79 calls of git2's SHA-1-only functions move behind it (42 `from_str`, 10 `from_bytes`, 10 `hash_object`,
  3 `hash_file`, 6 `Index::new`, 8 `Index::open`), plus the zero ids and the widths written as numbers.
- 19 of those calls are where another lane is changing code now: 13 in the writer and merge lanes' files, 6 in the
  status part of `native.rs`. They come last, one small commit per file (section 3).
- Writes to a SHA-256 repository are refused in one place, `Git::in_write_lock_with_progress`, and not in
  `open_for_write` as the old design said: `open_for_write` misses network, worktree and settings writes. Other
  repositories opened under a superproject's lock need a second check (section 4).
- Almost all of S0a is the same code on libgit2 1.9.8 and 2.0, so a no-go wastes little (section 5).
- **F0 has a hazard to fix in its merge:** libgit2 1.9.8 refused SHA-256 and reftable at every open, 2.0 does not, and
  formats-b's gate is only in `Git::open`. An embedded SHA-256 repository could be staged with a cut-off id (section 9.3).

## 1. `object_id.rs`

### 1.1 API

```rust
/// How a repository names its objects. Our own type: git2 0.22's `ObjectFormat` is non-exhaustive, and git2 0.21
/// has its SHA-256 value only behind the `unstable-sha256` feature.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Format { Sha1, Sha256 }

impl Format {
    /// The repository's format (`Repository::object_format()`; a value we do not know is an error, not SHA-1).
    pub fn of(repo: &Repository) -> Result<Format>;
    /// The same without libgit2: `extensions.objectformat` in `<common dir>/config` (that file only, as Git does).
    pub fn of_common_directory(common: &Path) -> Result<Format>;

    pub const fn raw_len(self) -> usize;        // 20 / 32
    pub const fn hex_len(self) -> usize;        // 40 / 64
    pub const fn loose_name_len(self) -> usize; // 38 / 62: a loose object's file name
    pub const fn file_hash_id(self) -> u8;      // 1 / 2: the hash byte of a commit-graph and a multi-pack-index

    /// Exactly `hex_len` hex digits, nothing around them.
    pub fn parse(self, text: &str) -> Result<Oid, BadId>;
    /// Exactly `raw_len` bytes.
    pub fn from_raw(self, bytes: &[u8]) -> Result<Oid, BadId>;

    pub fn zero(self) -> Oid;
    pub fn zero_hex(self) -> &'static str;
    pub fn empty_tree(self) -> Oid;

    pub fn hash(self, kind: ObjectType, bytes: &[u8]) -> Result<Oid, git2::Error>;
    pub fn hash_file(self, kind: ObjectType, path: &Path) -> Result<Oid, git2::Error>;

    pub fn new_index(self) -> Result<Index, git2::Error>;
    pub fn open_index(self, path: &Path) -> Result<Index, git2::Error>;

    /// The checksum at the end of Git's own files (index, cache tree).
    pub fn file_digest(self, bytes: &[u8]) -> FileDigest; // derefs to a slice of raw_len bytes

    fn to_git2(self) -> Result<git2::ObjectFormat, git2::Error>; // private: the one version-specific line
}

/// Ids of one repository, stored at their own width (section 6.2).
pub(crate) enum IdSet { Sha1(HashSet<[u8; 20]>), Sha256(HashSet<[u8; 32]>) }

/// The refusal of section 4, so that its words exist once.
pub(crate) fn refuse_sha256_write(operation: &str, format: Format) -> Result<()>;
```

The free functions named in `handover/formats.md` (`format`, `parse_id`, `zero_id`, `hash_blob`, ...) become methods on
`Format`: a call then cannot forget the format, and the lint has one name to look for.

Constants: empty tree `4b825dc642cb6eb9a060e54bf8d69288fbee4904` and
`6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321` (both asked from Git 2.56.1).

### 1.2 Why a wrong length is hard to write

- `Oid::from_str` and `from_str_ext` **accept short text** and fill up with zeros. `Format::parse` demands the exact
  length. It accepts upper-case digits, as git2 does today, so S0a changes nothing there.
- There is no function that takes an id without a format, and no default format. `Format::of` needs an open repository.
- A raw id in an index entry is private; it comes out only through the file that knows its width (section 6.1).
- In git2 0.22 an `Oid` carries its kind: a SHA-1 id never equals a SHA-256 id, zero ids included. So a zero must come
  from the repository's format, or `==` is silently false. `is_zero()` is right for both.

### 1.3 A trap for whoever replaces the calls: `.ok()` after a parse

Several sites drop what does not parse. On a 64-digit id that turns "not supported" into a wrong result:

- `commit.rs` 459 `merge_heads` uses `filter_map(.. .ok())`. An unreadable MERGE_HEAD line disappears, and the merge
  would be committed **without that parent**. It must become an error.
- Git 2.56.1 accepts a shortened id in MERGE_HEAD (a 12-digit one was committed normally). We refuse it by name;
  that needs a test, because today's padded id gets past the parse.
- Look at the same way in S0a: `worktree_writer.rs` `load_record`, `refs.rs` `packed_entry`, `network_packed.rs`
  `read_packed`, `network_native.rs` 291 (FETCH_HEAD), `pick.rs` 601, 704, 732, 740, `stash.rs` 108. The question for each:
  is "absent" the right answer for an id that is there and has the wrong length? For a reference Git's answer is
  `warning: ignoring broken ref` (short ids and 64 digits in a SHA-1 repository both), so skipping is right there.

## 2. Call sites on `nogit/main` 17b313e5

Product code of `crates/sgd_core/src`. `sgd_workspace` has none; `sgd_app` only in its test tool (`minigit.rs`) and
`selfcheck/package.rs`. **Bold** = another lane is changing the file now. "Format from" says where the site gets it.

### 2.1 formats-sha (this lane)

| File | Sites | Format from |
| --- | --- | --- |
| `index.rs` | 15 `id: [u8; 20]`; 83 `from_bytes`; 91, 98 `20`; 209 `ID = 20`; 224, 239, 240 and the trailer (`len - ID`) | new argument of `read_index` |
| `patchformat.rs` | 416-431 `closest_in_pack`, 457/459 `common_hex_prefix`, 469-473 `from_hex`, 503 `min(40)`; about 365 multi-pack hash byte `!= 1`; about 493 `name.len() != 38` | caller's repository |
| `history.rs` | 30, 120 `len() == 40` | repository |
| `init.rs` | 74-81 options: no change for F1 (new repositories stay SHA-1) | - |
| `network_native.rs` | 291, 1224, 1225 `from_str` (945 `is_zero` is fine) | repository |
| `cache_tree.rs` (new) | `reorder_cache_tree` from `native_worktrees.rs` 855-930: 865, 878, 879, 907, 926 | caller's repository |

### 2.2 formats-ref

| File | Sites | Format from |
| --- | --- | --- |
| `native_stash.rs` | 22 zero text; 106, 110, 111, 208 columns 40/81; 154, 200 zero | repository |
| `stash.rs` | 103, 104 columns 40/81/82; 108 `from_str` | repository |
| `network_refs.rs` | 572, 610, 727, 944, 954 zero | repository; 572 and 610 need an argument |
| `network_packed.rs` | 102 `from_str` | argument |
| `native_worktrees.rs` | 314 `Index::open` (the folder may be broken: format of the main repository); 561 `zero_id`; 797 `Index::new` | repository |

### 2.3 Lanes changing the file now

Second column: line on main; third: line in the trial tree with main, speed, merge-walk and formats-b together.

| File (lane) | On main | Combined | Calls |
| --- | --- | --- | --- |
| **`native.rs`**, status part (refresh) | 685, 1451, 1455, 1475, 1515, 1662; decline 1719/1720 | 688, 1660, 1664, 1684, 1724, 1871; 1928/1929 | 6 + the decline |
| **`worktree_guard.rs`** (writer) | 701, 712, 727, all in `content_id` | 727, 738, 753 | 3 |
| **`worktree_writer.rs`** (writer) | 578 `load_record` | 888 | 1 |
| **`path_removal.rs`** (writer) | none | none | 0 |
| **`merge_compute.rs`** (merge) | 162 `write_level` | 164 (444 is `is_zero`, fine) | 1 |
| **`integrate.rs`** (merge) | 396 | 396 | 1 |
| **`pick.rs`** (merge) | 529, 601, 652, 704, 732, 740 | the same | 6 |
| **`native_stash_apply.rs`** (merge) | 163 | 163 | 1 |

`merge_compute.rs` and `integrate.rs` also have uncommitted work in the merge lane; it adds no product site.
`load_record`'s only caller is `worktree_guard.rs` (880 combined), which has the repository.

`native.rs`, History part (not the refresh lane's, but the same file): 2088, 2135, 2274, 2304, 2331, 2351, 2373, 2571
`from_str`; 2163 `hash_len() == 20`. Combined: 2297, 2344, 2483, 2513, 2540, 2560, 2582, 2780; 2372.

### 2.4 Files the common brief gives to nobody (the coordinator assigns them; proposal: this lane)

| File | Sites |
| --- | --- |
| `native_patch.rs` | `from_bytes` 390, 396, 648, 1321; `hash_file` 731; `hash_object` 958; `from_str` 1033, 1038; 127-131 `core.abbrev` limit 40; 207 forty zeros; 1017, 1020 `len() != 40` |
| `native_picks.rs` | `from_str` 49, 87, 169, 186, 455, 456 |
| `native_conflict_side.rs` | `Index::open` 92, 94 |
| `native_convert.rs` | `from_bytes` 228 |
| `native_stash_push.rs` | `Index::new` 341 |
| `native_worktree_remove.rs` | `hash_object` 314; `Index::open` 339, 356; `Index::new` 341, 358. 339/341 (`marker_matches_gone`) run when the worktree is gone: format of the main repository |
| `native_write/branches.rs` | `from_str` 114, 1391; zero 534, 762, 767, 1237, 1249, 1431 |
| `native_write/commit.rs` | 155 `zero()` = `"0".repeat(40)`; 264 the empty tree; 425 `Index::new`; `from_str` 450, 459 |
| `native_write/index_txn.rs` | `Index::open` 215, 259, 450; `Index::new` 653; `hash_object` 674; zero 940 |
| `native_write/refs.rs` | `from_str` 116 (no repository: argument), 146 |
| `native_write/rewrite.rs` | zero 97; `from_str` 157, 312, 327 |
| `native_write/staging.rs` | `hash_object` 217, 221, 815 |
| `submodule_checkout.rs` | zero 234, 262 (the submodule's format, not the superproject's) |
| `submodule_details.rs` | `from_str` 263, 339 (the submodule's format) |
| `submodules.rs` | 93 `read_index`, `hex(&entry.id)` |
| `inventory.rs` | 364 forty zeros; 369, 373 `len() == 40` |

`core.abbrev`: Git accepts 41, 64 and 65 in both formats and cuts at the id's length. We decline above 40 today. The
seam makes the limit `hex_len`; declining above it stays an existing difference.

Already right for both lengths: `commit_graph.rs` (reads the width from the file; only the gate at `native.rs` 2163
excludes SHA-256), `parse.rs` 188 and 367, `revisions.rs` 140, `history_rules.rs` 225, `submodule_details.rs` 513 and 517,
`native_incremental.rs` `index_identity`, and every `is_zero()` (`checkout_guards.rs` 29, `native.rs` 1654). Not ids: SHA-1 in `network_ssh.rs`, the LFS digest in `native_lfs.rs`.

### 2.5 `nogit/formats-b` against main

The same sites at other lines, with these differences: it has no `commit_graph.rs`, no `index.rs` 83-98 and no
`native.rs` 2163/2274 (all newer on main), and it adds `format_not_read_yet` in `native_open.rs` 235. The merged tree
therefore has main's list plus that one.

## 3. Order of merges

`nogit/writer` and `nogit/merge-walk` were branched from `nogit/speed`, so speed comes first.

1. `nogit/speed` into main (two textual conflicts, section 9.2).
2. `nogit/formats-b` (F0) at the Go. It has no conflict of its own with writer or merge-walk today; earlier is easier.
3. S0a, first part: `object_id.rs`, the files of 2.1, 2.2 and 2.4, and the History part of `native.rs`. It does not wait
   for writer or merge-walk. On a no-go it starts right after step 1.
4. `nogit/writer` and `nogit/merge-walk` land whenever they are ready.
5. S0a, second part: one commit per file of 2.3, each after that lane's merge. The alternative with less waiting is that
   the lane replaces its own calls (19 calls in seven files); `object_id.rs` is then on main already.
6. The lint's allowlist (section 7) names the files of 2.3 from step 3 and is empty after step 5. F1 opens SHA-256 only
   when it is empty.

## 4. The write guard

### 4.1 Where

**Main check: the first statement of `Git::in_write_lock_with_progress`** (`state.rs`; 119 combined), before it waits and
before it reports "Waiting". `in_write_lock` forwards to it. All 46 calls of the two are writes, and every public write on
an existing repository goes through them:

- changes: stage, unstage (and the cancellable forms), apply lines, take a conflict side, commit;
- branches: switch (and noticing), create, delete, merge; undo commit, squash;
- cherry-pick: start, continue, skip, abort; stash: save, apply, drop;
- worktrees: add, move, lock, unlock, remove;
- network: fetch, pull, push in all forms, rewrite remote, save remote;
- submodules: initialize, check out recorded, check out latest, sync address, add, remove;
- settings: apply and remove "Speed up Git", turn off Git's speed-ups.

It runs for the built-in engine only (`is_native()`); the command route of the tests is Git's own.

**The format it reads.** Not a new field of `RepositoryLocation`: about 22 places build that struct, many in other
lanes' files. `State` keeps a map from common directory to `Format`, filled by `Git::open`; if an entry is missing,
`Format::of_common_directory` reads it once. A write in a SHA-1 repository pays one map lookup.

**Three more checks, because the lock does not see them:**

1. `open_for_write` compares `Format::of(&repo)` on the repository it has just opened. This catches a map entry that is
   out of date because the folder was replaced. It cannot be the main guard: `network_pull.rs` 195 swallows its error,
   and network, worktree and settings writes do not call it.
2. **Another repository under the superproject's lock** (submodules, embedded repositories): one shared open function
   that checks the inner repository before the first write. Sites (combined tree): `submodule_native.rs` 121, 132, 412;
   `submodule_clone.rs` 363, 401, 496; `staging.rs` 348, 714. `network_policy.rs` 439 opens the target of a local push:
   the same function, for the wording. `worktree_guard.rs` 612 only compares a HEAD and is harmless.
3. **New repositories** do not take the lock: `initialize` always makes SHA-1. Clone compares the remote's
   `object_format()` after connecting and refuses before the folder is filled.

A SHA-256 repository embedded in a SHA-1 one gets Git's own answer, which is an error and leaves the index as it was:
`error: cannot add a submodule of a different hash algorithm`, `error: unable to index file '<path>/'`,
`fatal: adding files failed`, exit 128.

Fetch and push between formats: libgit2 (1.9.8 and 2.0) already refuses by itself; F1 only adds the words.

The text, through `unsupported_error`: "Simple Git Desktop can't {operation} yet: this repository uses SHA-256, which the
built-in engine does not write yet; nothing was changed."

`export_diff` and `export_patch` write a file the person chose, outside the repository, and stay allowed. A search of
`sgd_workspace` and `sgd_app` for file writes found only settings, drafts, that export and logs: none in a repository.

### 4.2 How a test proves none is missed

`tests/sha256_write_guard.rs`, three parts:

1. **The list is complete.** The test reads the sources and collects every `pub fn` in `impl Git` blocks (166 today).
   Each must be in exactly one list: READ, WRITE, NEW_REPOSITORY or NO_REPOSITORY. A new method that is in no list fails
   the test with its name, so its author has to decide.
2. **Every WRITE method refuses.** A table has one call per WRITE name, and the test fails if a name has no call. Each
   runs on the files/SHA-256 fixture (`tests/common/formats.rs` of `nogit/formats-net`) and must return the refusal, with
   `formats::snapshot` of the repository, its worktrees and the configuration equal before and after. Arguments are
   valid ones that would succeed on SHA-1, and the same table runs on the SHA-1 fixture and must **not** return
   the refusal; otherwise a call that fails for another reason would pass.
3. **Every READ method writes nothing.** The same snapshot around each READ call. This finds a write filed under READ.

Beside it: a SHA-256 submodule and a SHA-256 embedded repository in a SHA-1 superproject, for the second check.
What this does not prove: a write only under rare conditions inside a READ method.

## 5. The same on libgit2 1.9.8 and 2.0

| Part | On a no-go |
| --- | --- |
| `Format`, `parse`, `from_raw`, zero ids, lengths, `file_digest`, `IdSet` | kept |
| Replacing all call sites, the lint | kept |
| Index reader, `patchformat.rs` widths, `cache_tree.rs` | kept |
| Guard and the list test (part 1) | kept, but asleep: 1.9.8 refuses SHA-256 at the open |
| `hash`, `hash_file`, `new_index`, `open_index` | kept. The `_ext` functions exist in git2 0.21 too, but ignore the format without `unstable-sha256` |
| `Format::to_git2`, SHA-256 arm | 2.0: `ObjectFormat::Sha256`. 1.9.8: a named error, unless Route A turns the feature on |
| Opening SHA-256 in `native_open.rs`, lifting the status decline, twins on SHA-256 | 2.0 or Route A only |

So S0a may start before the Go without risk. F1's opening step may not.

## 6. No cost for SHA-1

### 6.1 Index reader

**Rule (coordinator, 2026-12-22): ids in our own sets and index entries keep 20 bytes for SHA-1.** The wider `Oid` of git2 0.22
is only for calls into libgit2.

An `IndexEntry` is 88 bytes today: path 24, stat 28, mode 4, id 20, stage and four flags 5, padding 7. The id stays
`[u8; 20]`. For SHA-256 the other 12 bytes are in a table of the file, `IndexFile.id_rest: Vec<[u8; 12]>`, and the entry
has its number there as a `u32` in today's padding (85 bytes used, 88 with padding). For SHA-1 that table is empty and
never allocated. This replaces the first plan (`[u8; 32]` in the entry, 88 bytes by packing mode and flags): it had the same
size but copied and compared 32 bytes per entry.

- Mode and flags stay as they are, so no index is newly declined.
- Mode and flag users do not change; only the users of the id do.
- `const _: () = assert!(size_of::<IndexEntry>() == 88)` on 64-bit targets keeps it so.
- `IndexFile` gets `format`; `index.oid(entry)` is the only way to an `Oid`. The id width is chosen once per file, outside
  the entry loop.
- `read_index(path)` gets a `Format`. Callers on main: `submodules.rs` 93 and `IndexCache::read`, which passes on its own new
  argument from `native.rs` 867 and 2733, `native_ignore.rs` 582, `native_patch.rs` 784, 1286 and 1315. Field users: `native.rs`, `native_ignore.rs`, `native_stale.rs`, `native_patch.rs`, `native_convert.rs`.

### 6.2 History sets

git2 0.22's `Oid` is 33 bytes (0.21: 20), so every `HashSet<Oid>` grows by 13 bytes per id **with F0 itself**. `IdSet` stores 20
bytes for SHA-1. Use it in `range_set`, `Reached.extra` (`native.rs`) and the sets of `native_picks.rs`. With a commit-graph,
M1's sets are bits by position and hold no ids, so they do not change. The case to measure is a large range without a
commit-graph.

### 6.3 Commit-graph, packs, text

- `commit_graph.rs` already takes the width from the file. The gate becomes `graph.hash_len() == format.raw_len()`.
- `patchformat.rs`: 32-byte buffers on the stack, the entry width from the format; one multiplication per probe as now.
- `Format::of` is one call into libgit2 per operation, never per commit or per file.
- `parse` adds a length check to a parse that is already there.

## 7. The lint

`tests/object_id_lint.rs` reads `crates/sgd_core/src/**/*.rs` without test modules and comments, and fails with file, line
and what to use instead. Allowed only in `object_id.rs`:

- `Oid::from_str`, `from_str_ext`, `from_bytes`, `hash_object`, `hash_file` (and `_ext`), `ZERO_SHA1`, `ZERO_SHA256`,
  `Index::new`, `Index::open` (and `_ext`), `git2::ObjectFormat`;
- `[u8; 20]`, `[0u8; 20]`, `"0".repeat(`, a literal of 40 or 64 hex digits;
- `len()` compared with 20, 32, 38, 40, 62 or 64, and slices `[..40]`, `[40]`, `[41..81]`.

The second and third groups exist because the first search missed such sites: the `38` for loose objects, the hash byte
of the multi-pack-index and the `zero()` helper. A byte like that (`header[5] != 1`) cannot be found by pattern; the
twin with a multi-pack-index covers it.

Exceptions are written at the line with a reason (`// id-lint: LFS digest`), for `network_ssh.rs`, `native_lfs.rs` and the
two-length checks in `parse.rs`. A second rule in the same file: `Repository::open` of **another** repository only through
the shared open function of 4.1 (allowlist by file).

## 8. F1 on top of the seam

### 8.1 Steps, each a commit that builds and passes

S0a:

1. `object_id.rs` with its unit tests, and the lint with every file on its allowlist.
2. This lane's files (2.1) and `cache_tree.rs`.
3. The index reader (6.1) and `read_index`'s argument, with the size assertion.
4. The files of 2.4, in three commits: reads; `native_write/`; submodules. `merge_heads` gets its error here (1.3).
5. formats-ref's files (2.2): by that lane, or by this one with the coordinator's OK.
6. `native.rs`, History part, and `IdSet`.
7. One commit per file of 2.3. The allowlist is empty.

S1:

8. The guard (section 4) and its test. **Before** anything opens.
9. `Format::to_git2` for SHA-256; the index and multi-pack-index with SHA-256; the cache tree per format.
10. Open files/SHA-256 in `format_not_read_yet`; reftable/SHA-256 stays closed for formats-ref. Lift the status decline
    for `extensions.objectformat` (`native.rs` 1719), in the refresh lane's file.
11. Twins, speed cells, `CHANGELOG.md`, `docs/`.

### 8.2 Twins (engine against Git 2.56.1, on files/SHA-256 and the same on files/SHA-1)

- History page, with and without a commit-graph; a range; count of commits; the commits of another branch.
- Files of a commit; diff of a commit, staged and unstaged; the `index a..b` line with default `core.abbrev`, 40, 64 and `no`; a
  new and a deleted file (zeros); abbreviations with loose objects, a pack and a multi-pack-index.
- Status: clean, staged, unstaged, untracked, renamed, conflict, racy entry, sparse index, submodule.
- Branches, worktrees (detached and stopped ones too), inventory, reflog, stash list and a stash's files.
- Submodule details with the two formats mixed, both ways round.
- MERGE_HEAD with a shortened id: refused, nothing changed. On SHA-1; belongs to step 4.
- Every guarded write (4.2).

### 8.3 Speed cells (at night only, run by the coordinator)

- **SHA-1, candidate against its parent**, after steps 3, 6 and 7: history-20k, history-1m, status-5k, status-100k,
  refresh-edit, diff-unstaged, open-3k, and M1's memory. A large range without a commit-graph is needed for 6.2; I
  did not find an existing cell for it.
- **SHA-256, engine against Git**: the same cells on a files/SHA-256 fixture, ratio at most 1.00. The generators need an
  `--object-format` switch; that is the cells lane's file.

### 8.4 Size

- S0a: about 25 files and roughly 150 edited places, 11-15 commits, mostly mechanical. The two parts that need thought are the index entry
  and the `.ok()` sites.
- S1: the guard with its table (about 50 write calls) and the twins are most of it; the engine change itself is small.
- The old estimates (1-1.5 days and 3 days) are not re-measured. The time goes to build slots, suites and two nights of
  cells rather than to writing the code.

## 9. Paper trial of the F0 merge

`git merge-tree --write-tree`; objects only, no branch or worktree changed.

### 9.1 Results

| Merge | Result | Conflicts |
| --- | --- | --- |
| main 17b313e5 + formats-b 067cfa04 | clean, tree `c0574266` | none (`Cargo.lock`, `native_patch.rs`, `pick.rs` merged by themselves) |
| speed 0be225fe + formats-b | 1 conflict | `CHANGELOG.md` |
| merge-walk 59397cf7 + formats-b | 1 conflict | `CHANGELOG.md`, the same |
| main + speed (needed first) | 2 conflicts | `CHANGELOG.md`, `crates/sgd_core/src/lib.rs` |
| (main + speed) + formats-b, then + merge-walk | nothing further | - |

### 9.2 Resolutions

- `CHANGELOG.md`, speed + formats-b: keep both sides (speed's two Windows lines under "Fixed", and the Security line).
- `CHANGELOG.md`, main + speed: keep both. Main has the Security line about libgit2 1.9.8 in **two versions** (lines 20
  and 21): keep the second, which has the newer wording ("both say why in plain words"), and drop the first.
- After F0 that line is out of date, because it names 1.9.8; formats-b does not change it. It can say
  2.0.0: that version has all of 1.9.8's fixes (9.4).
- `lib.rs`, main + speed: keep both (`commit_graph_uses_for_tests` and `pub use native_incremental::WatchJournal;`).

**What the text merge hides:** with speed on main, `native.rs` has `options.pathspec(path);` in the loop over the watch journal's
paths (1276 on speed). In git2 0.22 it returns a `Result`. Left alone it is a warning (an error under clippy's `-D
warnings`), and a path that fails would be missing from the status. On an error, decline to the full read. A search by name
found no other changed function in the lines added by main, speed or merge-walk; only a build proves it. In uncommitted work
it found one: earlier today the main worktree's `tests/common/mod.rs` used `ConfigLevel::ProgramData`, which 0.22 does not
have. That change is no longer in the worktree; if it comes back, it needs a line without that level after F0.

After the merge: `python tools/gpui/licences.py generate`, then `check`; `cargo fmt --check`; clippy; the suites.

### 9.3 Hazard to fix in the F0 merge

libgit2 1.9.8 refused a SHA-256 or reftable repository at **every** `Repository::open`. 2.0 opens them. formats-b's gate
`format_not_read_yet` is only in `Git::open`, so the opens of **other** repositories (4.1, second check) lost their refusal.
By reading the code, not by running it:

- `stage_pointer` (`staging.rs` 714) puts the HEAD of an embedded SHA-256 repository into a SHA-1 index. libgit2 2.0
  writes the first 20 bytes without looking at the kind, and does not check a pointer's object: a wrong pointer is staged and
  no error shown. Git refuses.
- Submodule writes could write `HEAD` and reflogs as files into a reftable submodule, which Git would then not read.

Proposal: the shared open function with the gate comes **with F0**, before the seam, used at the sites of 4.1. Twins: a SHA-256 and
a reftable repository embedded in a SHA-1 one, and the same two as submodules. Git adds a reftable SHA-1 one normally; we
refuse it by name until formats-ref's work.

**Done on 2026-12-22** as `other_repository::open` on `nogit/sha256`, with the twins in `tests/native_other_formats.rs` (7 tests).
Run on both libgit2 versions, on 2.0 in the worktree of `nogit/formats-b` with nothing committed there:

| | without the change | with it |
| --- | --- | --- |
| 1.9.8 (`nogit/main` 17b313e5) | 1 of 7 passes: staging the folder reports success, a file inside it is staged, the other refusals do not name the format | 7 of 7 |
| 2.0.0 (`nogit/formats-b` 067cfa04) | 2 of 7 pass: staging both kinds of repository reports success, submodule commands and the push fail in the transport | 7 of 7 |

At F0: the commit fits formats-b as it is but for the neighbouring lines of `mod other_repository;` in `lib.rs`. Then
`format_not_read_yet` (`native_open.rs`) asks the same question a second time: let `Git::open` use `other_repository`'s
check, so that there is one. Not done now, because the file is formats-b's.

### 9.4 Does libgit2 2.0.0 have the fixes of 1.9.8?

**Yes, every one.** Compared: the vendored change 1.9.7 to 1.9.8 (`f86070c5`) against the vendored 2.0.0 of
`nogit/formats-b`, both with our own patches in them. Two checks: every line 1.9.8 added is looked for in the same file of
2.0.0, and every changed place of `src/` (105 hunks and one new file) is taken back from 2.0.0 on paper (`patch -R --dry-run`),
which works only where the fix is in its place. 101 of the 105 passed; the other four were read (marked "read").

| Fix in 1.9.8 | Files | 2.0.0 |
| --- | --- | --- |
| Checkout writes or removes outside the working folder through a link (among them GHSA-9346-3g96-rxw8, -45q8-xj86-49x5, -cfj8-gwwr-ghw4, -vvqg-227f-7j3w, -j8hq-x7pm-v8fm) | `checkout.c` | in |
| Conflict files: labels with separators, names that are already taken, files only ever created new | `checkout.c` | in; the list of taken names is written differently (2 hunks), same rule (read) |
| Removing empty parent folders follows a link | `futils.c` | in |
| A tree with two entries of one name | `tree.c` | in, on by default as in 1.9.8 |
| `git_apply` reads or writes beyond a link, or to an invalid path | `apply.c`, `reader.c`, `hashmap_str_icase.h` | in |
| Patch parser reads past its buffer; an empty last line in a hunk | `patch_parse.c`, `apply.c` | in |
| Control characters in an address (header and CONNECT injection); user name and password encoded again when an address is printed | `net.c`, `str.c`, `str.h` | in |
| An address with a scheme is not taken for an SSH path | `transport.c` | in |
| Pack objects above the size limit | `indexer.c`, `pack.c` | in |
| Endless loop on a cut-off pack or zlib stream | `delta.c`, `zstream.c` | in |
| Commit-graph checksum overflow (GHSA-938v-4265-7754) | `commit_graph.c`, `commit_graph.h` | in; the version check beside it now also accepts SHA-256 graphs (1 hunk, read) |
| Push or fetch between object formats corrupts memory (GHSA-cwpg-43gc-2778) | `remote.c`, `fetch.c`, `push.c` | in |
| Ids of the wrong length are refused by the object database | `odb.c`, `odb_loose.c`, `odb_pack.c` | in; one line takes the length from the id just checked (1 hunk, read) |
| Overflow of a number with `k`, `m` or `g` in the configuration | `config.c` | in |
| An object's type is taken from the tree entry | `object.c` | in |
| Empty submodule name; worktree lookup without a common folder | `submodule.c`, `worktree.c` | in |
| Newer xdiff and zlib | `deps/` | the same files (our build takes zlib from another crate) |

**Not decided:** which advisory number belongs to which row, beyond the seven above. The vendored sources name no
advisory of 1.9.8, and our notes only these. It does not change the answer, because the comparison covers all of 1.9.8's
code, not a list of advisories. The descriptions are mine, from the code. The new code of 2.0.0 (reftable, SHA-256) was not reviewed.

Seen beside it: 2.0.0 also bounds the strings an NTLM server sends (`deps/ntlmclient`), and 1.9.8 does not. Neither crate's
`build.rs` compiles that folder, so it does not reach us.

## 10. Decisions for the coordinator

Answered on 2026-12-22: 1 yes (formats-ref's files too, for the mechanical change), 2 this lane, after their merges,
3 yes, 4 yes.


1. The files of 2.4: to this lane?
2. The 19 contested calls (2.3): by the lanes themselves, or by this lane after their merges?
3. The gate for other repositories (9.3): as part of F0? I recommend yes; without it F0 is less safe than 1.9.8.
4. S0a's first part before the Go? It is safe on both versions (section 5).

## 11. Not verified

- Of the seam nothing was compiled. The 88 bytes, the 33-byte `Oid` in sets and "no measurable cost" are from reading.
- Of the hazard in 9.3, what 2.0 wrote into the index for the pointer was not looked at, only that staging reported success.
- The call-site list comes from two pattern searches and reading. A width in a form neither covers could remain; the
  SHA-256 twins are the second net.
