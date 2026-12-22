# S4: a clone's checkout through the engine's own writer

Agent "writer", 2026-12-22. Design only: no product code, no build, no timing. Read at nogit/writer 0be225fe; where
nogit/main differs it is said. Follows S4-clone-note.md.

How sure each statement is:

- **read**: from our code or libgit2's `checkout.c`;
- **seen**: tried today with Git 2.56.1 (MinGit, Windows) on small disposable repositories;
- **memory**: my knowledge of Git's source, to be pinned by a twin before anyone relies on it.

## 0. Short version

- Replace `checkout_head` plus the second pass (`after_checkout`) by one pass: prove the tree's names and attributes,
  write every file once with Git's bytes with our parallel writer, write the index once.
- It fits the existing code: `submodule_checkout::write_new_files` already does a first checkout this way. Clone needs a
  weaker proof (an empty folder has nothing to protect) and no refusals for filters, encodings and similar.
- It also removes libgit2's checkout, fed by an untrusted remote, from the clone (except the fallback in 3.7).
- **It isn't decided.** Nothing we have says where the 38-46 % excess over Git is. Tonight's `clone_phases` alone can't
  say it either, because it has no Git side: section 8 asks for two more cells from the same exe, and section 9 lists the
  outcomes that make this design the wrong answer.

## 1. Today's path (read)

`Git::native_clone`, `crates/sgd_core/src/network_native.rs` about 1262-1370:

1. Fetch into a stage folder, rename the stage's `.git` into the destination, remove the stage.
2. `self.open(path)`, then `Repository::open(resolved_folder(path))`. An unborn HEAD ends here.
3. `CheckoutBuilder::new().safe().recreate_missing(true)`, a progress callback ("Updating files", `can_cancel: false`),
   and `repository.checkout_head(..)`. An error becomes `error: <message>`, exit 1. On nogit/main 6b621e6a maps it
   through `native_write::duplicate_entries` first.
4. `network_clone_files::after_checkout`: for every index entry it resolves the attributes on one thread, then up to 8
   threads open the files that have a rule, compare, and rewrite the ones libgit2 wrote differently from Git. Then new
   stat data, a **second** index write, and the notices (case clashes, files left as stored, files not read).
5. Any error is wrapped as "The repository was cloned to ... but checkout failed." The repository stays.

`cancel` isn't looked at from step 2 on, and no post-checkout hook runs. This design keeps both as they are.

So a file with a rule is opened at least twice, everything in step 3 is on one thread, and the index is written twice.

## 2. What libgit2's checkout does, and what we must do

| Topic | libgit2 (read) | Git 2.56.1 | Our writer |
| --- | --- | --- | --- |
| Invalid names (`.git`, `GIT~1`, `aux.txt`, `trail.`, NTFS streams, HFS ignorables) | every path is checked before the first write; one bad path stops all | seen for `aux.txt` and `trail.`: `invalid path`, exit 128, no file, no index | `path_rules::refuse_path_with` for every path before the first write, same all-or-nothing result; `alias_problem` in the writer stays as a second lock |
| `core.protectNTFS`, `core.protectHFS` | honoured | honoured | `Protect` from the config, as the switch does. The writer's own alias lock ignores the setting: with `protectNTFS=false` Git wrote `LONGFI~1.TXT` (seen), and our lock refuses the whole checkout for `aux.txt` or `trail.` there. A twin must pin both; the second stays a named difference, because such a name can reach another file |
| `.gitmodules` as a link | refused | refused (memory) | `refuse_path_with` gets the mode |
| Long paths without `core.longpaths` | error at that file | seen: exit 128 at that folder, files before it written, no index | `too_long_for` before the first write: nothing written. Better than both, same exit |
| Executable bit | 0755 & umask | 0777 & umask (memory) | 0777/0666 & umask, as the switch |
| Links | after all files; a plain file with the target when `core.symlinks=false` | same (seen for `false`) | links last, one worker on Windows, `order_links`; the kind of a Windows link never found by touching a network target |
| Submodules | an empty folder, after the files | seen: an empty folder, clean, also without `.gitmodules` | `create_dir`. **To harden:** `AlreadyExists` is accepted today without a look; it must be a real folder, not a link |
| Case clashes | the last one written wins | section 2.1 | section 2.1 |
| Parent folders | `mkdir` with a name cache; 1.9.8 fixes links in it | links in the path are refused or replaced (memory) | `walk_folders_cached` refuses links and junctions |
| Attributes | some; the second pass repairs the rest | from the tree's `.gitattributes` | section 3.3 |
| Progress | per file | per file | `apply_with_progress`, at most 50 ms apart |
| Cancelling | no | Ctrl+C | no, as today |
| Failure halfway | stops at the first error; no index | exit 128, no index | section 4 |

