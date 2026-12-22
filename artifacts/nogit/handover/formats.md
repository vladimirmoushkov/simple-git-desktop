> **Windows machine only.** Paths, the slot script and its variables below do not exist on the Linux machine: see `START-HERE.md`.

# Handover: the formats lane (SHA-256 and reftable repositories; libgit2 2.0, "Route B")

State on 2026-12-22, written so a new agent can continue without the earlier conversation. The design and the evidence
are in `artifacts/nogit/design/formats-sha256-reftable.md`: section 0 is the one-page answer, 1.4 and 2.3 list our code
that assumes SHA-1 or reference files (file:line at `a7fe11c1`, so search by name now), 3 is the phase plan, and 6 is
the Route B spike result. The probes and scripts are in `artifacts/nogit/formats-probes/`.

## 1. Where things are

| What | State |
| --- | --- |
| Worktree | `D:\dev\sgd-wt\nogit-network`, on `nogit/formats-b` at `067cfa04`, **clean** (no changes, no stash). The night's G2 cells read `tools/nogit/run-perf-checkpoint.ps1` from it: leave it unchanged until the night of 22/23 December is over. |
| `nogit/formats` | `6b621e6a` = `a7fe11c1` + `f86070c5` "Dependencies: libgit2 1.9.8 (security fixes)" + `6b621e6a` "Errors: libgit2's refusals of a doubled tree entry and of a control character in an address, in plain words". **Both are merged into `nogit/main`** (`730510ed`, `ab850dc3`). Nothing else is on the branch. |
| `nogit/formats-b` | `067cfa04`, the Route B spike, **not merged**: `6b621e6a` + `8f63c0bd` (libgit2-sys 0.19.0+2.0.0 and git2 0.22.0, our patches re-applied, the API ported, `native_index_untouched` tests) + `6cc9fc62` (patch 8, `repository.c`) + `067cfa04` (the open gate: SHA-256 and reftable repositories stay unsupported, named; the engine version test made version-neutral; rustfmt of the port). Its base is `a7fe11c1`-era `nogit/main`, so it must be merged with today's `nogit/main` before F1 (expect conflicts only in `Cargo.lock`, `licenses/THIRD-PARTY-LICENSES.txt`, and in files where other lanes changed the ported lines). |
| Build folders | `D:/sgd-build/nogit-network`: libgit2 1.9.8 (`nogit/formats`). `D:/sgd-build/nogit-network-b`: libgit2 2.0 (`nogit/formats-b`). Keep one folder per libgit2 version: in a shared folder, each version's builds overwrite the other's. The slot refuses a folder on C: and any build below 35 GB free. |
| Night inputs | `%TEMP%\simplegit-formats-bench\`: `cells-1222.sh`, `bin\formats-probe-198.exe` and `bin\formats-probe-20.exe` (the probe against each libgit2), `bin\app-198\simple-git-desktop.exe` (dev-opt build of `6b621e6a`, sha256 `d9de84bf…`), `bin\app-20\simple-git-desktop.exe` (dev-opt build of `067cfa04`, sha256 `5e68b799…`), the `sha1` and `sha256` fixtures (the same history, made by Git 2.56.1 from `stream.fi`, `gen_stream.py`), `gitconfig`. Something on this machine deletes files with old modification times under `%TEMP%`: extract archives with `tar -xzmf`, and refresh the times (`find … -exec touch -c {} +`) before a later night. |
| Downloads and logs | `%TEMP%\simplegit-formats-crates\`: the three `.crate` files, which the owner approved and whose SHA-256 matches the crates.io checksum (libgit2-sys 0.18.9+1.9.8, 0.19.0+2.0.0, git2 0.22.0), their unpacked copies, and the run logs (`full-20.txt` is the full 2.0 run). It can be deleted once Route B is decided. |

## 2. The functional suites on libgit2 2.0 (`nogit/formats-b` at `067cfa04`)

Run on 22 December (work hours, functional only), `CARGO_TARGET_DIR=D:/sgd-build/nogit-network-b`, transport tests on
(`SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`), Git 2.56.1 as the tests' Git. The machine was at 100 % CPU from other work, so
the run was slow, and it was stopped at 10:26 for the handover deadline. The log is
`%TEMP%\simplegit-formats-crates\full-20.txt`.
- **`sgd_core`, run so far:** the lib and 78 test binaries, **1133 passed, 0 failed**, 14 ignored.
- **Stopped mid-run:** `native_submodules`. It had passed on 2.0 in the night's focused run, like `native_transport`,
  `native_worktree_add`, `native_worktree_remove`, `network_native`, `patch_equivalence` and `status_equivalence`.
- **Still owed on 2.0, never run there:** the `sgd_core` binaries `native_wiring`, `native_write`,
  `native_write_attributes_system`, `native_write_generated`, `native_write_global_config`, `native_write_safety`,
  `native_writer_inplace`, `network`, `no_git_lookup`, `open_status`, `operations`, `refresh_read`, `stash`,
  `submodule_status`, `submodule_status_native`, `submodule_stream`, `submodules`, `sync_commits`, `transfers`,
  `unpushed`, `write_route` and `writes` (the `*_speed` and `speed_up` binaries are speed tests, for the night).
  Also owed: the **`sgd_workspace` and `sgd_app` suites**, and the self-checks. They run tonight after the measurement
  cells, or in the new team's first night:
  `cargo test -p sgd_core --profile dev-opt --locked --no-fail-fast --test native_wiring --test native_write … --test writes -- $SKIP`,
  then `cargo test -p sgd_workspace -p sgd_app --profile dev-opt --locked --no-fail-fast -- $SKIP` (section 7).

Before the last two commits, the focused set (the lib and 46 test binaries) found four failures, all fixed on the branch:
- the engine description test expected "libgit2 1." (made version-neutral);
- `native_conflict_attrs` and `network_native`'s clone stage folder: "path too long". libgit2 2.0 reserves room for a
  SHA-256 id below every repository folder on Windows, 24 characters more than 1.9. This is patch 8;
- `native_open::another_object_format_is_unsupported_not_guessed`: 2.0 opens SHA-256 repositories, so the engine now
  refuses them by name (`native_open::format_not_read_yet`, which also refuses reftable; new test
  `a_reftable_repository_is_unsupported_not_guessed`).

Also proved on 2.0: `native_index_untouched` (3: a status and a diff leave the index's bytes and mtime unchanged, with a
control that a refresh asked for does write), `native_libgit2_security` (5), `native_transport` (26), `native_g2` (6).
`cargo check` of `sgd_app` and `sgd_workspace` is clean, the app builds, and clippy on `sgd_core` finds nothing in the
spike's files. Lint failures that are **not** this lane's and also exist on `nogit/formats`: clippy in
`native_write/worktree_writer.rs` (`needless_range_loop` near 1346, `assertions_on_constants` near 1938),
`tests/native_fetch_differences.rs:339` (`type_complexity`), `tests/native_memory_probe.rs`,
`tests/native_writer_inplace.rs:11` (unused import); rustfmt in `native_write/branches.rs`, `native_write/path_removal.rs`,
`native_write/worktree_writer.rs` and `network_native.rs` (the `follow_remote_head` call). CI's `cargo fmt --all --check` and
`clippy -D warnings` fail on them.

Not run on 2.0: macOS and Linux (see the gaps), the self-checks and renders (`simple-git-desktop --selfcheck --area all`),
and the speed and timing tests (night only).

## 3. Tonight's measurement and the go/no-go rule

The night runner `artifacts/nogit/perf/night-1222/runner.sh` sources `%TEMP%\simplegit-formats-bench\cells-1222.sh`
(step 4b), after the S4, M1, large-file and speed-lane cells. The runner stops starting cells at 06:15, so the last
formats cells may not run. Each cell is `run <name> pwsh -NoProfile -File <script> …` through the slot with
`SGD_MEASURE=1`. A try is valid only when the slot log shows a start CPU of 25 % or less: the runner then copies
`<name>.log` to `<name>.valid.log` in the night folder, and `run.log` says `<name> attempt N cpu X`.

1. **`formats-micro`** (`formats-probes/bench_formats_b.ps1`): the same SHA-1 repository read by libgit2 1.9.8 (20-byte
   `Oid`) and 2.0 (33-byte `Oid`). It runs 6 rounds, alternating which version goes first, plus 2.0 on the SHA-256 twin
   for information. Each line reads `round N <version>: object format: …, size_of Oid … | peak MB: working set … private … | median ms: walk … tree … index … status … diff200 … exit=0`.
   It is in `night-1222/formats-micro.log` and in `%TEMP%\simplegit-formats-bench\bench-b-results.txt`.
   To read it: per metric, take the median of the 6 rounds for `1.9.8` and for `2.0.0`, then the ratio 2.0 / 1.9.8.
   The micro bench explains a regression; it does not decide.
2. **`formats-g2-<series>`** (`formats-probes/g2-cell.ps1` → `tools/nogit/run-perf-checkpoint.ps1 -Baseline <1.9.8 app>
   -Candidate <2.0 app> -Rounds 5 -MaxLoad 0 -Only <series>`). Series in this order: history-20k, status-5k, open-3k,
   refresh-edit-5k, diff-unstaged, status-100k, refresh-edit-100k, history-1m. Each try writes
   `night-1222/formats-g2/<series>-<HHmmss>/perf-checkpoint.md`. Its table says "A, BUILD004" because the tool's labels
   are fixed, but here **A is the 1.9.8 build and B is the 2.0 build**; a note at the top of the report says so.
   **B / A is the cost of 2.0 for a SHA-1 user.** Check the "disturbed" line under each series: a series whose runs
   were all disturbed counts only as a hint.

**Go/no-go for Route B** (the owner's rule: anything above 1.00x against Git or BUILD004 is a defect to dig into, with no
1.5x allowance):
- **Go** when every valid G2 series has B / A ≤ 1.00 on each of its metrics, and the full suites pass on 2.0 (section 2).
  A ratio above 1.00 is re-measured on a later night before it counts. If it is confirmed and our code causes it (for
  example a `HashSet<Oid>` or `Vec<Oid>` in `native.rs` `range_set`, or the M1 reader), fix it and measure again. That
  is not a no-go.
- **No-go** (stay on 1.9.8 and take Route A of the design note) when a regression above 1.00 is confirmed and lies in
  libgit2 2.0 itself, for example the larger `git_oid` in revwalk or tree parsing, as the micro bench shows, and it cannot
  be offset elsewhere. Also no-go if a suite failure on 2.0 needs more than a small patch.
- The decision belongs to the coordinator ("F1-F6 start only after the lead's OK on that report"). After a go:
  1. merge `nogit/formats-b` with `nogit/main`;
  2. rerun the suites;
  3. run the normal G2 checkpoint of the merged 2.0 candidate against BUILD004 (the release gate, unchanged);
  4. run the M1 memory trace on the 1,000,000-commit fixture (the larger `Oid` in every id collection);
  5. merge into `nogit/main` with the open gate in place, before F1.

## 4. Known gaps of libgit2 2.0 (each is an F-phase task; section 6 says which)

1. **Reftable transactions:** `git_transaction` fails with "backend does not support locking"
   (`libgit2/src/libgit2/refdb_reftable.c`, a "TODO: transaction API"). The fetch applies its references in one
   transaction (`network_refs.rs`, `repo.transaction()` at three places: 459, 734 and 744 on formats-b), so a fetch into a
   reftable repository fails. Fix in libgit2 (patch 9: lock/unlock that collect the updates and write one table at the
   end, as Git does) rather than in our code.
2. **`Reflog::write` on reftable** (`refdb_reftable_write_reflog_table`) writes a table whose `min_update_index` is
   `UINT64_MAX` when the reference already had log entries. Once afterwards, Git 2.56.1 aborted on `branch -D`
   (`refs/reftable-backend.c:1689`, `ret != REFTABLE_API_ERROR`); after `git pack-refs` the repository was fine, and a
   second try did not reproduce it. `network_refs::write_clone_logs` (`log.write()` near line 383 on formats-b) uses it.
   Fix in libgit2 (patch 10) or avoid `Reflog::write` on reftable. The twin: our write, then `git refs verify --strict`,
   `git branch -D`, `git pack-refs`, and `git reflog` all succeed.
3. **macOS HTTPS** is OpenSSL checked against the system trust store (SecTrust) in 2.0, no longer SecureTransport. Review
   `network_policy`'s macOS handling of `http.sslCAInfo`, `http.sslCAPath` and `http.sslBackend` on a Mac (CI's macos-15
   job), with the HTTPS tests of `native_transport`. This cannot be tested on Windows.
4. **`ProxyOptions::url` can fail** in git2 0.22 (a NUL byte in the URL). `network_conn.rs` (near line 888) ignores the
   error for now (`let _ = options.url(raw.trim());`, with an F-phase comment), so such a proxy setting means a direct
   connection. Make it a named refusal (`refused("proxy", …)`) with a twin: a proxy address with `%00` is refused and
   nothing is sent.
5. **The ProgramData configuration level is gone** (`git2::ConfigLevel::ProgramData`, `GIT_CONFIG_LEVEL_PROGRAMDATA`). The
   port removed it from `config_context.rs`, `native_open.rs`, `settings.rs` and two test harnesses
   (`native_transport/harness.rs`, `native_merge_generated.rs`). `config_programdata_ignored` passes on 2.0, so the
   engine still ignores `%PROGRAMDATA%\Git\config`, as it was pinned. Nothing is left to do except keep that test.

Also changed in 2.0 and already handled: status and diff refresh the index's stat data by default (patch 7, proved by
`native_index_untouched`); a repository folder 24 characters shorter than before was the Windows limit (patch 8); the
reftable library's licence (BSD-3-Clause, Google LLC) is in `THIRD-PARTY-NOTICES.md` and `licences.py`.

## 5. Our libgit2 and git2 patches, and how to re-apply them

`third_party/libgit2-sys/README.md` holds each patch's reason, its test and its exact diff. On formats-b they are:
1. `sysdir.c`: no lookup of `git.exe`, `git.cmd` or Git's registry keys on Windows (`libgit2_system_dirs`).
2. `transports/winhttp.c` and `util/net.c`: the Windows transport and redirects (`native_transport`, `native_g2`).
3. `config.c` and `config_file.c`: a setting without a value (`native_null_values`).
4. `transports/http.c`: no empty password first.
5. `credential.c`, `credential.h`, `ssh_libssh2.c` and `lib.rs`: the agent key that a public key file names
   (`git_credential_ssh_key_from_agent_matching`).
6. `attr.c`: an attribute lookup does not resolve the folder again.
7. `diff_generate.c`: a status or diff never writes the index unless asked (`native_index_untouched`). This one is new
   for 2.0.
8. `repository.c`: the longest repository folder on Windows is the same as in 1.9 (`native_conflict_attrs`,
   `network_native`). This one is new for 2.0.

The git2 patches are in five files: `remote.rs`, `remote_callbacks.rs`, `repo.rs`, `util.rs` and `cred.rs`. Their reasons
are in `third_party/git2/PATCHED.md` (no panic on text that is not UTF-8; `Cred::ssh_key_from_agent_matching`).

To re-apply on a new version, follow "Upgrading libgit2-sys" in the README, plus these steps:
1. Downloading a crate needs the owner's OK. Compare the `.crate` file's SHA-256 with the `checksum` from crates.io's API.
2. Unpack it with `tar -xzmf` into a new, empty `%TEMP%` folder.
3. Copy it over `third_party/libgit2-sys`, deleting files that are gone upstream and keeping the README.
4. Apply `artifacts/nogit/formats-probes/route-b-libgit2-sys-0.19.0.patch` (patches 1-7 and the README, made against the
   pristine crate; `patch -p2 -d third_party/libgit2-sys < …`).
5. Apply `route-b-patch8-repository.c.patch` (`patch -p1 -d third_party/libgit2-sys < …`).
6. For git2, apply `route-b-git2-0.22.0.patch` (`patch -p2 -d third_party/git2 < …`). Then remove the repository files
   the vendored copy leaves out (see PATCHED.md).
7. Check that `diff -ruN <pristine> third_party/libgit2-sys` shows exactly the twelve libgit2 files, `lib.rs` and the README.
8. Update the versions and the checksum in both READMEs and the workspace `Cargo.toml` comments, refresh `Cargo.lock`,
   and run `python tools/gpui/licences.py generate` and then `check`.
9. Run the tests listed under each patch.

## 6. Phases F1-F6 as tasks (Route B, after a go)

**The four fixture kinds.** Every twin runs on each kind that applies:
- files/SHA-1 (today's fixtures);
- files/SHA-256 (`git init --object-format=sha256`);
- reftable/SHA-1 (`git init --ref-format=reftable`);
- reftable/SHA-256 (both options).

Make the same history in each kind with `git fast-import` from one stream (`formats-probes/gen_stream.py` makes one).
Git 2.56.1 is the oracle (`SIMPLE_GIT_DESKTOP_TEST_GIT=D:/dev/sgd-wt/tools/mingit-2.56.1/cmd/git.exe`); Git 2.46.2's
`git daemon` and `http-backend` serve as second servers. MinGit has no `http-backend`; `formats-probes/mini_daemon.py`
is a git:// bridge.

**Order.** First one agent lays two seams, alone, so that two agents can then work in parallel without touching the
same files:

| Task | Content | Files | Size |
| --- | --- | --- | --- |
| **F0-merge** | Merge `nogit/formats-b` with `nogit/main`, rerun the suites, and do the four steps after a go (section 3). Same agent: gap 4 (proxy URL refusal). | `Cargo.lock`, `third_party/*`, the ported files | 1 day |
| **S0a: the id seam** | New `crates/sgd_core/src/object_id.rs`: `format(repo)`, `hex_len(format)`, `parse_id(repo, text)`, `zero_id(format)`, `hash_blob(repo, bytes)`, `hash_file(repo, path)`, `empty_tree(format)`, `open_index(repo, path)`, `new_index(format)`. In this task they keep SHA-1 behaviour only. Replace every SHA-1-only call mechanically (inventory 1.4: `Oid::from_str` about 41 sites, `from_bytes`, `hash_object`, `hash_file`, `Index::new/open`, `ZERO_SHA1`, `len() == 40`, `[u8; 20]`). Move `reorder_cache_tree` out of `native_worktrees.rs` into `cache_tree.rs`. Add a lint test that greps `crates/` for the raw calls. The suites must pass unchanged. | many files, once | 1-1.5 days |
| **S0b: the ref seam** | New `crates/sgd_core/src/ref_store.rs`: `RefStore` with a files backend, which is today's code moved, not rewritten. It covers the HEAD of a given worktree (read, and write under `HeadLock`), the root refs (`ORIG_HEAD`, `CHERRY_PICK_HEAD`, `REVERT_HEAD`, `AUTO_MERGE`; `MERGE_HEAD` stays a file), delete a ref with its log, append a log line, the stamp inputs, the lock paths for the leftover scan, and the stash log. Every reader and writer in inventory 2.3 calls it. The suites must pass unchanged. | many files, once | 1.5 days |
| **S0c: fixtures** | `crates/sgd_core/tests/common/formats.rs`: `Kind` (four kinds), `make(kind, stream)` and the Git oracle helpers (`log --format`, `status --porcelain=v2`, `for-each-ref --include-root-refs`, `worktree list --porcelain`, `fsck --strict`, `refs verify --strict`). | tests only | 0.5 day |

After S0, **lane S (SHA-256)** and **lane R (reftable)** run in parallel, each in its own worktree and build folder.

**File ownership.**
- **Lane S** owns `object_id.rs`, `index.rs`, `patchformat.rs`, `cache_tree.rs`, `history.rs`, `native_write/init.rs`,
  `network_native.rs` and the tests it adds.
- **Lane R** owns `ref_store.rs`, `stamp.rs`, `operations.rs`, `native_write/lock_owner.rs`, `stash.rs`,
  `native_stash.rs`, `network_refs.rs`, `network_packed.rs`, `native_worktrees.rs` (worktree add and remove stubs) and
  `third_party/libgit2-sys` (patches 9 and 10).
- Any other file needs a short note to the other lane before an edit. After S0, few changes should be needed in them.

| Task | Lane | Content | Twins | Size |
| --- | --- | --- | --- | --- |
| **S1 (F1) SHA-256 reads** | S | Per-format `object_id.rs`; the index reader with 32-byte ids and a 32-byte trailer; the `.idx` entry width in `patchformat.rs`; `hex_len` in the inventory, History and diff checks; lift the status decline for `extensions.objectformat` (`native.rs`, about line 1711 at a7fe11c); open SHA-256/files in `format_not_read_yet` (`native_open.rs`). Add **one write guard**, at `open_for_write` and in push, pull, fetch and clone-into: "This repository uses SHA-256, which the built-in engine does not write yet; nothing was changed." | files/SHA-256: History page, commit list, status, diff, branch and worktree lists against Git; each guarded write refused with nothing changed | 3 days |
| **R1 (F2) reftable reads** | R | `RefStore` reftable reads through libgit2's reference API: the HEAD of each worktree (its own stack); the root refs from the store; the operation state (`parse.rs` `operation`, `cherry_pick.rs`, `network_pull.rs`); the stamp adds `reftable/tables.list` of the main stack and of every `worktrees/<id>/reftable`; the stash list from log records; the lock scan adds `tables.list.lock` and the `*.lock` files in the reftable folders. Open reftable/SHA-1 in the gate, with a reftable write guard. | reftable/SHA-1: the lists against Git; a cherry-pick Git stopped on a conflict shows the banner; Git's `update-ref`, `commit` and `switch` in a worktree move our stamp | 2 days |
| **S2 (F3) SHA-256 writes** | S | Zero ids (reflogs, hook input), stash log columns, the cache-tree reorder (32-byte ids, SHA-256 digest), the empty tree, `Index::new_ext` and `open_ext`, `hash_*_ext`. Lift the write guard for files/SHA-256. | each write by the engine on one copy and by Git on a twin copy, then `fsck --strict`, `ls-files -s --debug`, `for-each-ref`, `reflog show --all` (times normalised), working files, a recording `reference-transaction` hook | 4 days |
| **R2 (F4) reftable writes** | R | Patch 9 (transactions) and patch 10 (or avoidance) for `Reflog::write`; `RefStore` reftable writes: branch create, delete and rename, commit, switch, undo and squash, merge and cherry-pick root refs, stash push, apply and drop (with log deletion records), worktree add and remove with their own stacks. The HeadLock decision (design 2.4, which proposes checking HEAD first and compare-and-swap at the end under `tables.list.lock`) needs the coordinator's OK first. | engine and Git on twin copies, then `refs verify --strict`; cross-tool (we write and Git updates, `git pack-refs`, `git refs migrate --ref-format=files`, and the reverse); concurrency (a Git `update-ref` loop, 1,000 times, beside our writes) | 5 days |
| **S3 (F5) SHA-256 network** | S | The cross-format refusal **while connected** (compare `connection.remote().object_format()` with the repository's before download and before push), with Git's exact lines (design section 0); the clone stage in the remote's format; FETCH_HEAD per format; push SHA-256 → SHA-256. | each format pair against Git's servers: refs, FETCH_HEAD, reflogs, `fsck`, the refusal lines exactly | 1.5 days |
| **R3 (F5) reftable network** | R | The fetch transaction as one table; bypass `network_packed` on reftable (any valid name is stored); clone logs without `Reflog::write`. | fetch and clone into reftable/SHA-1 against Git's fetch into a twin; fetch of 1,000 refs writes one table | 1 day |
| **F6** | one agent, after S and R | Worktrees and submodules across both formats (a gitlink of the other format declined by name); `includeIf "onbranch:"` on reftable (check how 2.0 reads HEAD for it); Initialize and clone follow `init.defaultObjectFormat`, `GIT_DEFAULT_HASH`, `init.defaultRefFormat` and `GIT_DEFAULT_REF_FORMAT` (Git honours all four for init and clone); gap 3 (macOS CA) on CI; the full matrix on all four kinds; leftovers. | the four-kind matrix | 2 days |

**Speed, at night only:**
- In each phase, run the G2 cells on the SHA-256 and reftable fixtures against Git 2.56.1: History first page, commit
  count, status at 10,000 files, a commit diff, branch list with 10,000 refs, commit, switch, branch create and delete,
  fetch of 1,000 refs, and clone.
- Also run the whole SHA-1/files checkpoint, candidate against its parent, interleaved.
- The target everywhere is a ratio of 1.00 or less, and no SHA-1 regression.

## 7. Commands

Everything builds and tests through the slot. Measurements run only from 19:00 to 06:45, with `SGD_MEASURE=1`, one at a
time; the slot drains builds first and logs the start CPU in `D:\dev\sgd-wt\.build-slots\log.txt`.

```sh
SLOT=C:/dev/simple-git-desktop/artifacts/nogit/cargo-slot.ps1
export CARGO_TARGET_DIR=D:/sgd-build/nogit-network-b            # 2.0; D:/sgd-build/nogit-network for 1.9.8
export SIMPLE_GIT_DESKTOP_TEST_GIT=D:/dev/sgd-wt/tools/mingit-2.56.1/cmd/git.exe
export SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1                     # native_transport, native_g2 (local servers only)
SKIP="--skip speed --skip timing --skip perf --skip bench --skip flush_to_disk"
cd /d/dev/sgd-wt/nogit-network
# one test binary
pwsh -NoProfile -File $SLOT cargo test -p sgd_core --profile dev-opt --locked --test native_open -- $SKIP
# the full suites (sgd_core about 2 h with its first build; then the app crates)
pwsh -NoProfile -File $SLOT cargo test -p sgd_core --profile dev-opt --locked --no-fail-fast -- $SKIP
pwsh -NoProfile -File $SLOT cargo test -p sgd_workspace -p sgd_app --profile dev-opt --locked --no-fail-fast -- $SKIP
# lints (CI: cargo fmt --all --check; clippy --workspace --all-targets --profile dev-opt -- -D warnings)
pwsh -NoProfile -File $SLOT cargo clippy -p sgd_core --all-targets --locked --profile dev-opt --keep-going -- -D warnings
rustfmt --edition 2024 --check <file>.rs                        # one file; rustfmt.toml: max_width 120
# licences after any Cargo.lock change
python tools/gpui/licences.py generate && python tools/gpui/licences.py check
# the app (for G2 cells)
pwsh -NoProfile -File $SLOT cargo build -p sgd_app --bin simple-git-desktop --profile dev-opt --locked
# a G2 series, A against B (night: SGD_MEASURE=1 in front of pwsh; add -DryRun for a one-round proof by day)
pwsh -NoProfile -File $SLOT pwsh -NoProfile -File C:/dev/simple-git-desktop/artifacts/nogit/formats-probes/g2-cell.ps1 \
  -Series history-20k -A <1.9.8 app> -B <2.0 app> -OutRoot <folder> -Artifacts C:/dev/simple-git-desktop/artifacts \
  -Tool D:/dev/sgd-wt/nogit-network/tools/nogit/run-perf-checkpoint.ps1
```

**Lane rules that still apply** (the full list is in `artifacts/nogit/lane-rules.md` and AGENTS.md):
- Use disposable repositories under `%TEMP%` (`simplegit-formats-*`) and delete them afterwards.
- Use a private Git configuration (`GIT_CONFIG_GLOBAL=<temp file>`, `GIT_CONFIG_NOSYSTEM=1`). Every Git command uses
  `git -C <absolute path>`, with `GIT_CEILING_DIRECTORIES` set.
- No downloads or installs without the owner's OK. Never push.
- Commit on the lane's branch only, one topic per commit, with a CHANGELOG line for user-visible changes.
- Run `grep -ciE` with the owner's name pattern from the lane rules on every new file and on `git log -p <base>..` before
  each report.
