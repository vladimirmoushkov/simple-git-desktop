# Git-free runtime: four Sonnet lanes, Opus gates, then release

Companion to the [specification](git-cli-independence.md) and the [Sonnet handoff](../handoff/sonnet-no-git-runtime.md).
Baseline: `main` = `aefcebc` (planning snapshot), app `3cef40e`, tag `v1.0.0-rc.1.build.4`. Written 2026-12-14.

## 1. Shape

- **Four long-lived Sonnet lanes** (`model: sonnet`, `effort: high`), one per domain. A lane keeps its context across
  waves: the lead continues it with `SendMessage` instead of starting a new agent.
- **Waves end at gates.** At every gate, one Opus reviewer per lane (`model: opus`, `effort: xhigh`, read-only, no
  builds) gets the lane's diff range, the spec section and the contract (not the lane's own conclusions). The lead
  then merges, runs the tests and the process gate one at a time, and brings the owner the decisions the spec requires.
- **Why gates and not one review at the end:** the spec makes three stops mandatory (first cutover evidence after
  task 1; write safety go/no-go after task 4; transport feasibility after task 6), and each wave builds on the previous
  one, so a missed defect would compound.
- **The final gate** is the one the owner asked for: Opus xhigh review of the whole branch, local performance against
  BUILD004, then the GitHub pre-release and the local reinstall (section 6).

## 2. Lanes and waves

| Lane | Wave 1 (now) | Wave 2 (after G1) | Wave 3 (after G2) | Wave 4 (after G3) |
| --- | --- | --- | --- | --- |
| **A Boundary and reads** | T1: optional-CLI boundary, startup, Settings, Welcome, diagnostics, History "show in terminal" | T3: status, History native (no version probe), worktree list, branches, stash and submodule reads; remove the `diff-tree` helper; 5k/100k-path and long-history benches | T5c: worktree add, move, lock, remove; stash; conflict tools | Leftovers from G3 |
| **B Proof and comparison** | T0: inventory matrix + process gate with positive and negative controls; then T2's native diff functions and Git-parity tests (not wired yet) | T2: wire previews (staged, unstaged, untracked, conflict, History), syntax side text, export; request timings | T5a: stage and unstage files and lines, discard, restore (+ T2.6 gutter and stale-request tests) | T8.2: `--selfcheck` and `--shots` without Git in the packaged binary |
| **C Local writes** | T4: write-safety prototype (index locks and extensions, ref locks, failure injection) and a go/no-go report | T5b: init and config, commit, branch create, delete, switch (core and oracle tests first, wiring after T3 merges) | T5d: merge, cherry-pick `-x`, undo, squash | Leftovers from G3 |
| **D Network** | T6: transport and authentication prototype (git2 features per OS, TLS and SSH backends, licence audit, file/HTTPS/SSH fixture servers) and a feasibility report per protocol | T7a: clone, fetch, push, force-with-lease | T7b: fast-forward pull, submodules (add, init, sync, pull latest, checkout recorded, recursive update) | T8.3–8.4: packaging metadata (`GIT_MIN`, MSI conditions, readmes, `docs/INSTALL.md`), CI lanes with Git absent and with a tripwire |
| **Lead (Opus)** | Kickoff (section 3) | Merges, tests, gates | Merges, tests, gates | T8.1: delete the production CLI (`process.rs`, `helper.rs`, discovery, version), final gate |

Wave 1 fills all four lanes because tasks 0, 4 and 6 are independent of production code: T0 builds test tooling, T4
and T6 are prototypes in new files against disposable fixtures. Only lane A edits production code in wave 1. Tasks 4
and 6 are also the largest unknowns (the spec: they decide whether full parity is reachable), so they start first.

Cross-lane dependencies inside a wave are handled the same way each time: build the core function with Git-oracle
tests in the lane's own files, and wire it into the workspace only after the dependency is merged at the gate.

## 3. Lead kickoff (before wave 1)