Attribute file names (seen): Git does **not** apply `.GitAttributes` in capitals, nor a `.gitattributes` that is a link.
Our proof reads the tree's blobs by exact name, so it gives the same if it also checks the mode. Today's second pass
reads the disk and may differ here; I have not run it.

### 2.1 Case clashes on a disk that ignores case (seen, trees made with `core.ignorecase=false`)

| Tree, in index order | On disk after `git clone` | Status | Warning names |
| --- | --- | --- | --- |
| `C.TXT`, `c.txt` | `c.txt` with the last content | ` M C.TXT` | both |
| `A` (file), `a/victim.txt` | `a/victim.txt` | ` D A` | not named |
| `B/x`, `b` (file) | `b`; the folder `B` is gone | ` D B/x` | both |
| `D/x`, `d` (link outside) | `D/x`; no link | ` D d` | both |
| `D` (link outside), `d/x` | `d/x`; no link | ` D D` | not named |
| `D` (link), `d` (file) | the file | ` M D` | both |
| `G` (file), `g` (link) | the link | ` T G` | both |
| `D/x` (link), `d/x` (file) | the file, in a folder spelled `D` | ` M D/x` | both |
| `SAME.txt`, `same.txt`, equal content | `same.txt` | clean | both |
| `S` (submodule), `s/x` | `S/x` | clean | no warning |

The folder the links pointed at stayed empty every time. The rule: **the last in index order wins, but a folder with
files beats a link.** Exit code 0.

