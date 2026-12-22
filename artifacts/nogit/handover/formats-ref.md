# Handover: references in reftable repositories (lane "formats-ref")

Branch `nogit/reftable`, from `nogit/formats-b` at `067cfa04` (libgit2 2.0.0 and git2 0.22.0, vendored in `third_party/`).

## Goal

The engine must read and write repositories that keep their references in reftables, without Git. The engine still refuses them
when it opens a repository (`format_not_read_yet` in `crates/sgd_core/src/native_open.rs`); that stays until reads (phase F2)
and writes (phase F4) are done. This branch holds only the patches to libgit2 that both phases need, with direct tests.

## Commits

| Commit | Topic | State |
| --- | --- | --- |
| `92fa0abb` | patch 11: a store that cannot be read is an error; UTF-8 paths on Windows | tested |
| `7284b82b` | patch 12: time zones, name patterns, a listing that cannot start | tested together with patch 10, not alone |
| `efe32a4b` | patch 10: a written reflog keeps the store's order | tested |
| `9d2821ea` | WIP patch 13: tables without their list; HEAD's handle | compiled, tests not run |
| `5800120a` | WIP patch 9: batches of references and logs (`Repository::reftable_apply`), and its tests | the library code compiled, the tests were never compiled or run |

Patches 11, 12 and 10 can be merged before 13 and 9. Each patch has a section with its reason and its diff in
`third_party/libgit2-sys/README.md`.

## Test evidence

All on Windows 11 with Git 2.56.1, test file `crates/sgd_core/tests/native_reftable_library.rs`. Nothing ran on Linux or macOS.
Clippy, the other tests of `sgd_core` and the full suites did not run on this branch.

- **Before any patch:** the ten tests that ran failed. Nine failed for the reason they describe. The tenth, a path over 260
  characters, was wrong and was replaced (see "Traps"). The iterator test ended the process with an access violation. The test
  of patch 10 failed with "misuse of the reftable API".
- **With the guard of patch 11 but without the path mapping:** a store below a non-ASCII path is an error, no longer empty.
- **With patch 11:** its seven tests passed. The tests for patches 12 and 10 failed, as they should.
- **Last run (13:49, exit 101), with patches 11, 12 and 10 as committed: 12 passed, 2 failed.** Both failures are the gap that
  patch 13 is to close; the code of patch 13 was not in this run:
  - `tables_whose_list_is_gone_or_empty_are_an_error`: `tables.list` is gone or has 0 bytes, but the folder has tables. libgit2
    took the store for a new one, and the write that should be refused succeeded.
  - `a_list_that_is_lost_is_an_error_and_no_table_is_deleted`, one of its four cases (the list is removed, then the handle reads
    and writes): the read was refused, as wanted, but the write after it started a new list, and the old table was deleted when
    the repository was closed. Cause, from reading the code: the old handle for HEAD sat in the worktree's slot, where nothing
    finds it, and deleted the tables that the new list did not name.
- **Object files:** with patch 11 no object of `deps/reftable` imports `open`, `unlink` or `chmod` from the C runtime; the
  unmodified ones do.

## Unfinished, file by file

- `third_party/libgit2-sys/libgit2/src/libgit2/refdb_reftable.c`
  - patch 13: `refdb_reftable_stack_check`, `refdb_reftable_is_table`, and `which = REFDB_REFTABLE_STACK_MAIN` in
    `refdb_reftable_stack_for`.
  - patch 9: everything from `refdb_reftable_apply_data` to `git_reftable_read_log`. Never run.
- `third_party/libgit2-sys/libgit2/deps/reftable/stack.c`, `reftable-stack.h`: `reftable_addition_is_committed` (patch 9).
- `third_party/libgit2-sys/libgit2/include/git2/sys/refdb_backend.h`, `third_party/libgit2-sys/lib.rs`: the declarations.
- `third_party/git2/src/reftable.rs`: the safe wrappers. Compiled with rustc on Windows, never run, no clippy.
- `crates/sgd_core/tests/native_reftable_batch.rs`: 14 tests, most of them twins with Git. **Never compiled**: expect small
  compile errors.
- `crates/sgd_core/tests/native_reftable_library.rs`: `a_second_look_at_head_lets_go_of_the_tables_that_git_replaced` (Windows)
  passed without patch 13 as well. It does not show the defect. Make one that does, or remove it.
