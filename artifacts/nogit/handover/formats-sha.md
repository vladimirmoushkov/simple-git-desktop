# Handover: formats-sha (object ids of both lengths, SHA-256 reads)

State on 2026-12-22. For an agent on Linux who has the repository and these notes.

## 1. Goal

1. **Open gate** (done, needed by the libgit2 2.0 merge): a repository in SHA-256 or reftable met inside another operation is refused by
   name before the first write.
2. **S0a, the id seam** (not started): one file, `crates/sgd_core/src/object_id.rs`, is the only product code that knows 20/40 and
   32/64. No change of behaviour or speed for SHA-1.
3. **S1** (not started): SHA-256 repositories open for reading; every write to one is refused by name.

Reftable is another lane (formats-ref). SHA-256 writes come after S1.

## 2. Branch and commits

| Branch | State |
| --- | --- |
| `nogit/sha256` | `870c36f8` = `17b313e5` (then the head of `nogit/main`) + one commit, the open gate. No WIP commit, tree clean. |
| `nogit/formats-b` | `067cfa04`, libgit2 2.0.0 and git2 0.22.0, not merged into `nogit/main`. Not this lane's; nothing of this lane is on it. |
| `nogit/main` | has moved on to `1c603c57` (a push address fix in `network_native.rs`, and a WIP commit of another lane). `nogit/sha256` does not have these. |

`nogit/sha256` and `nogit/formats-b` merge without a text conflict (`git merge-tree`, not built as a merge).

## 3. The open gate: done

`crates/sgd_core/src/other_repository.rs`: `open` (refuses by name), `is_repository` (any format), `UnreadFormat`, `NotOpened`.
It works with either libgit2: 1.9.8 refuses these repositories itself and its message is recognised; 2.0 opens them and the
format is asked. Callers: `native_write/staging.rs`, `submodule_native.rs`, `submodule_clone.rs`, `network_policy.rs`
(the folder a push goes to). The rule is in `docs/ARCHITECTURE.md`, the user's side in `CHANGELOG.md`.

Tests: `crates/sgd_core/tests/native_other_formats.rs`, 7 tests. All runs on Windows with Git 2.56.1.

| libgit2 | Without the change | With it |
| --- | --- | --- |
| 1.9.8 (`17b313e5`) | 6 of 7 fail: staging the folder reports success, a file inside it is staged, the other refusals do not name the format | 7 of 7 pass |
| 2.0.0 (`067cfa04`, change applied there and taken out again) | 5 of 7 fail: staging both kinds reports success, submodule calls and the push fail in the transport | 7 of 7 pass |

Neighbouring suites with the change, on 1.9.8 only: `native_staging` 66 pass (19 left out: the names with speed, timing, perf, bench, flush_to_disk),
`native_submodule_content` 2, `native_submodule_net` 5, `network_native` 18, `native_submodules` 33 of 34. The one failure,
`a_panic_after_prepared_tells_the_hook_aborted`, was in its setup: `git.exe` did not start (0xC0000142) on an overloaded
machine. **It was not run again**, so it is not proven that the change has no part in it. After these runs only a
comment changed. Clippy compiled the final state and reports nothing in this commit's files. With `-D warnings` it stops at
errors that `nogit/main` already had: `native_write/integrate.rs` 707 and `native_write/worktree_writer.rs` 1346.

Not run: Linux and macOS, the full suites, `sgd_workspace` and `sgd_app`, the neighbouring suites on 2.0.

## 4. The advisory table: done

**Every code change that 1.9.8 made over 1.9.7 is in the vendored 2.0.0.** The table by fix is in
`artifacts/nogit/design/F1-object-id.md`, section 9.4. Method: every line added by `f86070c5` was looked for in the 2.0.0 tree, and
each of the 105 changed places in `src/` was taken back on paper (`patch -R --dry-run`). 101 passed; four were read:

- `checkout.c`, 2 places: the list of names already taken is written differently, same rule.
- `commit_graph.c`: the version check also accepts SHA-256 graphs; the checksum size is checked as in 1.9.8.
- `odb_pack.c`: the length comes from the id that was checked one line above.

Not decided: which advisory number belongs to which change, beyond seven; the sources name none. This does not change the answer.
Not reviewed: the new code of 2.0.0 itself. It was a comparison of sources, not a test.