Our writer today lets the first win. For a clone the proof should decide the winners **before** anything is written, so
nothing is ever deleted: a loser gets an index entry with zero stat data (Git's own `C.TXT` entry has size 0) and no
write. This costs one hash of the folded paths and their folders; only if that finds a clash does the slower decision
run. Folding is ASCII.

Clashes that ASCII folding can't see (`É.txt` and `é.txt`) reach `create_new`, which refuses the second. Seen: Git lets
the last win there too. With parallel writers the winner would be a matter of luck, so names that are equal after
Unicode lowercasing (`collision_notice` compares that way today) go to one worker in reverse index order: the last wins,
as in Git, and the others are kept out and named. Names that differ only in NFC and NFD (macOS) are not found that way:
one is written, the other named, and which one is not fixed. **A named difference from Git**; not tried on macOS.

## 3. The design

### 3.1 The proof: `worktree_guard::prove_first_checkout`

Input: the engine, the repository, HEAD's tree. Output: the same `Token`, and a list of what to name in the notice. In
order:

1. The changes, from an empty tree to HEAD (`changes_between(None, commit)` is the model).
2. One listing of the root: it holds only `.git`. Otherwise it is refused; `check_empty_destination` ran just before.
   The root's identity is recorded, as for a switch (`root_holds`).
3. Every path: the rules of section 2 and the length. One bad path refuses the whole checkout, with nothing written.
4. Case clashes (2.1).
5. A `Plan` per file from the tree's attributes (3.3).

No look at the disk per path, no hashing, no comparison with an index.

### 3.2 The writer: a `first_checkout` flag in `Prepared`

- `second_look` is skipped: the proof saw nothing, and `create_new` answers whether that is still so, atomically. That
  saves one failing open per file.
- Nothing is ever deleted or replaced. The branches of `write_in_place_with` that delete aren't reachable with the flag,
  and a unit test asserts it.
- The `sgd-written` record is not written: it lets a second try of a switch accept its own files, and a clone has no
  second try.
- Order as today: files up to 16 MiB in parallel (`parallel_chunked`), larger ones one at a time, then links. Submodule folders
  are made among the small files, as in a switch.
- `Applied` gets the finished index entries, and the failed paths as a list, not only as sentences.

### 3.3 Attributes: each file written once, with Git's bytes

- `FilterCheck` with `ReadOrder::IndexThenFile` over `IndexView::after_switch`, which reads `.gitattributes` from the
  target tree. `Converter::plan`, then `Converter::to_worktree` while writing. This is what a switch does, so clone and
  switch then share one implementation of the conversion.
- A filter or an encoding the engine doesn't do (`Unconverted`, Git LFS included) must not refuse the clone: the file is
  written as stored and named, with today's wording (`left_notice`).
- An attribute file that can't be decided, or converter settings that are refused: as today, written as stored or with
  the defaults, and named. The existing `native_clone_worker_panic` twin fixes the wording for `core.safecrlf=bogus`.
  Git itself refuses to clone there (seen).
- Global and system attribute files and `info/attributes` count, as in a switch.
- The resolving is one loop on one thread today and stays so in step 1. If the timers show it matters, it moves into the
  workers' chunks.

### 3.4 What is safe to skip, given an untrusted remote

Safe, because each only protects something of the user's, and there is nothing of the user's in the folder:

- the look at each target, the comparison with an index, the staged and unmerged checks, `can_replace`, hashing of what is
  there: `create_new` and `create_dir` make the thing or fail, and never open or follow what is there;
- the second look, for the same reason. **Not verified:** that Rust's `create_new` on Windows does not follow a dangling
  link. A unit test with a dangling link and a dangling junction comes first; if it fails, the look stays.

Not skipped, because each protects against the content of the clone, or against another program:

- the path rules before the first write, and the alias lock in the writer;
- the walk over the parent folders that refuses links and junctions, with its cache and its 16-file flush;
- links after all files, so no file of the repository can be written through a link of the repository;
- submodule folders checked to be real folders;
- the root's identity check;
- the link rules that never touch a network target.

A program of the user's that puts files in the new folder during the clone: its files are kept and named. Git would
overwrite some of them (memory).

### 3.5 The index

- `IndexTxn` begins before the first file is written, as Git locks the index first, and commits once at the end.
- The entries come from the writer with the stat of the open handle, and go in through `IndexTxn::add_trusted`. `apply`'s
  own `index.add` looks every id up again; the blobs were just read, so that lookup proves nothing new.
- `mark_fresh` for the written paths, as the switch does, and the usual care for files written in the same second as the
  index. A clone writes for seconds, so the last ones matter: the twin compares `ls-files --debug` and the status.
- With `SwitchOwner::claim`, a lock left by a killed clone is recognised as ours later. Today a kill during `checkout_head`
  leaves no lock for most of the time, so without the claim this design would be **worse** after a kill. Needed.
- No `TREE` extension, as today. Git writes one (seen). A follow-up, in another lane's file.

### 3.6 `network_clone_files.rs`

`first_checkout(git, &location, &repository, progress) -> Result<Vec<String>>` does all of the above and returns the
notices. `after_checkout` stays for the fallback.

### 3.7 Names that are not UTF-8

`Job.path` is a `String`. Git clones such a tree on Windows too (seen: `caf\xe9.txt` becomes `café.txt` and then shows as
untracked). Our clone fails on it on Windows today and should work on Linux, where libgit2 writes the raw bytes. So a tree
with such a name keeps today's route, `checkout_head` and `after_checkout`: no regression, and the same failure on
Windows. The cost: libgit2's checkout stays reachable for a crafted remote, on 1.9.8 with its fixes. The alternative is to
refuse such names everywhere, which is a regression on Linux. I recommend the fallback until paths are bytes.

## 4. A failure halfway

| What | Result |
| --- | --- |
| Invalid name, too long a path | nothing written, no index, error naming the path |
| Disk full | stop; no index; error |
| One file can't be written (held, denied) | the rest is written; no index; error naming the files |
| A file made by another program meanwhile | kept, named in the notice; the clone succeeds |
| The folder was replaced | stop; no index; error |
| A panic in a worker | as an error, lock released |
| The app is killed | files without an index, plus our lock and owner file, recovered by the next write |

In every error the text stays "The repository was cloned to ... but checkout failed", and the files already written stay,
as Git leaves them (seen for the long path). No index means every file shows as deleted in the index, as after a failed
`git clone`.

**A decision for the coordinator:** a held file could instead be a notice with an index entry, as for a switch. I
recommend the error, because it is what both Git and we do today.

## 5. The change in `network_native.rs` (formats lane)

Inside `if repository.head().is_ok()`, everything from `CheckoutBuilder::new()` to `return` becomes:

```rust
let mut notes = std::mem::take(&mut clone_notes);
notes.extend(crate::network_clone_files::first_checkout(self, &location, &repository, progress)?);
return Ok((location, notes));
```

and the unused import goes. The progress text and the mapping through `duplicate_entries` move into `first_checkout`.
Nothing else changes there. Adding worktrees (`native_worktrees.rs`) also uses libgit2's checkout and could use the same
function later; that is formats-ref's file and not part of this.

**Before coding:** my branch lacks nogit/main's 6b621e6a, 8aee8297 and 5b9a398f (all touch this path) and libgit2 1.9.8.
The coordinator decides when nogit/main comes into nogit/writer.

## 6. Twins

Against Git 2.56.1, each comparing the bytes on disk, `ls-files -s --debug` (without times and inode), `status
--porcelain`, the exit, leftovers in `.git`, and `fsck --strict`.

- Existing, must pass unchanged: `native_clone_attributes`, `native_clone_random`, `native_clone_shape`,
  `native_clone_system_config`, `native_nonutf8`, `native_junction`, the unit tests of `network_clone_files.rs`, and
  nogit/main's libgit2 security tests. `native_clone_worker_panic` must be pointed at the writer's workers.
- New:
  1. every row of 2.1, plus the non-ASCII clash, with 1 and with 8 workers;
  2. invalid names (each kind alone and as the last of many: nothing may be written) and `protectNTFS=false`;
  3. a long path with and without `core.longpaths`;
  4. `.GitAttributes`, a linked `.gitattributes`, one in a subfolder, `info/attributes`, a global attributes file;
  5. links with `core.symlinks` on and off, a link to a folder that comes later, a link to a UNC path (no contact), and an
     outside folder that stays untouched;
  6. a submodule without `.gitmodules`, and with a link in its place;
  7. the executable bit under two umasks (Linux and macOS);
  8. a file and a junction put in the way at `worktree:create:<path>`; the root renamed;
  9. disk full, a failed write, a worker's panic, a kill with the lock held: section 4, row by row;
  10. a dangling link against `create_new` (3.4): the first test to write;
  11. a name that isn't UTF-8: the fallback;
  12. every tree with 1 and 8 workers gives the same result.
- The clone generator, 48 pairs by day within the 100-round limit, longer at the gate.

Each new check gets a run with its rule disabled, to show that it can fail.

## 7. Size (estimates)

| Part | Lines |
| --- | ---: |
| `worktree_guard.rs`: the proof and the clash decision | 200-250 |
| `worktree_writer.rs`: the flag, entries and failed paths in `Applied`, the submodule check | 100-150 |
| `network_clone_files.rs`: `first_checkout` | 100-130 |
| `network_native.rs` | about -25 |
| Tests | 600-800 |

Nothing is deleted while the fallback stays. Three commits: the writer's flag and the submodule check; the proof; the
switch-over with the twins.

## 8. Speed cells

**Tonight, with the exe that is already there.** I read `clone_phases`: it runs our clone twice, without attributes and
without Git. It gives the shares of our own time, from two samples. It can't show which share is larger than Git's.
`s4-timers.exe` also holds the two tests that can, and they print the same `S4T` lines for each of our clones:

```sh
SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1 SGD_BENCH_ROUNDS=9 SGD_BENCH_SIZES=20000 run s4-matrix $B/s4-timers.exe --ignored --nocapture --exact clone_matrix
SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1 run s4-pieces $B/s4-timers.exe --ignored --nocapture --exact checkout_pieces
```

`s4-matrix` takes about 17 minutes of cloning (27 pairs of about 37 s, from night-1219), plus the fixtures. If that is too
much, 5 rounds. I have no duration for `s4-pieces`. Its flaw: each round runs our clone first and Git's second, never the other way round, so a drift or a
warm cache favours one side. It is good enough for a 38 % gap, not for a verdict near 1.00.

**After the change** (new cells, order swapped every round, at least 9 pairs, valid runs only):

- 6,000 and 20,000 files; none, `text=auto`, convert-all; before, after, Git;
- 1, 2, 4 and 8 writers;
- 10 and 100 files, for the fixed cost;
- a few files of 64 MiB, with the peak memory: 8 workers each hold a blob and its converted copy, at most 16 MiB each
  before conversion.

Gate: at or below 1.00 of Git in every cell, and the small clones not slower than today.

## 9. When this design is the wrong answer

Per clone, from tonight's lines: **T** our total, **C** `checkout_head`, **P** `after_checkout`, **S = T - C - P** (fetch,
stage, rename, open), **G** Git's total. With *k* the gain of parallel writing, this design gives about
`S + resolving + C / k`. It has to come out below G. On night-1219's medians without attributes (T 20.76 s, G 14.45 s),
which only show the size of the task, 6.3 s have to go. If all of it had to come from parallel writing, C would have
to be at least 12.6 s at k = 2, or 9.5 s at k = 3; what the second pass no longer costs comes off that.