- `licenses/THIRD-PARTY-LICENSES.txt` was regenerated only in the last commit, for all patches. In the commits of patches 11, 12, 10
  and 13 it does not match `tools/gpui/licences.py`, so regenerate it (`python tools/gpui/licences.py generate`; it needs Cargo's
  metadata, no build) if those are merged without patch 9.

## Next steps, in order

1. `cargo test -p sgd_core --test native_reftable_library`. On Linux the path tests pass without patch 11 too; the guard's tests
   must pass. All tests are expected to pass with patch 13. If they do, reword the commit (it is a WIP) and the "State" line
   in section 13 of the README.
2. `python tools/gpui/licences.py check`; if it fails, `generate`, and commit the result.
3. `cargo test -p sgd_core --test native_reftable_batch`. Fix what does not compile, then compare each twin with Git. Then remove
   the WIP. Not covered by any test: a reload or a merging of tables that fails after the commit (it must count as written).
4. `cargo clippy -p sgd_core --all-targets -- -D warnings`, `native_open` (reftable is still refused), `native_index_untouched`.
5. Report. Then S0b: move today's reference code into `crates/sgd_core/src/ref_store.rs` (design note, section 1). It waits
   until the lane that changes the object ids says that its change of those files is in.
6. Then F2 (reads) and F4 (writes) through `RefStore`.

## Decisions

- Option T3 of the design note: one batch function, one table for each store, every store locked before anything is compared.
  The files backend keeps `transaction()`.
- The engine never calls `Reflog::write` on a reftable repository. Patch 10 is there so that nobody falls into it.
- HEAD on a switch (rule H2): check, write the files, then compare HEAD under the store's lock and write it. A refusal after files
  were written keeps the sentence "Do not commit yet". Only then is another program's lock waited for, up to 1 s.
- The answer of a batch: an error means nothing changed; `Done`; or `WorktreeStoreNotWritten`: the shared store was written, the
  linked worktree's own was not (for a commit: the line in HEAD's log). That one must not be done again.
- The wrappers are in `third_party/git2`, so that `sgd_core` has no unsafe calls and no dependency on libgit2-sys. Names and texts
  are bytes, ids carry their format.
- The changed reftable files are BSD-3-Clause: their notices stay, and each change is marked "Simple Git Desktop".

## Traps

- **A reftable path over 260 characters cannot be tested on Windows.** libgit2 opens no Git folder, a linked worktree's included,
  that is longer than 192 characters (168 without patch 8), and a store's longest file name adds 59. Issue 7622 had a sentence
  that said otherwise; it was removed on 2026-12-22 with the owner's OK.
- `git refs verify` reports nothing about backward update indices or lost log entries. Compare the logs themselves.
- Git closes a "dropped" log line by rewriting the next newer line at its own key with a corrected old id
  (`a_dropped_log_line_is_closed_over_as_git_does`).
- A pattern for names in libgit2: pull request 7555 of libgit2 has part of patch 12. When a release has it, keep the rest.
- `cargo fmt` reformats files of others on this branch. Use `rustfmt --edition 2024 --config-path . <file>`.
- The twins need Git 2.45 or later (`SIMPLE_GIT_DESKTOP_TEST_GIT` names another one); the newest is the reference.

## Needs Windows

- The path mapping of patch 11 (`open`, `unlink`, `chmod` in `reftable-system.h`): its three tests prove something only there.
- `a_store_that_cannot_be_read_again_is_closed`, `a_second_look_at_head_...` and
  `a_batch_that_stops_between_the_stores_says_what_is_written` are compiled only on Windows. The last one is the only test of
  `WorktreeStoreNotWritten`; on Linux a read-only store folder may do the same.
- The limit of 192 characters.

## libgit2 issues

- https://github.com/libgit2/libgit2/issues/7622: the paths on Windows (patch 11).
- https://github.com/libgit2/libgit2/issues/7623: `git_reflog_write` (patch 10).

**Post nothing more on either, and report nothing else, without the owner's OK.** Not reported: the other defects of the design
note, and HEAD's handle (patch 13).

## Read first

- `artifacts/nogit/design/F2F4-ref-store.md`: the seam, every reader and writer today, the decisions, the defects A to G.
- `artifacts/nogit/design/F1-object-id.md`: the change of the object ids that S0b waits for.
- `artifacts/nogit/formats-probes/reftable-repros/README.md`: small C programs that show both reported defects.
- `third_party/libgit2-sys/README.md`, sections 9 to 13, and `third_party/git2/PATCHED.md`.