1. Branch `nogit/main` from `aefcebc`. Worktrees `C:\dev\sgd-wt\nogit-{boundary,proof,writes,network}` on branches
   `nogit/{boundary,proof,writes,network}`. `main` stays the BUILD004 baseline; only the lead merges into `nogit/main`.
2. Design the boundary for lane A (architecture stays with Opus; Sonnet gets a precise contract):
   - `Git` holds `cli: Option<Cli>` (executable, process runner, helper pool, version). Production startup builds it
     with `None`, so no lookup happens. A method that still needs the CLI returns an explicit
     `Unsupported { operation, requirement }` before any spawn or write. Tests and fixture builders keep a CLI-backed
     constructor as the oracle, so existing tests keep running during the migration. Each lane removes the CLI branch
     of the methods it ports; T8.1 deletes `Cli` from production.
   - A configuration context (environment, config scopes, gitdir, common dir, worktree) instead of `git var` and
     `git-locations-v1.json`, read from `locations.rs` and `native.rs` first, without global libgit2 search paths.
   - The mechanical split of `impl Git` in `lib.rs` into domain files (reads, history, comparison) as lane A's first
     commit, so lanes A and B own separate files from wave 2 on. `repository.rs` is split the same way at G2.
3. One `dev-opt` build and the focused tests on `nogit/main`; save the sorted warnings as the baseline.
4. Launch the four lanes in one message.

## 4. Rules every brief repeats

- AGENTS.md "Keep the user's data out of it" and "Working on someone else's machine": disposable fixtures only,
  isolated settings and Git config, nothing on screen, stop only your own processes by ID, never mask or replace the
  owner's Git (the tripwire lives on a private PATH of the test process only).
- **Memory and disk** (parallel builds ran the 128 GB machine out of memory on 2026-12-11): `CARGO_BUILD_JOBS=3`, one Cargo command at a time per lane, single
  test binaries while working, `tools/gpui/wait-memory.ps1` before each Cargo command, and stop if drive C has less
  than 40 GB free (138 GB free today; a lane's `dev-opt` target is about 5–13 GB, `sgd-wt\main\target` is 47 GB).
  Full suites and self-checks run only at gates, by the lead, one at a time.
- **File ownership:** a lane edits only the files its brief lists. Only lane D changes `Cargo.toml` or
  `Cargo.lock`; others ask the lead. Shared files (`lib.rs`, `model.rs`, `workspace_controller.rs`) have one owner
  per wave, named in the briefs.
- Commit early and often on the lane branch. No pushes, no installs, no design decisions: anything the spec marks as
  an owner decision goes in the report as a blocker with evidence, and the lane continues with independent work.
- **Report** at the end of each wave: commits, files, the commands run and their results (a filter that matched no
  tests counts as not run), matrix rows touched, process-gate results, open blockers.
- On a usage limit, the lead sleeps in the background until the reset and resumes every lane (agents do not resume on their own).

## 5. Gates

| Gate | Opus xhigh review | Lead runs | Owner decides |
| --- | --- | --- | --- |
| **G1** after wave 1 | A: boundary and startup; B: does the process gate catch a launch from the app and from a child, and see a failed launch; C and D: are the prototype claims backed by tests | Merge A and B; full suites; the process gate on the startup candidate (Git absent; Git present with an old saved Git path); the handoff's "first review report" | Write-safety go/no-go; transport and auth scope (HTTPS backend per OS; SSH with libssh2: `~/.ssh/config`, agent, Pageant, security keys; Git Credential Manager); hooks, filters, LFS and signing policy; the fate of "Speed up Git"; the "show in terminal" replacement |
| **G2** after wave 2 | Each lane against Git-oracle parity and the no-launch rule | Merge; suites; first performance checkpoint: small diffs (target under 50 ms median) and status on 5k and 100k paths, interleaved with BUILD004 | Large-repository status without fsmonitor and the untracked cache: accept the measured cost or fund a faster native status; the unsupported-feature list |
| **G3** after wave 3 | Data safety of every write: locks, extensions, interruption, stale input | Merge; suites; `--selfcheck --area all`; process gate per journey | Release scope: which workflows ship, which are explicitly blocked |
| **Final** | Whole `nogit/main` against `main` | Section 6 | Push, publish, install |

## 6. Final gate: review, performance, release, reinstall

1. **Review.** Opus xhigh on the whole branch: correctness, any reachable spawn (process gate both lanes, all three
   systems in CI), data safety, settings migration (an old `GitPath` read but inert), licences of new dependencies.
2. **Tests.** Clippy, both crates' suites, `--selfcheck --area all`, the process gate with Git absent and with the
   tripwire, the release smoke scripts against the CI packages.
3. **Performance, locally,** release builds of the candidate and BUILD004 on the same generated fixtures, interleaved,
   quiet and busy, display awake (the owner wakes it; GPUI timings are invalid while it sleeps): start to first usable
   frame, first History row, opening small and large diffs (median, p95), F5 on 5k and 100k paths, long History
   paging, idle CPU, private memory. Any metric slower than BUILD004 or the Git command it replaces (a median ratio
   above 1.00x) is a defect: it is profiled and fixed before release (section 8).
4. **Release,** with the owner's OK at that point: version (recommended `1.0.0-rc.2`, because the Git 2.36
   requirement goes away), `CHANGELOG.md`, privacy sweep of the outgoing commits, push, CI green on all three
   systems, packages, pre-release, release smoke test, then mark it latest.