1. **S is close to G or above it.** The time is in the fetch or in the stage. No writer can fix that; look at the pack
   indexing and the connectivity check first.
2. **P holds most of T - G.** Then the small fix comes first: skip folders without rules, resolve in the workers, write
   the index once. No new proof, about a tenth of the risk.
3. **C is no slower than `git checkout -f`** in `s4-pieces`, and 1 or 2 don't hold either. Then our checkout is as good as
   Git's and the excess is not explained. This design might still pass the gate, by being faster than Git at something
   else, but the cause should be found first.
4. **C is mostly not file creation** (blob lookups, the attribute lookups of libgit2, the diff at its start). Then
   parallel creation gains little, and one worker of ours must be compared first.
5. **k is small.** If `sw12`, `sw48` and the create costs in `costs-a` show that parallel creation gains less than about 2
   on this disk with its on-access scan, or only from 4 writers up, machines with 1-2 cores stay above Git.

It is the right answer if C is most of T - G and more than about twice what must go, with k at or above 2.

I don't use the older numbers (network/note-clone-speed.txt, a loaded machine: 20,000 plain creates took 18.7-20.1 s with
one thread, 5.3-6.3 s with 4, 3.6-4.0 s with 8) for the decision. They only say that k can be large here.

Apart from speed: removing libgit2's checkout from the clone path is a security gain. If tonight's numbers say no, that
argument stays, but it is a different task with a different priority.

