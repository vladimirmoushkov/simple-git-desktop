# Plan: finishing the Git-free Simple Git Desktop

The work that is left, by stream, as planned on 2026-12-22 in the morning. **`START-HERE.md` is newer and wins**, then the
lane notes in `handover/`, then this file. "Section" numbers below are this plan's own. Changed since it was written:

- libgit2 2.0 (stream F's "Route B") is decided: go. F0's night measurement is cancelled.
- All benchmarks run in one period just before the release, not every night. Speed changes stay switchable until then.
- S4 is approved for coding. F3 (relative opens) is not built and F4 (single-writer switch) stays off until the benchmarks.
- The release is automated by `packaging/release.ps1` (branch `nogit/release`).
- Paths like `D:\dev\sgd-wt` and `%TEMP%` are the Windows machine's.

## 1. The finish line (definition of done)

All of these must hold:

1. **No Git program, ever.**
   - The shipped binary (`cargo build --profile dist`, and `-p sgd_app` on Linux) contains no code path that looks
     up or launches `git`/`git.exe`.
   - The command route survives only behind a `command-git` Cargo feature that is off in shipped builds, used by
     tests as an oracle. Approved design: `artifacts/nogit/design/T81-delete-cli.md`.
   - CI enforces this:
     - a build guard on both ship builds;
     - a binary-strings check with an allowlist;
     - a tripwire job (a fake `git` on PATH that fails the run if started) on Windows, macOS and Linux;
     - `gate-linux.sh` in `rust.yml`.
2. **Same results as Git.** Every write leaves the repository exactly as the equivalent Git command would. Every
   read shows what Git would show. Proof is a "twin" test against Git 2.56.1 in a disposable repository, failing
   before the change and passing after.
3. **Named refusals only.** What the engine cannot do yet refuses by name, in plain English, changing nothing. The
   refusals allowed at release are listed in section 6.6. Everything else must work.
4. **Speed parity (owner's rule, 2026-12-19, verbatim): "1.5x slower is not ok. anything >1.0 is worse."**
   - Every operation's median ratio (new / old, at least 9 interleaved pairs, on a quiet machine) is at most 1.00.
   - "Old" is the Git command for operations, and BUILD004 (the git.exe edition, release build) for app journeys.
   - Memory counts too.
5. **SHA-256 and reftable repositories are supported** (owner, 2026-12-21: "Support them first").
   - They open, read and write like Git, including network and worktrees.
   - No SHA-1 or files-backend regression.
6. **Clean and documented.**
   - Clippy `-D warnings` and rustfmt clean.
   - Both suites, `--selfcheck --area all` and the package smoke scripts pass on all three systems.
   - `CHANGELOG.md`, `docs/DESIGN.md`, `docs/ARCHITECTURE.md` and `AGENTS.md` are updated.
   - The licences are regenerated (`python tools/gpui/licences.py check`).
7. **Released and reinstalled, each with the owner's explicit OK.** The order:
   1. version `1.0.0-rc.2`;
   2. privacy sweep;
   3. push;
   4. CI green;
   5. packages;
   6. a pre-release;
   7. the release smoke test;
   8. mark it latest;
   9. the MSI reinstall on the owner's machine, with the owner closing their own running copy.

---

## 5. How work is done here (the process that keeps quality)

1. **A design note before code** for anything beyond a mechanical port. It goes in `artifacts/nogit/design/<id>.md`
   and covers:
   - the cause, with evidence: phase timers, call counts, code reading;
   - the fix;
   - what each removed step protected and how it is kept;
   - the tests;
   - the speed cells.
   The coordinator approves it, with conditions, before coding. Approved notes so far:
   - `W-writer.md`, `W2-proof.md`, `S3-remove.md`, `S3b-delete.md`, `S7S3-single.md` (writer and removal);
   - `S4-clone-note.md`;
   - `S6-submodule-check.md`;
   - `M1-memory.md`;
   - `speedup-native.md`;
   - `T81-delete-cli.md`;
   - `formats-sha256-reftable.md`.
2. **Twins:**
   - The same scenario runs through the engine and through Git 2.56.1, on twin copies of a disposable repository.
   - Compare everything relevant: bytes of files, index (`ls-files -s --debug`), refs (`for-each-ref
     --include-root-refs`), reflogs, state files, locks, hook inputs, `fsck --strict`.
   - Every fix's twin fails before and passes after. Say so in the commit. If the "fail before" can only be shown
     with the fix disabled, say that.
   - Random generators are bounded to 100 rounds in the daytime; deep runs go at night.
3. **Functional suites through the slot** after each change: the focused test binaries, then the crate's set. On
   Windows the full sgd_core set takes about 25-45 min.
4. **The night measurement:**
   - the before and after exes, built from committed code;
   - interleaved with Git or BUILD004;
   - at least 9 pairs;
   - only `*.valid.log` (a run whose start CPU was 25% or less) counts.
5. **Coordinator review of every diff**, then the merge into `nogit/main`. Only the coordinator merges. Lanes never
   merge or rebase other branches themselves.
6. **Gates:** an Opus xhigh review over everything since the previous gate, run as a short-lived agent with only the
   diff range and the rules. Its findings are fixed by the owning lane and rechecked by the coordinator. G3 was the
   last gate; the final gate is G4 (section 9).
7. **Logging:** append dated entries to `artifacts/nogit/remaining.md`, the running log (2,000+ lines; read its
   last 300). Keep `artifacts/planning/no-git-parallel-plan.md` section 8 (the speed table) and section 9 (status)
   current.

---

## 6. What is left: the full work breakdown

Sizes are in agent-days of focused work. Every item ends with twins, functional suites, a night measurement where it
touches speed, and coordinator review.

### 6.1 Stream F: SHA-256 and reftable (critical path, about 17 agent-days)

Design: `artifacts/nogit/design/formats-sha256-reftable.md`:
- sections 0-5, the plan;
- section 6, the Route B results;
- "Known differences".
Lane note: `artifacts/nogit/handover/formats.md`.

**F0: the Route B go/no-go (first, 0.5-1 day).**
- Inputs:
  - the full suites on 2.0 (running at handover);
  - the night of 2026-12-22, cells `formats-micro` (1.9.8 against 2.0 on low-level reads) and `formats-g2-<series>`
    (8 app-journey series, ABBA; A is the 1.9.8 app 6b621e6a, B is the 2.0 app 067cfa04).
- **Go** when the suites pass and no series is slower on 2.0 than on 1.9.8 by more than noise; a repeat on a quiet
  night decides a close call. `git_oid` grows from 20 to 33 bytes on both routes, so a small SHA-1 cost is expected:
  it must be compensated or accepted by the owner.
- **No-go** means Route A: 1.9.x with `unstable-sha256`, our own libgit2 patches for the push object-format,
  commit-graph v2 and midx v2, and a reftable implementation of our own in Rust (about 35 agent-days). Escalate to the
  owner with the numbers before choosing A.
- After Go: merge `nogit/formats-b` into `nogit/main`.
  - Libgit2's eight patches are documented in `third_party/libgit2-sys/README.md`.
  - Patch 7 keeps our reads from updating the index's stat data.
  - Patch 8 restores 1.9's path-length reservation.
  - Then run all suites, the licence check and the clippy check.

**F1: SHA-256 reads (3 days).**
- A format helper.
- Every SHA-1-assuming read site in the note's inventory (section 1.4, about 120 sites with file:line), among them:
  - `index.rs` (`IndexEntry` id width: still 20 bytes);
  - the pack `.idx` reader in `patchformat.rs`;
  - the 40-character checks in `inventory.rs`, `history.rs`, `native_patch.rs`;
  - `Oid::from_str` (41 call sites reject 64-hex);
  - `hash_object`/`Index::open`;
  - lifting `native.rs:1711`.
- The commit-graph reader (`commit_graph.rs`) already reads the hash-version byte, but `usable_graph` requires
  20-byte names: lift that.
- One **write guard** for SHA-256 until F3: "this repository uses SHA-256, which the built-in engine does not write
  yet; nothing was changed".
- Twins: four fixture kinds (files/SHA-1, files/SHA-256, reftable/SHA-1, reftable/SHA-256) made by Git; History,
  the commit list, status, diff, branch and worktree lists against Git's porcelain.

**F2: reftable reads (2 days).**
- An `open_repository` helper.
- HEAD of every worktree.
- Operation state from root refs: ORIG_HEAD, CHERRY_PICK_HEAD, REVERT_HEAD and AUTO_MERGE are records in the stack,
  not files, so **the cherry-pick banner (parse.rs:196) does not appear on reftable today**.
- The stash list from log records.
- The lock scan.
- **The refresh stamp:** include `<common>/reftable/tables.list` and every worktree's `reftable/tables.list`. Twin:
  Git updates a ref and our stamp moves; it fails today.
- Correction for the Speed up design (`speedup-native.md` 3.7): on reftable the operation refs are inside
  `tables.list`, not separate files.

**F3: SHA-256 writes (4 days).**
- Zero ids, the stash parser, the cache-tree reorder (`reorder_cache_tree` writes a SHA-1 checksum), the empty tree,
  `Index::new_ext`, the hooks' input, Initialize's default format.
- Twins: the engine writes on one copy and Git on a twin; `fsck --strict`; cross-tool reads and writes.

**F4: reftable writes (5 days).**
- A `RefStore` abstraction: the files backend is today's code moved, not rewritten; the reftable backend through
  libgit2 2.0.
- Every ref writer: branch create, delete and rename; commit; switch; undo and squash; merge and cherry-pick root
  refs; stash push, apply and drop; worktree add and remove with per-worktree stacks; clone and init format.
- **The HEAD lock (approved):** on reftable, check HEAD first, take the lock only for the final write, and refuse if
  HEAD moved. Git gives up on a locked stack after 100 ms, so holding it for a whole switch would break the user's
  own Git.
- **Known 2.0 gaps:**
  - transactions are unsupported on reftable ("backend does not support locking"); our fetch uses
    `repo.transaction()`;
  - `Reflog::write` writes `min_update_index=UINT64_MAX`, and Git aborted once afterwards (not reproduced).
    `write_clone_logs` uses it.
  Both need a design decision: a sequenced fallback with an all-or-nothing proof, or a small libgit2 patch.
- Twins: `git refs verify --strict`, `reflog show --all`, compaction by Git (`git pack-refs`), `git refs migrate
  --ref-format=files` and compare, and the concurrency twin.

**F5: network (2 days).**
- Cross-format refusal while connected, before any transfer, with Git's own messages (note section 0).
  `Remote::object_format()` is valid only while the connection is open.
- Clone stages in the remote's format.
- Push capability (2.0 sends object-format).
- The fetch transaction as one table.
- The `network_packed` bypass on reftable.
- FETCH_HEAD per format.
- Twins on git:// and HTTP fixture servers (probe bridge in `artifacts/nogit/formats-probes/`).

**F6: worktrees, submodules and `includeIf onbranch` on both formats, plus leftovers (2 days).**

**Other 2.0 items:**
- The macOS HTTPS CA handling (2.0 checks OpenSSL against SecTrust): `network_policy` needs a review on a Mac (CI).
- `ProxyOptions::url` can now fail; its error is ignored today.
- The ProgramData config level is gone; `config_programdata_ignored.rs` pins it.

**Speed cells per phase:** the G2 cells on SHA-256 and reftable fixtures against Git 2.56.1, plus the whole SHA-1
checkpoint, candidate against parent, interleaved. Ratio ≤ 1.00 everywhere, and no SHA-1 regression.

**Splitting it across two agents after F0 and F1's shared format helper:**
- **Agent "formats-sha":** F1, F3, the SHA-256 half of F5.
- **Agent "formats-ref":** F2, F4, the reftable half of F5, F6.
- Shared files (`native.rs`, `index.rs`, `RefStore`) need an owner per file. The coordinator assigns them.
  Sequence: F1's helper first, then F2 and F4.

### 6.2 Stream S: speed parity and the native Speed up (about 10-12 agent-days plus nights)

Rule and method: plan section 8. Lane notes: `artifacts/nogit/handover/speed.md` and `merge.md`.

**Native Speed up.** Design: `speedup-native.md`, approved. Done: T1 (the incremental status `Git::status_since`),
rule files, T3 (the Windows drain), the wiring into the refresh, and the settings item if finished at handover.
Left, in order:
1. One Windows watcher thread per checkout. Today it is per root, and only the working-tree root is drained.
2. T4 (an injected lost event; a flood of 200,000 events).
3. T5 (`git switch` by Git between refreshes).
4. T6 (index extensions with the speed-up on).
5. T7 (formats, after stream F's reftable stamp).
6. The fsmonitor daemon quit at worktree removal, with a 2 s fallback refusal.
7. The "Turn off" of Git's own fsmonitor keys, with a twin against `git config --unset`.
8. macOS and Linux cookies. Linux stays on full scans plus its CI cell.
9. UI: "Refresh from file changes" on by default and the Clone checkbox hidden. It needs `docs/DESIGN.md`, a
   self-check step and renders in light and dark (AGENTS.md "Done means").

**The writer and switch work (`S7S3-single.md`):**
- F1, F2 and F4 (switchable, default off) are done. Tonight (night-1222) measures them before and after at 1, 2, 4
  and 8 writers, plus S3.
- Decide F3 (relative opens under a pinned parent) from the `costs-a` cell, and F4's keep or drop.
- D1 (writing in place) stays off unless F1-F3 miss 1.00; it would differ from Git, so it needs the owner.

**S6, the merge:**
- Phase 1, the changed walk, is being committed at handover.
- Phase 2: the rename-free result built from the two walks, behind a switch. Draft:
  `artifacts/nogit/design/S6-phase2-draft.py`. Twins against `git merge-tree --write-tree` on random three-way trees.
  - The rename trap: libgit2 also treats kind changes as rename sources and targets.
  - The case rule (approved): refuse only clashes that involve a changed path.
- Measure with `core.ignorecase=true` too, the real Windows default.

**S4, clone** (1.38-1.46x at the last measurement):
- `S4-clone-note.md`.
- The `clone_phases` timers run tonight. Then a named cause and a fix.

**S2:** staging right after a clone, cold: rerun after S4.

**M1, memory:**
- Steps 1-2 are done: count and pending tip on 1M commits use about 10 MB, against 1,038 MB before.
- Left:
  - the History-1M working set against BUILD004 (525 against 102 MB earlier);
  - the mwindow bounds for the no-graph walk (process-wide, so measure first);
  - tonight's reopen and commit-graph cells.

**The large-file diff:** the engine now compares up to `core.bigFileThreshold`. Tonight's cells are 7 and 64 MiB.

**Never measured against Git yet** (one cell each, in the existing `*_speed.rs` pattern, then the same rule):
- commit and amend;
- branch create, delete and rename;
- undo and squash; cherry-pick;
- discard and line staging;
- worktree add and move;
- stash apply, pop and drop;
- fetch and push (file and HTTPS fixtures);
- submodule init and add.

**Last numbers (valid nights)** are in plan section 8 and `artifacts/nogit/perf/night-12xx/*.valid.log`:
- S3: 0.75/0.73 at the default worker count, but 1.54/1.43 at 1 worker, before F1/F2.
- S7 at 1 writer: 1.81/1.50, before F1/F2.
- S6: 122 against 99 ms, and 75 against 53 ms.

### 6.3 Stream T: removing the command-line Git (about 4-5 agent-days)

Design: `T81-delete-cli.md`, approved with conditions. Lane note: `handover/solo.md`.

- **T8.1 step 1:** done (`e0a0d7d9`). Errors live in `errors.rs`, paths in `paths.rs`, and hooks take the instance
  variables.
- **T8.1 step 2:** the `command-git` Cargo feature, off in shipped builds, with a self dev-dependency for tests. It
  gates the items inside `process.rs` and leaves the re-export lines ungated. Being finished at handover.
- **T8.1 step 3:**
  - the CI guard matching both ship builds: `packaging/build.ps1` runs `cargo build --profile dist` for the
    workspace, and `packaging/rust/linux-build.sh` runs `cargo build --profile dist --locked -p sgd_app`;
  - the binary-strings check with an allowlist;
  - the hook environment twin (done);
  - the observer behind the feature.
- **T8.1 phase 2:** delete the production CLI paths. Section 7 of the note lists the 20 `no_command_route` sites;
  section 8 lists what users see of Speed up (hidden by `is_native()` in 5 places).
- **T8.2:** self-checks and shots without Git in the packaged binary (the gate refresh).
- **T8.3-8.4:** packaging and CI with Git absent, plus the tripwire on Windows and macOS (today only ubuntu);
  `run-gate.ps1`/`gate-linux.sh` in CI.
  - `GIT_MIN` in linux.ps1 stays (the C# template).
  - The MSI has no Git condition, which is fine.
  - The smoke scripts are unchanged.

### 6.4 Stream R: remaining correctness and refusals (about 2-3 agent-days)

- **First, an open test failure (found at handover, not yet investigated).** On `nogit/merge-walk` (59397cf7, based on
  nogit/speed aa15bea1), `native_picks` `a_remote_and_the_remote_rewrite_equal_gits` fails. The built-in remote read
  refuses with "url.<base>.insteadOf settings" where Git answers. The merge agent ran it in the daytime, and it is
  outside the merge code.
  - Suspects: nogit/speed's dc1fb291, which writes an `sgd-test-mirror://` insteadOf rule during network test setup.
    Or the built-in config read finds a global or system file that the test's `GIT_CONFIG_GLOBAL` /
    `GIT_CONFIG_NOSYSTEM` should hide.
  - The second suspect would also be a data-isolation bug (the engine reading the user's real config in tests or in
    the app), so check it before nogit/speed merges.
  - Steps: run the test on nogit/main, on nogit/speed and on nogit/merge-walk; look at which config file the
    built-in read opened; fix it with a twin.
- **libgit2's config unset differs from Git** (speed lane finding, 0be225fe):
  - **The difference:** libgit2 leaves an empty section header where Git removes the section.
  - **Already fixed for Turn off:** "Turn off" now uses `native_write::config_text::unset_all`, a byte-exact port of
    `--unset-all` with a 20-shape twin.
  - **Still to check:** every other native unset (a branch's upstream, remote removal, submodule deinit, and others).
    Twin each against `git config --unset`, and move it to `config_text` where the bytes differ.
- **H2b follow-up:** after `nogit/speed` merges, switch the submodule take-back to the writer's `created` and
  `created_folders` lists (b1e9c28).
- **Real paths:** mapped and subst drives are unverified against Git, because none may be created on the owner's
  machine. Use a CI runner, or leave it as a documented residual. The UNC twin skips, because Git refuses
  `\\localhost\C$` for "dubious ownership".
- **Known differences from Git (documented in `docs/ARCHITECTURE.md`):** libgit2 refuses a tree with duplicate entries
  and an address with an encoded control character. Both are plain-English refusals.
- **The G3 note:** record that 8aee829's rewrite-panic test was not discriminating; only 5b9a398's is.

### 6.5 Stream I: integration, CI hygiene, final gate, release (about 5-6 agent-days)

1. **Merge order into `nogit/main`.** The coordinator merges, after reviewing each diff:
   1. `nogit/speed`;
   2. `nogit/merge-walk`, which is based on nogit/speed;
   3. `nogit/formats-b`, after F0's Go;
   4. later lane branches as they finish.
   Run the full suites after each merge, at night if heavy.
2. **CI hygiene:**
   - Clippy `-D warnings` on all targets; the five old warnings are fixed on nogit/speed (07c8aa03).
   - rustfmt, still off in `branches.rs` (187, 221), `path_removal.rs` (255, 743), `worktree_writer.rs:1032` and
     `network_native.rs:680`.
   - actionlint for workflow changes. Every action is pinned to a SHA.
3. **The final gate, G4** (plan section 6):
   - **Review:** Opus xhigh over everything after `202d98e`, plus the earlier gates' open items.
   - **Tests:**
     - clippy;
     - both crates' suites;
     - `--selfcheck --area all`;
     - the process gate with Git absent and with the tripwire;
     - the release smoke scripts against CI packages.
   - **The quiet performance run** of release builds, the candidate against BUILD004 and Git, interleaved, with the
     display awake:
     - start to first usable frame;
     - first History row;
     - opening small and large diffs (median, p95);
     - F5 on 5k and 100k paths;
     - long History paging;
     - idle CPU;
     - private memory.
     Every cell ≤ 1.00.
4. **Merging `nogit/main` into `main`:** `main` is already contained in it. Check the separate UI session's state with
   the owner first: its phase 1 is in `main` as 439c474.
5. **The release** (owner's OK), per `docs/PACKAGING.md` "Publishing a release" and AGENTS.md:
   - version `1.0.0-rc.2`;
   - `CHANGELOG.md`;
   - a privacy sweep of `git log -p origin/main..main` and of the packages;
   - push with the persistent gh config;
   - CI green on three systems;
   - `packaging/publish-release.ps1`;
   - a pre-release, then the release smoke test (`release-smoke.yml`), then mark it latest;
   - the Microsoft Store MSIX needs a higher version than the last submitted.
6. **The reinstall** (owner's OK, and the owner closes their own running copy):
   - the MSI upgrade;
   - start the installed app under a process monitor and confirm no Git process;
   - settings, drafts and recent paths survive.

### 6.6 Refusals allowed at release (owner and lead decisions, T8.1 section 7)

**Named refusals for now:**
- grafts and replace refs;
- legacy `remotes/` and `branches/` files;
- a broken `.gitmodules`;
- `GIT_*` environment variables;
- submodule sites 16 and 17;
- `diff.orderFile`;
- the split index;
- packed blobs over 256 MiB (the read cap);
- a working-copy patch of a file inside a collapsed sparse folder.

**Done, so must work:**
- `log.showSignature`;
- links in the repository path;
- quoted names in patches;
- large files up to `core.bigFileThreshold`;
- renames and ties;
- `diff.relative` (ignored, as the app's Git runs at the root);
- the sparse index;
- SHA-256 and reftable (after stream F).

---

