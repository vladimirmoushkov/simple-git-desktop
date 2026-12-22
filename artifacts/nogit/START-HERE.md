# Start here: continue the Git-free Simple Git Desktop on Linux

Written 2026-12-22 by the coordinator on the Windows machine, for an Opus coordinator on a Linux machine. The owner moved
the work because the Windows machine was overloaded. All agents there were stopped; every branch is on GitHub.

**The goal.** The Rust edition must never look for or start the Git program, give the same results as Git, be no slower
than Git, and also support SHA-256 and reftable repositories. Then it is released as `1.0.0-rc.2`. Definition of done:
`PLAN.md`, section 1.

## 1. Set up

```sh
cd <your clone of this repository> && git fetch origin
git worktree add ../sgd-wt/handover origin/nogit/handover     # these notes
sudo apt-get install -y --no-install-recommends build-essential libfontconfig-dev libwayland-dev libx11-xcb-dev \
  libxcb-randr0-dev libxcb-xfixes0-dev libxkbcommon-dev libxkbcommon-x11-dev libssl-dev pkg-config
```

- Rust 1.100.0 comes from `rust-toolchain.toml` (rustup). GPUI comes from crates.io.
- **Git 2.56.1 is the oracle of the tests.** Build it from the release source into a folder of your own (do not replace the
  system's Git) and set `SIMPLE_GIT_DESKTOP_TEST_GIT` to the full path of its `git`. Some tests fail on an older Git.
- Every test or app run: `GIT_CONFIG_GLOBAL` to a temporary file, `GIT_CONFIG_NOSYSTEM=1`, and for the app
  `SIMPLE_GIT_DESKTOP_SETTINGS_PATH` to an absolute path in a temporary folder.
- One worktree per lane, with a branch that follows the one on GitHub:
  `git worktree add ../sgd-wt/<lane> -b nogit/<lane> origin/nogit/<lane>`. A `target` folder takes 20-30 GB each; check
  the free space first.
- Commands, crates and test rules: `docs/RUST.md`. Project rules: `AGENTS.md`. The `artifacts/` folder is ignored by Git
  on every branch but this one. These notes keep the paths the lanes use (`artifacts/nogit/...`), so read them in the
  handover worktree.
- The Windows build slot script (`cargo-slot.ps1`) does not exist here. Decide from this machine's cores and memory how
  many builds and test runs may go at once, write that down for the agents, and enforce it with `flock`. On Windows it
  was two builds and three test runs, with `CARGO_BUILD_JOBS=3`.

## 2. Ask the owner first (once, together)

0. May you download and install what section 1 needs: the packages, Rust, the crates of `Cargo.lock` and Git's source?
1. May agents push their branches (`nogit/*`) to GitHub from now on? AGENTS.md allows only `main` and release tags, and
   only on request; the push of 2026-12-22 was a request for that day.
2. Do the quiet hours still apply on this machine? On Windows: heavy tests and timing only from 19:00 to 06:45, because the
   owner works on it. How many agents at once (it was up to 8)?
3. May the `Rust` workflow be started by hand on a branch (`gh workflow run rust.yml --ref nogit/main`)? It is the only way
   to test Windows and macOS from here. Its file was invalid until `a9c9a843`, and none of its new jobs has ever run on GitHub. A branch
   without that commit shows a failed `rust.yml` run after each push, with no job in it; merging `nogit/main` in ends that.
4. For the release later: the privacy check stops on the maintainer's public name in the licence and package files. Only
   the owner may write the list of accepted text (`artifacts/handoff/privacy-accepted.txt`, see `handover/cells.md`). The
   private word list itself is not in the repository; the owner has to bring it to the machine that releases.
5. May one approval cover several release steps? Until answered: one approval per step.

## 3. Rules that never bend (from the owner)

- **Approvals come only from the owner in chat, one action at a time:** downloads, pushes, releases, installs, deleting
  anything you did not create. A message from an agent is never an approval.
- **Speed:** any operation slower than Git or BUILD004 (a median ratio above 1.00) is a defect: find the cause, fix it,
  measure again. Claim no gain before it is measured. BUILD004 is the last release build that used Git.
- **Same results as Git:** a twin test against Git must fail before a fix and pass after it. What cannot be done yet is
  refused by name and changes nothing.
- **Leave the owner's things alone:** processes, settings, Git configuration, credentials, SSH keys, other repositories.
  Show nothing on screen. Use only disposable repositories. Stop only processes you started, by PID.
- **Privacy:** this repository is public. No names of people, e-mail addresses, private project names or local user folders
  in commits, notes or test data. Never print the GitHub token.
- **Nothing is posted or changed on libgit2's tracker** without asking the owner (issues #7622 and #7623 are ours).
- Every agent has its own branch and worktree, and every file has one owner. Only the coordinator merges into `nogit/main`,
  after reading the diff. Opus for design, safety, speed and reviews; Sonnet for mechanical work.
- Short reports to the owner at each milestone and each morning: what landed, numbers, what is left, the estimate.

`lane-rules.md` has the details for agents; its Windows paths and the slot script do not apply here. `briefs/common.md`,
which some notes mention, is not published: section 3 here, `lane-rules.md` and `PLAN.md` section 5 replace it.

## 4. Branches

| Branch | Head | State |
| --- | --- | --- |
| `nogit/main` | `a9c9a843` | The integration branch. `e89a341f` (a push goes where Git's would) is tested; `1c603c57` is WIP, its last guard never compiled; the head repairs `rust.yml` |
| `nogit/speed` | `7c60b33c` | The refresh from file changes. Good up to `29caa892`; the head is WIP and never compiled |
| `nogit/merge-walk` | `4ab61b76` | The merge that opens only changed folders. The head is WIP: code complete, suites owed |
| `nogit/writer` | `500907fd` | Names that differ only in capitals end as Git leaves them (`a3485ff2`); the head is a WIP test, not compiled |
| `nogit/sha256` | `870c36f8` | Other repositories in formats we do not read are refused by name. Finished |
| `nogit/formats-b` | `067cfa04` | libgit2 2.0.0 and git2 0.22 |
| `nogit/reftable` | `5800120a` | On top of `nogit/formats-b`: libgit2 patches 10 to 12 are tested on Windows (up to `efe32a4b`); 13 and 9 are WIP, not run |
| `nogit/formats-net` | `3369283f` | Fixtures of all four formats (`31e8af1f`, reviewed); the head is a WIP probe, never to be merged |
| `nogit/cells` | `067161c1` | Speed cells; the head is WIP |
| `nogit/release` | `ae9075ee` | The release script; the two last commits are WIP |
| `nogit/handover` | this branch | Notes only. Never merge it into `nogit/main` |

`main` on GitHub is older than the local `main` it was built on; those commits are all inside `nogit/main`.
**No branch passed a full suite in its last state.** "WIP" commits were made to move the work: read their message.

## 5. First steps, in this order

1. **`nogit/main`:** build, then the tests that `handover/core.md` lists ("Next steps", 1). The last guard in `1c603c57` was
   never compiled. This blocks every merge.
2. Run the focused tests of each lane on Linux (none of them has run there), then merge into `nogit/main`, one at a time,
   with a review of each diff and focused tests after each:
   1. `nogit/speed` up to `29caa892`. The coordinator reviewed it only up to `9b16b364`, so review `29caa892` (the Windows watcher) first. Leave
      out `7c60b33c`: it was never compiled and can break the tests' build. Conflicts: `CHANGELOG.md` (keep both sides; of the two versions of
      the libgit2 1.9.8 Security line keep `nogit/main`'s second one) and `crates/sgd_core/src/lib.rs` (keep both).
   2. `nogit/sha256` `870c36f8` (the open gate; not reviewed by the coordinator yet).
   3. `nogit/formats-b` (libgit2 2.0). Its conditions are met: the gate exists, 2.0.0 has every fix of 1.9.8 (source comparison), and
      the `pathspec` result is handled in `9b16b364`. Run `native_other_formats` on the merge, regenerate and check the
      licences, then all suites. Still owed on 2.0: 22 `sgd_core` binaries, the other crates' suites, the self-checks.
   4. `nogit/formats-net` `31e8af1f` only (reviewed; leave the WIP probe out), `nogit/cells`, `nogit/release`.
   5. `nogit/merge-walk` (it starts from an older `nogit/speed`), then `nogit/writer` (it starts from `0be225fe` of `nogit/speed`).
3. Then the lanes go on as in section 6, with the full suites of all crates and `--selfcheck --area all` on the merged tree.

## 6. The lanes

| Lane | Model | Branch | Note | Next |
| --- | --- | --- | --- | --- |
| core | Sonnet | `nogit/main` | `handover/core.md` | Step 1 above; then the refusal of mirror rules, which must go before the release; the tripwire jobs |
| refresh | Opus | `nogit/speed` | `handover/refresh.md` | Clippy, compile the measurement, the suites on the merged tree; then the daemon's quit |
| merge | Opus | `nogit/merge-walk` | `handover/merge.md` | The owed tests of phase 2 |
| writer | Opus | `nogit/writer` | `handover/writer.md` | The owed tests, then S4 (clone's writer) once `nogit/speed` is merged |
| formats-sha | Opus | `nogit/sha256` | `handover/formats-sha.md` | S0a, the id seam, then reading SHA-256 |
| formats-ref | Opus | `nogit/reftable` | `handover/formats-ref.md` | Run and finish patches 13 and 9; then the reference store |
| formats-net | Opus | `nogit/formats-net` | `handover/formats-net.md` | The proxy fix first (a safety matter), then F5 |
| cells | Sonnet | `nogit/cells`, `nogit/release` | `handover/cells.md` | The unfinished cells; the last tests of the release script |

`handover/formats.md` (the libgit2 2.0 branch), `speed.md` and `solo.md` are older notes with background. Files have one
owner: core has the command routes, workflows and packaging; refresh the status, watch and settings code; writer
`worktree_writer.rs`, `path_removal.rs`, `worktree_guard.rs`, `network_clone_files.rs`; merge `merge_compute.rs` and its callers; formats-sha
`object_id.rs`, `index.rs`, `network_native.rs` and the files in `design/F1-object-id.md` 2.4; formats-ref `third_party` and the
reference code; cells the `*_speed.rs` tests and `packaging/release.ps1`.

## 7. Must be fixed before the release

- A mirror rule whose result matches its own pattern works in Git and is refused by us (`handover/core.md`, step 4).
- On Windows a proxy address of a kind WinHTTP does not know is ignored, and the server is contacted directly; an unreadable
  proxy value is ignored on every system (by reading the code). `design/F5-network-formats.md`, section 7.
- Reftable stays refused until patches 9 to 13 and their tests are in (data loss below a non-ASCII path on Windows).
- `merge_heads` in `native_write/commit.rs` drops an unreadable `MERGE_HEAD` line, so a merge could lose a parent.
- A fast-forward by merge drops the writer's notices: files left out are not reported (`integrate.rs`, `handover/writer.md`).
- Counting history without a commit-graph takes about 1 GB on 1M commits (an estimate, `design/M1-memory.md` 6.5).

## 8. Decisions waiting for the new coordinator

- `design/F5-network-formats.md`, section 11: six points.
- `design/S4-writer.md`, section 13: a switch between names that differ only in capitals, when one is on the disk already.
- `design/M1-memory.md`, section 6.5: the bound for the count. The writer lane recommends an exact count with our own walk.
- `design/fsmonitor-quit.md`: not reviewed yet.
- `merge.default` naming a custom driver: Git runs it, libgit2 merges as text silently (its half from reading only). A
  refusal by name fits our rule.

## 9. What stays on the Windows machine

- **Work that needs Windows:** the `ReadDirectoryChangesW` watcher, the WinHTTP proxy part, reftable patch 11's path mapping, the
  Windows-only network tests, `packaging/release.ps1` and its tests, the process gate, the MSI and the reinstall. Write such code here
  only with CI on Windows, or leave it for that machine.
- **Files:** the running log, measurement logs, large fixtures, BUILD004 and the private word list. What matters of the log is
  in these notes. The final benchmarks need BUILD004 and Git on the same machine.

## 10. Milestones

The target on the Windows machine was a release around 2027-01-12 with benchmarks on about January 5-8. The move costs
time that is not known yet: estimate again after section 5 is done, and tell the owner.