## 10. Questions for the coordinator

1. The two extra cells tonight (section 8)?
2. A file that can't be written: an error without an index (recommended) or a notice (section 4)?
3. Names that aren't UTF-8: the fallback (recommended) or a refusal (3.7)?
4. Clash winners as Git's, "the last wins", for clones only (recommended)? The switch keeps "the first wins".
5. When does nogit/main come into nogit/writer?

## 11. After the approval

Answers of the coordinator (2026-12-22): both extra cells are in tonight's runner; an error without an index that names the
files; the fallback for names that aren't UTF-8; a clone's clash winners follow Git. No product code before the night's
numbers are checked against section 9. The dangling link and junction test comes first, the lock's owner claim is in the
switch-over's commit, and the `protectNTFS=false` and NFC/NFD differences go into docs/ARCHITECTURE.md.

**A simpler way to the clash winners** (replaces "the proof decides the winners" in 2.1 and 3.1, step 4). The clashing paths
go to one worker in **reverse** index order. The last one is written first, and each earlier one then finds the name taken
and is kept out and named. Nothing is deleted either, and a folder that does tell capitals apart (NTFS allows that per
folder) still gets both files, where a decision made on the names alone would lose one. One exception, only for a clone: a
link that clashes with a folder goes after the folder's files, because there Git's clone keeps the folder. Git's `switch`
keeps the link, so the two differ in that one row of 2.1.

