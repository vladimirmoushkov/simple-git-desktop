# Reftable defects in libgit2 2.0.0: the smallest reproductions

Two are for libgit2 (drafts: `../upstream-reftable-windows-path.md`, `../upstream-reflog-write.md`):

| Files | Defect |
| --- | --- |
| `windows_path.c`, `windows-path.sh` | below a non-ASCII path the store looks empty, and a write replaces it |
| `reflog_write.c`, `reflog-write.sh` | `git_reflog_write` makes update indices go backwards |

**Built against the unmodified 2.0.0.** `Cargo.toml`, `build.rs` and `main.rs` (goes in `src/`) build both C programs into one
exe, with `path` or `reflog` as its argument. The libgit2-sys folder they point at (`../pristine/sys`) is `third_party/libgit2-sys` of
067cfa04 with `route-b-patch8-repository.c.patch` and `route-b-libgit2-sys-0.19.0.patch` taken back
(`patch -R -p1 --binary`, then `patch -R -p2 --binary`; every hunk applied, only our README has no original).

**Could one of our patches 1 to 8 touch them?** No. None changes a file of `deps/reftable`, `refdb_reftable.c`, `refdb.c`,
`reflog.c` or the Windows file functions (`src/util/win32`). The nearest is patch 8 (`repository.c`), which only changes how long a
repository's path may be when it is opened. The programs ran against the unmodified code; the same damage was seen before with our copy, through the probe program.

**The suggested fixes were tried** in a second copy of the unmodified 2.0.0 with only those lines added: both programs then do what
the drafts expect.

The other defects of the design note (section 3.4) have their reproductions as tests in
`crates/sgd_core/tests/native_reftable_library.rs` on `nogit/reftable`: time zones, patterns (libgit2's pull request 7555 covers
it), the iterator's lost error, the leak. A linked worktree's HEAD log: commit in it through `git_commit_create("HEAD", ...)`, then
`git reflog` in both worktrees (seen with the probe program's `write`).