So nothing of this lane still blocks the 2.0 merge, except running the tests of section 3 on the merge result.

## 5. Unfinished, file by file

- `crates/sgd_core/src/native_open.rs` on `nogit/formats-b`: `format_not_read_yet` asks the same question as `other_repository`. After the
  2.0 merge let `Git::open` use the one check.
- `crates/sgd_core/src/object_id.rs`: does not exist. API in the design note, section 1.
- All call sites of the design note, section 2: unchanged. Its line numbers are for `17b313e5`; search by name.
- `crates/sgd_core/src/native_write/commit.rs`, `merge_heads`: an unreadable `MERGE_HEAD` line is dropped silently, so a merge could
  be committed without that parent. Known defect, not fixed; it is part of step 4 below.

## 6. Next steps, in order

1. Take the current `nogit/main` into `nogit/sha256` as the lead decides, or have `870c36f8` merged into it first.
2. Run `native_other_formats` and `native_submodules` on Linux. `native_other_formats` needs Git 2.56 or later.
3. At the 2.0 merge: run `native_other_formats` on the merge without `870c36f8` (5 of 7 must fail), then with it (7 of 7). Do section 5's
   first point. Change the Security line of `CHANGELOG.md` to 2.0.0 (section 9.2 of the note, also on a `pathspec` change that no
   text merge shows).
4. S0a, section 8.1 of the design note, one commit each that builds and passes its focused tests:
   1. `object_id.rs`, its unit tests, and the lint with every file on its allowlist.
   2. The files of 2.1 and `cache_tree.rs`.
   3. The index reader and `read_index`'s argument, with the size assertion (6.1).
   4. The files of 2.4 in three commits: reads; `native_write/`; submodules. `merge_heads` gets its error here, with a test on SHA-1
      that fails before (Git accepts a shortened id there, we refuse it by name).
   5. The files of 2.2 (formats-ref's), for the mechanical change only.
   6. `native.rs`, the History part, and `IdSet`.
   7. The files of 2.3, one commit each, only after the lanes that change them have merged.
5. S1, steps 8 to 11: the write guard and its complete-list test **first**, then opening.

## 7. Decisions and traps

- **SHA-1 ids keep 20 bytes** in our own sets and index entries (the lead's decision). git2 0.22's `Oid` has 33 bytes: use it only for calls
  into libgit2. `IndexEntry` stays at 88 bytes: id 20, and for SHA-256 the other 12 bytes in a table of the file (6.1).
- Speed is measured only shortly before the release, so a cost shows late: keep section 6 strictly.
- Nothing opens SHA-256 before the write guard and its list test are in.
- This lane changes the 19 contested calls itself, after the other lanes: status part of `native.rs`, `worktree_guard.rs`,
  `worktree_writer.rs`, `path_removal.rs`, `merge_compute.rs`, `integrate.rs`, `pick.rs`, `native_stash_apply.rs`.
- `Oid::from_str` accepts short text and pads it with zeros. A `.ok()` after a parse turns "wrong length" into "absent" (1.3).
- In git2 0.22 a SHA-1 zero is not equal to a SHA-256 zero. Take zeros from the repository's format.
- Git stages a reftable repository's pointer in a SHA-1 one; we refuse it. A known difference until formats-ref's work.
- `worktree_guard.rs` also opens another repository, but only compares a HEAD; left alone on purpose.
- `main` is not clean under `cargo fmt`: a run over the crate changes over 20 files of others. Format only your own files.
- In a test that proves "nothing changed", leave out the times of folders. Windows updates them late, and taking `index.lock` changes `.git`'s.
- Keep one Cargo target folder per libgit2 version.

## 8. What needs Windows

Nothing of S0a or S1 by itself. Before a release, run `native_other_formats` and the submodule suites there again
(paths with backslashes, and `native_submodules`' unconfirmed failure).

## 9. Read first

1. `artifacts/nogit/design/F1-object-id.md`: the whole design; sections 1, 2, 6 and 8 for S0a, 4 for the guard, 9 for the 2.0 merge.
2. `artifacts/nogit/design/formats-sha256-reftable.md`: sections 0 and 6 (why libgit2 2.0).
3. `artifacts/nogit/handover/formats.md`: the 2.0 branch and which suites are still owed there.