**Changed later the same day** (all benchmarks moved to one period just before the release): the design is approved for
coding without waiting for numbers, because it also takes libgit2's checkout off the path fed by untrusted remotes. Today's
route stays selectable in the same build, by an environment variable read once, so the final benchmarks compare both and
section 9 can still say no. The cells of section 8 belong to that period. Coding starts when nogit/speed is in nogit/main
and this branch has it.

**The dangling link test** (`native_writer_inplace.rs`, Windows, NTFS): `create_new` refuses a dangling link to a file, a
dangling link to a folder and a dangling junction, and makes nothing at their targets. So the second look can go. One thing
to build in: where a folder, a folder link or a junction has the name, Windows answers "access denied", not "exists". The
writer retries that for 300 ms and then calls it a failure, which in a clone would be an error for the whole checkout. The
new route must look at the name after such an answer and treat "something is there" as "kept and named".

## 12. The same clashes in a switch: a parity defect (probe, 2026-12-22)

Git 2.56.1's `switch` against ours (nogit/writer 0be225fe, dev-opt), Windows, each tree with 200 other files, ours once with
1 writer and three times with 8. Exit code 0 and no staged difference on either side; 1 and 8 writers gave the same every
time. The files are named in index order.

| Branch switched to | Git keeps, status | We keep, status | |
| --- | --- | --- | --- |
| `C.TXT`, `c.txt` | `c.txt`, ` M C.TXT` | `C.TXT`, ` M c.txt` | **differs** |
| `SAME.txt`, `same.txt`, equal content | `same.txt`, clean | `SAME.txt`, clean | only the spelling differs |
| `A`, `a/victim.txt` | `a/victim.txt`, ` D A` | `A`, ` D a/victim.txt` | **differs** |
| `B/x`, `b` | `b`, ` D B/x` | `B/x`, ` D b` | **differs** |
| `D/x`, `d` (link) | the link, ` D D/x` | `D/x`, ` D d` | **differs** |
| `G`, `g` (link) | the link, ` T G` | `G`, ` T g` | **differs** |
| `É.txt`, `é.txt` | `é.txt` | `É.txt` | **differs** |
| `D` (link), `d/x` | `d/x`, ` D D` | the same | equal |
| `D` (link), `d` | `d`, ` T D` | the same | equal |

**Git's switch lets the last in index order win, always. We let the first win**, except that links come after files. No
content is lost, since both are in the commit, but the file on disk and the status are not Git's. For the folder, link-in-a-folder and
non-ASCII rows our notice is also wrong: it says the file "changed while the branch was being switched", or that "a is a
file where a folder is needed".

**The L1 test doesn't compare with Git.** `l1_twins.rs` runs Git's switch once and only prints the result. What it asserts
is our own: the notices, and that the *first* of each pair is on the disk. It holds 1 and 8 writers equal to each other,
for files with ASCII letters. For the folder and non-ASCII rows nothing in the code fixes the order between writers; that three
runs agreed is luck of the timing.