5. **Reinstall locally,** with the owner's OK and their running copy closed by them: MSI upgrade, start the installed
   app under the process monitor, open Settings and a disposable checkout, confirm no Git process, check that
   settings, drafts and recent paths survived.

## 7. Risks to watch

- **Large-repository status** loses Git's fsmonitor and untracked cache; native status can be much slower on 100k
  paths. Measured in wave 2, decided at G2.
- **SSH:** libssh2 does not read `~/.ssh/config` the way OpenSSH does, and agent, Pageant and security-key support
  differ per system. Possibly a scope cut; decided at G1.
- **Hooks, filters and LFS** commonly run Git themselves, so preserving them may break the zero-launch contract.
  The spec forbids skipping them silently: they become explicit blocks or owner decisions.
- **Duration:** the spec gives 4–8 days for the preview tranche and no fixed estimate for writes and transport;
  expect several usage windows, with G1 the first point where the remaining scope can be estimated.
- **Disk:** four lane targets plus release builds fit in today's free space; the stale `gpui/*` worktree targets
  (about 80 GB, regenerable) could be removed only with the owner's OK.

## 8. Speed parity (owner's rule, 2026-12-19)

**The rule.** "Anything above 1.0 is worse." Every operation must be at least as fast as what it replaces:
- the Git command, for writes;
- BUILD004 (the git.exe edition), for the app's own journeys.

The 1.5x allowance the lead used in the lane briefs is withdrawn.

**How a cell is judged:**
- The ratio is new / old: the median of at least 9 interleaved pairs (A B B A …), each pair with its CPU load from the slot log.
- A median above 1.00x is a defect, however small. A cell that is equal within noise under load (for example 1.02x) is repeated on a quiet night. If it is still above 1.00x, it is dug into like any other.
- Memory counts too: private memory and working set against BUILD004.
- Measurements and profiles run only from 19:00 to 06:30. The owner needs the CPU in the day, so the daytime is for reading code and writing fixes.

