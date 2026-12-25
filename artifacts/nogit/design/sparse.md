# Writes in a sparse checkout

Base `0b1a9348`. **[ran]**: seen with Git 2.56.1 in disposable repositories. **[read]**: only read, in
our own code. "Bit" is skip-worktree; "outside" is outside the patterns.

## 1. What Git does

1. **Patterns**: see the documentation of `git sparse-checkout`; `git sparse-checkout check-rules` answers for a path.
2. **Missing file**: everything counts as inside for `add`; a move leaves bits alone and new entries get none [ran].
   **Empty file**: a switch removes every clean file (cone: all but the top folder's) [ran].
3. **An entry whose file is on the disk loses its bit**, unless `sparse.expectFilesOutsideOfPatterns` is on: every command answers
   as if it had none, and the index file changes when a command writes it (section 8) [ran]. Cases: `sparse-present-behaviour.md`.
4. **A move also changes files that are the same in both trees**. A switch between equal trees
   removes a clean file that is outside, and writes a missing one that is inside but had the bit [ran]:

| Bit before | By the patterns | Working file | Index |
| --- | --- | --- | --- |
| yes | outside | not touched | target's entry, bit |
| no | outside, clean | removed | target's entry, bit |
| no | outside, changed, same in the target | kept, "not up to date" warning | no bit |
| no | outside, changed, differs in the target | the move is refused | unchanged |
| yes | inside, nothing there | written | no bit |
| yes | inside, something there | kept, "already present" warning | no bit |
| new entry | outside | an untracked file there stays, without a word, and then shows as modified | bit |
| new entry | inside | an untracked file there is overwritten in spite of an "already present" warning, an untracked folder removed without a word | no bit |

5. **`add -A -- <paths>`**: a path that is outside is not staged, tracked or not; the others are; the advice names it, exit 1 [ran].
   Bare `add -A` passes over a changed tracked file outside in silence [ran]. `apply --cached` stages a path outside too [ran].
6. **`restore --staged`** gives a restored entry no bit when it had none. If its file is gone it shows as deleted [ran].
7. **Conflicts outside** are written to the disk when HEAD's entry had the bit. When HEAD's file was present and clean, Git
   removes it and writes nothing: `UU` with no working file, in merge (twice) and in cherry-pick (once) [ran].
8. **Stash**: push takes changed files outside and restores the bit; apply writes the files it changes and clears theirs [ran].
   With `expectFiles...` on and a bit on a file inside, push lost an edit of it: it was not in the stash either [ran].
9. **Undo** (BUILD004: `read-tree --reset <parent>`) keeps the bits of entries that stay; one that comes back has none, so its
   file shows as deleted (full index) [ran].
10. **`worktree add`** copies the pattern file and, with `extensions.worktreeConfig`, `config.worktree` without `core.bare` and
    `core.worktree` [ran]. `git sparse-checkout set` turns that extension on, so both are needed.
11. **Sparse index**: folders wholly outside are collapsed again at each write; one present file opens it [ran].

## 2. What our code does today [read]

- `refuse_sparse_checkout` stands at every caller that is not open yet.
- **Undo** does not use `Index::read_tree` in a sparse checkout: that makes new entries, without bits, and all files outside would show as
  deleted. `SparseUndo` (`rewrite.rs`) changes the entries of the commit's files only.

## 3. Switch, fast-forward and pull

What Git does, case by case: `sparse-switch-behaviour.md`. Twins: `tests/native_sparse_switch.rs`.
Its cases with submodules and after an interrupted move: twins in `tests/native_sparse_writes.rs`.
`Border` (`native_write/sparse_move.rs`) finds under the lock what goes, what comes and what stays unseen; the proof and the writer do the
rest as in a full checkout. Without a pattern file no bit changes and the target's changes are written.

The later steps have their own sheets, with twins in `tests/native_sparse_writes.rs`: `sparse-merge-behaviour.md` (merge and
cherry-pick), `sparse-stash-behaviour.md`, `sparse-undo-behaviour.md`, `sparse-worktree-behaviour.md`,
`sparse-submodule-behaviour.md`, `sparse-index-behaviour.md`.

## 4. Order, one commit each

| | Opens | Files besides `sparse.rs` |
| --- | --- | --- |
| 0 | `.gitignore` from the index (reads) | `native_ignore.rs` |
| 1 | patterns, files that are there again, commit and amend | `commit.rs` |
| 2 | stage, unstage, lines, resolved conflicts | `staging.rs` |
| 3 | sparse index for 1 and 2 | `index_txn.rs` |
| 4 | switch, fast-forward by merge and pull | `branches.rs`, `integrate.rs`, `network_pull.rs`, `worktree_guard.rs` |
| 5 | undo, squash | `rewrite.rs` |
| 6 | stash push, then apply | the stash files |
| 7 | merge, abort, pick, take a side | `integrate.rs`, `pick.rs`, `abort.rs`, `native_conflict_side.rs` |
| 8 | worktree add, submodule checkout | `native_worktrees.rs`, `submodule_checkout.rs` |

Each step removes the guard only at its own callers.

## 5. Risks and their proofs

| Loss | Proof |
| --- | --- |
| Absent file committed as deleted | After every operation, the paths of the new commit's tree equal Git's; none leaves without a staged deletion |
| A present file overwritten or removed | Each case with an edited, an untracked and an ignored file at the path, also saved between proof and write (failpoint): bytes survive or the operation is refused |
| Matcher wrong by one path | Random patterns and trees against `git ls-files -t` after `sparse-checkout reapply`, both modes, both `ignorecase` values |
| Index damaged by expand or collapse | Expand, collapse, compare with Git's bytes without stat data; `git fsck`; versions 2 to 4; SHA-256; reftable |
| Stopped halfway | Kill at each failpoint: Git reads the index, no content is only in memory |

Twins read the entries and their bits from the bytes of the index file: `git ls-files` shows a bit as gone that the file still has. A random twin runs
operations over generated patterns. A run of 0 cases fails.

## 6. Refused by name

A present file whose bit stays because of `sparse.expectFilesOutsideOfPatterns` (point 8 loses edits); a split index; a
pattern file we cannot read as Git does; a blob missing in a partial clone; names that are not text, as today; each operation
until its step.

## 7. Decisions (coordinator, 2026-12-23)

1. Point 7, a conflict that Git leaves without a file: refused by name before anything changes, with the file and what helps
   (make the folder part of the checkout, or merge in a terminal). A known difference, for `docs/ARCHITECTURE.md` (step 7).
2. An empty pattern file: as Git. The proof shows that only files clean by content go, racily clean ones included, and never an
   ignored or untracked one.
3. The index is collapsed again as Git does it. Until step 3 a sparse index stays refused. If the collapse is hard to prove,
   leaving the index full comes first.
4. "Present on the disk" is an `lstat` that follows no link, for every parent too. An error other than "not there" refuses.
5. A guard goes at a caller only in the commit that has its twin, its random twin and its kill test.
6. Partial clone: an operation that need not read a missing blob does not fail for it; one that needs it is refused by name.
7. Hand-over after steps 0, 2, 4 and 7.

For steps 5 to 8 (the twins in `tests/native_sparse_writes.rs` ask for each of them):

8. **Undo** (step 5): files of the commit that the next commit would lack are named before anything changes, and the person is
   asked. In the core: a refusal of its own type with the list, and a parameter that says the person has agreed; after that as
   Git. They are the ones outside the patterns, and one inside that has the bit and is not on the disk. The answer is
   `UndoLeavesOut`, and the yes is that list given back (`Git::undo_commit_agreed`).
9. **A side taken of a conflict outside** (step 7): resolved as `git add --sparse` does; plain `git add` refuses the path.
   The same when the person resolves it by hand and marks it as resolved; an ordinary stage of a path outside stays refused.
   **When its file is not there**, "resolved" records the deletion as `git rm --cached --sparse` does (`git add --sparse` fails for it),
   but only after a yes: the person may have deleted the file, or Git may have left the conflict without one (decision 1), and index
   and disk are the same in both. The refusal has its own type and says that the file is recorded as deleted; a parameter says the
   person has agreed. The answer is `StageDeletes`, and the yes is that list given back (`Git::stage_agreed`). Cases 34 to 46 of the
   merge sheet; the twin `resolved_cases` needs no other step.
   **One call with a conflict and an ordinary path outside:** the conflict is recorded, the ordinary path is refused, and the error of the
   partly done call names both: what was recorded and what was not. No single command of Git does this; two in a row do. Everything is
   judged before the index is written, and it is written once. When a conflict's file is not there the question comes first; nothing of
   the call is recorded before the yes, and nothing at all after a no. It is the rule for a path inside and one outside in one call: Git
   and our staging record the one inside and refuse the other, exit 1, in either order [ran].
   **One message for every partly done stage in a sparse checkout**, with or without a conflict: first a sentence of ours with what was
   recorded (one or two names, from three on the number), then Git's list word for word, exit code 1 as today. When nothing was
   recorded the text is Git's alone. Tests compare Git's part word for word and our sentence on its own. Not `PartialWrite`: nothing
   stopped halfway. Built with step 7.
10. **A link in the place of a folder outside**: refused by name where Git removes it (steps 6 and 7: a conflict written
    outside, a stash apply), and in a move and an undo (steps 4 and 5) when a left-out file's name exists behind it.
    **A conflict marked as resolved** with a link above its path: refused by name as well, the link named, without
    a question and with nothing recorded, whatever is behind the link. `git add --sparse` refuses too; `git rm --cached --sparse` would
    record the deletion (cases 40, 45, 46).
11. **An untracked or changed file that Git loses** (steps 4, 6, 7): refused by name. **An ignored file:** as Git, which
    overwrites it where a new file comes inside.
12. **Merge abort** (step 7): an edited file in conflict outside is named first (`merge_to_abort`), then as Git.
13. **`.gitmodules` outside the patterns** (step 8): read from the index when it is not on the disk, as Git. Today: "No url
    found for submodule path". Submodule updates and the squash end as Git's otherwise.
14. **The sparse index** comes last.

8, 9, 10, 11 (untracked and changed files) and 12 differ from Git and are in `docs/ARCHITECTURE.md`.

## 8. Steps 0 to 2: what holds now

- A `.gitignore` outside the patterns still ignores: when it is not on the disk and its entry has the bit, its rules come from the index.
  A missing `.gitattributes` is read from the index with or without the bit. Both as Git [ran]; tests: `native_sparse_rules.rs`.
- Whether a file is ignored where a folder turns into a file is asked of the ignore reader in a sparse checkout, which knows the
  `.gitignore` files that are left out (libgit2's `is_path_ignored` reads the disk only).
- **When it is saved that a file outside is there again** [ran]. One file outside is there again, unchanged; then one command:

| Command | Tracked files older than the index | Written in the same second as the index |
| --- | --- | --- |
| `git add -A`, `git add` of an unchanged file | index file untouched, the bit stays in it | written, the bit is gone |
| `git add` of a changed file | written, the bit is gone | the same |
| `git restore --staged`, `git commit --allow-empty`, `git status` | written, the bit is gone | the same |

  It matters: saved without need, a file that is there during one `git add` and gone afterwards shows as deleted. The twins with
  generated writes in `native_staging/sparse.rs` compare it with Git.
- **Never staged as deleted:** a path outside takes no part in a stage. A new file in the place of a folder outside (or the
  reverse) is refused by name; Git stages it and drops the folder's entries [ran].
- **Known differences:** that refusal; a link in the place of a folder outside is not followed (with Git the entries whose name exists
  behind it lose the bit and show as deleted [ran]); Git's "could not open directory" warnings are not shown; a cone line that ends in a
  lone backslash is refused (Git warns "unrecognized pattern" and "disabling cone pattern matching" [ran]).
- A sparse index stays refused until step 3. Adding and removing a submodule do not ask for a sparse checkout.