**Built, on nogit/writer** (`find_clashes` in `worktree_writer.rs`), and different from the reverse order first proposed here.
Reverse order goes wrong when a loser is itself replaced (`AB/x`, `Ab`, `aB/y`) and when folders differ only in capitals (the
folder's spelling comes from the first path). So:

1. The names are played through in the index's order, in memory. That says which writes lose their place, and to which.
2. Folders spelled in more than one way are made first, with Git's spelling.
3. The losers wait. All other files are written as before, by any number of workers.
4. Then each loser is checked against the disk by file identity. If the disk has one thing under both names, the loser stays out
   and is named. If it has two (a folder that tells capitals apart), it is written.

Nothing is ever deleted for a clash. A branch without such names pays for one look at each path and each folder.

**Other writes** (all with Git's copy beside ours, unless it says otherwise):

- Fast-forward by merge and by pull go through this writer: tested. A submodule's first checkout and move do too, but their
  test (`native_submodule_clash.rs`) has not passed yet.
- A merge of two sides and a stash apply are refused by name before anything is written, where Git goes on.
- **New worktree doesn't use this writer** but libgit2's checkout. It gives Git's result except where a *link* comes first
  (`D` link with `d/x` or with `d`): the link stays there, with Git the file. That code is in `native_worktrees.rs`.
- **A merge drops the writer's notices** (`integrate.rs`), so a fast-forward by merge leaves files out without a word.

**After a switch that stopped halfway**, "switch again" is refused by name on such a branch, because the names on the disk are
now the gap of section 13. The two files must be removed by hand first. That was so before the fix as well.

**Not part of this fix:** if one of the two names is already on the disk, tracked and unchanged (`C.TXT` there, the branch adds
`c.txt`, or the reverse), Git switches and the added name wins (seen both ways). We refuse by name with nothing changed. That is
safe, but without a Git program there is no other way to get to that branch.

## 13. The separate gap: one of the two names is already on the disk (probe, Git 2.56.1, Windows; not built)

`X` is tracked and on the disk; the branch adds `x`, which differs only in capitals. Seen with `C.TXT` and `c.txt`, both ways.

| On the disk before | Git's switch | File on the disk afterwards |
| --- | --- | --- |
| `X`, unchanged; the branch adds `x` | switches, exit 0, no word | `x`, the branch's; ` M X` |
| the same, and the branch also changes `X` | switches, exit 0 | `x`, the branch's; ` M X` |
| `X`, unchanged, but spelled `x` on the disk | switches, exit 0 | `x`, the branch's; ` M X` |
| `X`, **edited, not staged** | **refuses**: "untracked working tree files would be overwritten: x" | the edit |
| `X` deleted and an own file `x` made | refuses in the same words | the own file |
| an untracked `x` or another spelling; the branch adds both | refuses, naming both | the own file |
| `X`, **edited and staged** | **switches, exit 0**, prints `M X` | `x`, the branch's; `MM X`. **The edit is gone from the disk** |

**Folders with other letters than ASCII:** a branch with `Ö/x` and `ö/y` is switched to as in Git, but we refuse the way back by
name, where Git goes. With ASCII letters the way back works. The proof compares spellings by ASCII letters only.

**Could an edit be lost?** Not one that isn't staged. A staged one leaves the disk without a warning; its content is still in the
index, so `git restore X` brings it back (over `x`). An edit made after staging makes the file count as edited, by Git's rule; I
did not try that row.

**The way back is worse.** From a branch with both names (`x` on the disk, ` M X`) to one with only `X`, Git deletes `x` and
writes nothing: ` D X`, and the file is gone from the disk although both branches have `X`. It exits 0. If `x` was
edited, Git refuses. The same happened in every row above that had switched and was then switched back, except where the branch
changes `X` too: there Git refuses.

**What we do today:** refuse by name, with nothing changed. No edit can be lost, but without a Git program that branch can't be
reached. For the user the way out is to rename one of the two files in a commit.

**What a fix takes:**

1. *The proof* (`worktree_guard.rs`): for a write whose name is on the disk under another spelling (`Look::CaseOnly`), look up
   the path that owns this spelling in the index. Tracked, and unchanged against its entry: allowed, and the old file is
   recorded as "seen". Anything else: refused, in Git's words.
2. *The writer:* the old file goes first, by its real spelling and only if it is still the one that was seen, then the new one
   is made with `create_new`. That is what a rename that changes only capitals does today. The old path becomes one more loser of
   section 12: notice, and an entry with no stat data.
3. *Staged edits:* I would refuse here, against Git, because the switch takes the file off the disk without a word. That is a
   difference from Git to be listed in `docs/ARCHITECTURE.md`.
4. *The way back:* the same rule gives Git's result, with the file missing. A notice should say so.

About 80 to 120 lines, most of them in the proof, and twins for the seven rows, each also with a folder and a link in place of
one name. The risk is in the proof: this is the one place where the writer would remove a file that the move doesn't name.