**How a slow cell is dug into:**
1. Split the time into phases (sgd_trace spans, or the Git side's GIT_TRACE2_PERF) for both Git and the engine, on the same fixture.
2. Name the phase that loses, and why (code reading plus the phase table).
3. The lead approves the fix's design before it's written.
4. Fix it, with the Git twins proving the bytes are unchanged.
5. Re-measure.

**Slower today** (quiet night of 2026-12-19 on 8e9fcf6, CPU mostly 0-15 %; `artifacts/nogit/perf/night-1219/summary.md`; ratio = new / old):

| # | Cell | Before | Quiet night | Quiet 2026-12-20 night (W ac23a10+ba75b07, S3 ec7b0b9) | What is known | Next step |
| --- | --- | --- | --- | --- | --- | --- |
| S1 | Stash push, 1,000 files | 1.71x tracked, 1.97x untracked | 0.97x tracked (fixed by 3a81254); **1.15x untracked** | 0.70x tracked, 0.68x untracked | The untracked part writes through the shared writer (W) | Done by W |
| W | The shared file writer (`worktree_writer.rs` `write_job`), behind S7, S5, S1 and every write that goes through `apply` | — | — | Done at 8 writers. At 1 writer the switch is 0.61x / **1.41x / 1.65x** (10 / 1,000 / 6,000 changed) | Per file: a temporary file, a rename, a walk over the parent folders and four more looks. Alone 1.6-1.75 ms a file; 8 threads contend (each step about 5x slower). A plain program writing as Git does: 0.35 ms a file; Git's `checkout-index`: 0.51 ms; temporary file plus rename: 0.72-0.75 ms | Done (ac23a10, ba75b07). Next: the proof in parallel by folder (W2-proof.md), and figures at 1, 2 and 4 writers |
| S7 | Switch in 6,000 files: 10 / 1,000 / 6,000 changed | 1.02x (6,000) | 0.88x / **1.88x / 2.22x** | 0.61x / 0.56x / 0.58x (8 writers) | W (6.2 s of 7.5 s), plus the proof before it: 1.2 s, 0.2 ms a file against Git's 0.03 ms look | The proof is single-threaded and about half of the 8-writer time: W2-proof.md, approved 2026-12-21 with conditions |
| S5 | Pull, 20,000 files, big change (6,000 files): none / convert | up to 1.32x | **1.50x / 1.85x** (small change 0.67x / 0.73x) | 0.59x / 0.67x (small change 0.46x / 0.45x) | W and the proof, as S7 | Done by W; W2 applies too |
| S3 | Worktree remove, 1,000 files and 20,000 ignored: clean / forced | 1.10-2.00x | **3.70x / 2.06x** | 1.58x / 1.62x (pinned walk); **0.78x / 0.70x** with parallel deletes (b6d8fea, CPU 23 % at start, one run) | The ignored files' removal: 13.5 s, 0.67 ms a file (`path_removal.rs` checks the folder again before every file); a plain delete takes 0.10-0.12 ms, `git clean` 0.12-0.13 ms | Done (ec7b0b9, b6d8fea, b72e024; S3b-delete.md). The delete call itself was 3.3-3.7 s of 3.56 s, so only parallel deletes could reach Git. Left: one quiet repeat, and 1, 2 and 4 workers |
| S6 | Merge, 10,000 files, 1,000 / 5,000 changed per side | faster / 1.28x | **2.0x / 2.5x** against `merge-tree` | not rerun | The in-memory merge alone takes 50-80 ms against Git's whole process at 29-35 ms | Phase split |
| S4 | Clone, 20,000 files: none / text=auto / convert-all | up to 1.44x | **1.44x / 1.38x / 1.46x** | not rerun | Clone has its own writer (`network_clone_files.rs`) | `clone_phases` and `checkout_pieces` |
| S2 | Staging right after a clone (just-written files) | 2.0-3.3x cold; 0.38-0.66x warm | not rerun | not rerun | First read of just-written files | Rerun after W and S4 |
| S8 | Open a 3k-file repository: usable | 1.19x | **0.87x** (9 rounds, none disturbed) | not rerun | It was noise | Done |
| S9 | Open a 3k-file repository: window shown | 1.02x | **0.93x** | not rerun | As S8 | Done |
| M1 | History, 1M commits: working set | 525 MB against 102 MB | not rerun | not rerun | memory-detail 09906e9 never run | Run memory-detail |

**Never measured against Git yet** (each gets a cell in the existing `*_speed.rs` pattern, then the same rule):
- commit and amend;
- branch create, delete and rename;
- undo and squash; cherry-pick;
- discard and line staging;
- worktree add and move;
- stash apply, pop and drop;
- fetch and push (file and HTTPS fixtures);
- submodule init and add.

**Order:**
1. W, the shared writer: S7, S5 and S1's untracked part follow from it. Then the proof's cost per file.
2. S3, the removal.
3. S6, the merge.
4. S4 and S2: clone's own writer and the first read.
5. M1.
6. The never-measured cells, each measured once the code it uses is fixed.

Fixes go through the G3 review with the rest.

## 9. Status (2026-12-19 13:00) and what is left

- **Done:**
  - Waves 1 and 2 and gate G2.
  - Wave 3's writes: all four lanes merged into `nogit/main`.
  - The leftover round's groups A and B, and most of C, by the one remaining agent ("solo"; 12 commits, 8e9fcf6).
- **Gate on 8e9fcf6:** 137 of 138 test binaries pass. The two LFS cache tests fail on a real racy-cache bug, which solo fixes first.
- **Left, in order** (one Sonnet agent, the lead reviewing; the owner asked for the fewest agents):
  1. **Solo, from tonight 23:04:**
     - the LFS racy cache;
     - the lead's review points: the submodule switch, the rename hook, a doc comment;
     - N9-N11, uncommitted;
     - S1's measurement.
  2. **Speed parity** (section 8): dig, fix, re-measure. Unknown size; about 3-6 nights.
     - 2026-12-21 night: S3 0.75 / 0.73 at the default worker count. S7 is 0.50-0.60 at 4 and 8 writers but 1.81 / 1.50 at 1 writer and 1.02 / 1.09 at 2. S3 at 1 worker is 1.54 / 1.43. The cost per file is above Git's.
     - Owner, 2026-12-21: an Opus agent investigates the 1- and 2-writer cost and fixes it with before and after tests (nogit/speed). It also builds a native Speed up, our own file monitor and untracked cache in place of Git's.
  3. **G3:** one Opus review over everything since G2, including the speed fixes. Then the fixes.
     - 2026-12-21 night: report review-g3.md. Not a pass yet: H1 (a merge without an identity or with an unread date leaves staged files) and H2 (a failed first submodule checkout deletes a file it did not write), plus 3 Lows. The fixes are with solo (H1, H2, L3) and speed-opus (L1, L2); the lead rechecks them.
     - 2026-12-21 evening: started early, on d7f3fa7..202d98e, while the measurements wait for a quiet machine. The final gate's review covers what lands after 202d98e.
     - Work that needs no quiet machine (the T8.2 gate refresh, the T8.1 note, the S4 timers, M1 memory) runs alongside the measurements; builds yield to a measurement through the slot.
  4. **Wave 4:**
     - T8.2: self-checks and shots without Git in the packaged binary;
     - T8.3-8.4: packaging and CI with Git absent, plus the tripwire;
     - T8.1, by the lead: delete the production CLI.
  5. **Final gate:**
     - one review;
     - tests;
     - the quiet performance run against BUILD004 and Git, every cell at 1.00x or better;
     - then the release and the reinstall, each with the owner's OK.
- **Added 2026-12-21 night:**
  - G3's fixes (H1, H2 and the Lows).
  - Seven parity gaps from T8.1 section 7, fixed before the release: quoted names, large files, links in the repository path, log.showSignature, renames, the diff settings, the sparse index.
  - M1's memory fix.
  - Native Speed up (speed-opus).
  - SHA-256 and reftable support (owner: "Support them first"; formats-opus, nogit/formats).
- **Estimate (revised 2026-12-21):** the release moves to early or mid January. The SHA-256 and reftable work is the largest item; its design note gives the size. Earlier estimate, superseded: G3 about 2026-12-24/25; wave 4 2026-12-26/27; final gate about 2026-12-29/31.
