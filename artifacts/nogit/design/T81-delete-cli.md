# T8.1 design note: delete the production Git CLI (no code, nothing deleted)

Status: for the lead's OK. Facts below are from `nogit/main` at `202d98e` (grep of `crates/`, test and production code told apart by
`#[cfg(test)]`, `tests/`, `_tests.rs`).

## 1. What "the CLI" is today

`crates/sgd_core/src/process.rs` (1,214 lines) holds four different things:

| Part | Lines (approx.) | Fate |
| --- | --- | --- |
| Error types and helpers: `GitError`, `git_error`, `Unsupported`, `unsupported_error`, `Busy`, `busy_error`, `Decline`, `OrDecline`, `safe_error`, `GitResult` | 1-235 | **Stay**, moved to `errors.rs` (used by every native module). `GitResult` stays only if something still returns it (see "run" below). |
| Attempt recording: `cli_attempts_total`, `GitProcess::attempts`, `operation_name`, the `observer` module (`set_started`, `set_completed`) | 151-268 | **Go.** (`observer` is checked below: who sets it.) |
| The process runner: `RunOptions`, `StreamOptions`, `LocalClient`, `GitProcess` (`new`, `native`, `run`, `run_owned`, `run_bytes`, `stream`, `copy_output`, `run_tracked`, the `Splitter`) | 270-1046 | **Go** from the shipped binary. |
| Discovery: `windows_root`, `existing_executables`, `full_path` | 1047-1214 | `existing_executables`, `windows_root`: **go**. `full_path` (a path made absolute without `\\?\`) is used by `cherry_pick`, `inventory`, `layout`, `native_worktrees`, `stamp`, `submodule_native`: **stays**, moved to `paths.rs`. |

## 2. Every production caller of the runner

All of them reach it through `Git` (`lib.rs`): `run`, `run_with`, `run_cancellable`, `run_git`, `process()`, `run_tracked`. In the native
engine each answers `Unsupported` and records an attempt; for a command Git it starts the program. Production call sites by file (call
counts, `grep -E "(self|git)\.(run|run_with|run_cancellable|run_tracked)\("` and `.process().…`):

- `revisions.rs` 15, `submodule_details.rs` 7, `stash.rs` 8, `reads.rs` 6, `settings.rs` 5, `speed_up.rs` 5, `transport.rs` 5, `cherry_pick.rs` 8 (3 through `process()`:
  `run_tracked`, `stream`), `history.rs` 4, `network.rs` 5 (1 `run_tracked`), `submodule_update.rs` 6 (5 `run_tracked`), `line_staging.rs` 4, `credentials.rs` 4,
  `repository.rs` 4, `sync_commits.rs` 4, `comparison.rs` 4 (`copy_output`, `run_bytes`), `conflicts.rs` 1, `history_search.rs` 1, `inventory.rs` 1,
  `mutation.rs` 1, `scan_gate.rs` 1, `submodules.rs` 1 (`stream`), `tracked.rs` 1 (`run_tracked`), `unpushed.rs` 1.
- Non-runner users of the process object: `native_write/hooks.rs:123` (`git.process().environment()`, to give a hook Git's variables; the hook itself is
  run with `sh`, not Git), `lib.rs` (`variable`, `local_client_path`, `locations()`, `version()`, `processes_started`).
- Discovery and version: `Git::find`, `with_executable`, `with_environment` (`lib.rs`), `existing_executables`, `Git::version()` (one `git --version` for
  command Gits; `None` for the engine), `locations.rs` (`GitLocationResolver`: `git var -l`, the `git-locations-v1.json` cache; the engine uses
  `config_context` instead), `settings.rs` (`--version`), `speed_up.rs` (`fsmonitor--daemon`, `version --build-options`, `rev-parse`), `credentials.rs`
  (`credential-manager`).

Outside `sgd_core` there is no production runner use:

- `sgd_app/src/app.rs:210`, `selfcheck/package.rs:28`, `selfcheck/shots/mod.rs:215`, `views/minigit.rs:73`, `views/test_support.rs`: `Git::native(Vec::new())`.
- `selfcheck/package.rs` asserts `is_native()`, `executable().is_none()` and `cli_attempts().len() == 0`; `selfcheck/runner.rs:64-69` brackets every check with
  `Git::cli_attempts_total()`; `selfcheck/mod.rs` has the comment. After T8.1 these become: the package check drops the three assertions about the CLI;
  the runner's bracket is replaced by the counter below.
- `sgd_workspace`: `header_actions_registry.rs:123`, `settings_feature.rs:288`, `settings_host.rs:236` use `is_native()` to switch behaviour. They lose the
  branch (always native). `app_settings.rs` keeps the `GitPath` field (read and written back unchanged, as `settings_dialog.rs` documents). Nothing uses it.
- `sgd_app/src/views/minigit_parity.rs` calls `Git::find()` and starts it with `std::process::Command`: test-only (`mod minigit_parity` is `#[cfg(test)]`).

## 3. What the tests need

71 sites in the workspace call `Git::find`, `with_executable` or `with_environment` (all but 4 are in `tests/`, `examples/` and `#[cfg(test)]` code): `sgd_core/tests` (16 files + 5
sub-folders, the whole `native_*` comparison set), 2 `examples`, `sgd_workspace/tests/common`, `sgd_app/examples`. They use a command Git for two jobs:

1. **Fixtures and oracle** (`Sandbox::git`, `git_ok`, `run_oracle`, `tests/common/mod.rs`: `SIMPLE_GIT_DESKTOP_TEST_GIT` or `Git::find`). This is plain `std::process::Command` on a git
   executable and needs nothing from `process.rs` once `common` finds the program itself.
2. **The command route as a second implementation** (`Git::with_executable(..).status(..)` etc., compared with `Git::native(..)`). This is the part that depends on the runner
   *and on the command routes inside the reads* (`reads.rs`, `history.rs`, `revisions.rs`, ...).

### Proposal: a Cargo feature, off in every shipped build

- `sgd_core` gets a feature `command-git` (not in `default`). Everything in the "runner" and "discovery" rows of section 1, `Git::find`, `with_executable`, `with_environment`, `run_git`,
  `process()`, `locations()`' command branch, and the command routes of the reads sit behind `#[cfg(feature = "command-git")]`. `Git::native` stays.
- `sgd_core`'s own `[dev-dependencies]` lists `sgd_core = { path = ".", features = ["command-git"] }`, and so do `sgd_workspace` and `sgd_app`.
  Dev-dependency features are not unified into `cargo build` of the package alone (resolver 2), only into `cargo test`/`--tests`/`--examples`. The shipped
  `simple-git-desktop` is built with `cargo build -p sgd_app --release`, which never turns it on.
- A CI guard: `cargo tree -p sgd_app -e features --target all` (and the release package job's `cargo build --release` feature list) must not contain `command-git`. One script,
  failing the build if it does.
- Phase 2 (after the OK, own commits): delete the command routes whose only user is that feature, one read at a time, keeping a test twin against raw Git (`git_ok` output) where the
  comparison has value. Reads that exist in both routes today are the bulk of the deletion (several thousand lines). Do it per module so every step is reviewable.
- `speed_up.rs` and `credentials.rs` are special: they exist *only* to drive the Git program (`fsmonitor--daemon`, `version --build-options`; `git credential-manager`). With the
  engine they are already `Unsupported`; the Settings "Speed up Git" surface and the credential-manager read need a product decision (hide the surface, which the owner
  has not asked for yet). Phase 1 keeps their UI answering `Unsupported`; I will list what the user sees.

An alternative with less feature plumbing is to move the command route into a separate test-support crate. It needs the same cfg boundaries inside the reads, so I do not
recommend it.

## 4. What gets deleted, in the shipped binary

- the runner, discovery, version, locations resolver (command branch), `speed_up`/`credentials` Git calls, `cli_attempts*`, `processes_started`, `local_client_path`, `observer`
  (`set_started`/`set_completed` have no caller outside the module: to be verified on the branch before the delete);
- `Git::find`, `with_executable`, `with_environment`, `is_native`, `executable`, `version` (the engine answers `None` already);
- `GIT_MIN`-style metadata is already gone from the Rust package (`abfdc16`). `packaging/installers/linux.ps1` still fills a `GIT_MIN` token for the C# template, which the Rust
  template ignores (dead for Rust; leave it, it belongs to `c_sharp/main`'s package).

What stays that starts processes (none is Git; all on an allowlist, see 5): `native_write/hooks.rs` (the repository's hooks, with `sh` or the hook itself), the editor and terminal
launchers (`sgd_app/src/platform/shell/process_launcher.rs`), `diagnostics_report.rs` (`ver`, `sw_vers`, `uname`), `selfcheck/all.rs` (`--selfcheck --area all` child processes),
`speed_up.rs`'s `/sbin/mount`, `network_ssh` (the system `ssh -G` read in tests only, and OpenSSH use by the transport where it applies), the credential-helper and `ssh-keygen` lookups
of `network_auth`. These are reviewed again by the scan.

## 5. How the tripwire proves nothing in the shipped binary can start Git

Layers, from static to dynamic:

1. **Build**: no `command-git` in the shipped feature set (the CI guard above). With the code `cfg`-ed out there is no function in the binary that can build a Git command line.
2. **Source scan** (`tools/nogit/scan-launch-plans.ps1`): fails when production code in `crates/` names Git in a launch plan. `scan-allow.txt` must be empty; today's file is the
   inventory to empty during Phase 2. Extend it: every `Command::new(` in production code must be on an allowlist of files (the list in section 4), so a new launch fails review.
3. **Binary check** (new, cheap): after the release build, `strings`-style check of `simple-git-desktop` for the Git program names and discovery paths that only the runner used
   (`git version`, `\Git\cmd\git.exe`, `git-core`, `GIT_EXEC_PATH` lookup strings). Gives a failing build when someone brings the code back. This is a tripwire for review, as the scan is.
4. **Process gate** (`tools/nogit/run-gate.ps1`, Windows; `gate-linux.sh`, Linux): zero Git processes, empty tripwire log, no other children, in the three lanes (absent,
   tripwire, seeded), for the startup scenarios and every self-check area. Windows only is wired locally; wiring `gate-linux.sh` into `rust.yml` is the open part of T8.4.
5. **CI**: the existing `tripwire` job in `rust.yml` (ubuntu): the tests run with a failing `git` first on `PATH`; nothing may call it. Add the same job on Windows and macOS (today only ubuntu),
   and the packaged-app smoke test on a runner whose `PATH` and conventional folders have no Git (today's smoke scripts use `git` for fixtures and print its version).
6. **No counter left to cheat**: `cli_attempts` goes with the CLI, so a self-check cannot pass by "no Git attempt recorded" when the engine silently skipped a read. The checks that
   asserted "no program was asked for" assert what the user sees instead (the answer, or an `Unsupported` message), and the runner counts `Unsupported` declines per check, so a read that
   falls back to "not built in yet" still shows. (`Unsupported` already exists: it is what `no_command_route` returns.)

## 6. Order and risk

1. Move the error types and `full_path` out of `process.rs` (no behaviour change).
2. Add the `command-git` feature and the dev-dependencies; gate the runner and discovery; build the shipped binary without it; fix what no longer compiles (this finds every caller not
   listed here). All tests run with the feature on, as today.
3. The CI guard and the binary check.
4. Phase 2 deletions per read, with their tests.
5. Final gate on the shipped binary.

Risks: (a) the reads whose command route is still the only route for some input (they return `Unsupported` in the native engine; deleting the route changes nothing for users, but the
`native_*` tests that compare "native vs command" must keep the command side in the feature build); (b) `speed_up`/`credentials` user surface (section 3); (c) hooks need
`git.process().environment()`: replace with the `ConfigContext` environment (same variables) in step 1.


## 6a. Approved conditions (lead, 2026-12-21) and how each is met

1. **CI guard on the build commands we ship.** `packaging/build.ps1` runs `cargo build --profile dist` (no `-p`: every normal target of the workspace);
   `packaging/rust/linux-build.sh` runs `cargo build --profile dist --locked -p sgd_app`. The guard (one script, `tools/ci/check-no-command-git.sh`, run in
   `rust.yml` and in the release package job) resolves features for both forms with `cargo tree --edges normal,build --profile dist --features ''` equivalents
   (`cargo tree -e normal,build -f '{p} {f}' [-p sgd_app]`) and fails if `command-git` appears on any package that is linked into a binary. The dist binary check
   (`tools/ci/check-binary-strings.sh`) runs on the dist binary in the package job, with `tools/ci/binary-strings-allow.txt`: one line per allowed string, each with a reason
   after `#`. It is the backstop.
2. **Hooks.** `native_write/hooks.rs:123` takes `git.process().environment()`; it becomes the `ConfigContext` environment. Twin (Git 2.56.1 via
   `SIMPLE_GIT_DESKTOP_TEST_GIT`): one hook dumps `env` (the `GIT_*` variables) and the working directory; our commit and `git commit` each run it; the dumps must be equal
   except for the variables Git documents as internal, each named in the test (candidates: `GIT_INDEX_FILE` path, `GIT_EXEC_PATH`, `GIT_PREFIX`, `GIT_AUTHOR_DATE`/`GIT_COMMITTER_DATE`
   where Git sets them for `commit-msg`). Part of step 1.
3. **Section 7** below, before step 2.
4. **`observer`** (`set_started`, `set_completed`) is used only by `tests/submodule_stream.rs`: it goes behind the feature with the runner.
5. **speed_up.rs and credentials.rs.** Speed up Git is not hidden: it is owned by speed-opus, see `speedup-native.md` (branch nogit/speed). In T8.1 only `speed_up.rs`'s
   Git calls (`run_cancellable`) go behind `command-git`; its logic and its UI are not touched. `credentials.rs` (`credential-manager --version`, `credential fill/approve/reject`
   through the Git program): answers `Unsupported` in the engine today (the engine's own sign-in is `network_auth`); phase 1 keeps that. What the user sees today is listed
   in section 8.
6. **T8.3-8.4.** `GIT_MIN` in `packaging/installers/linux.ps1` stays (C# package). The tripwire job on Windows and macOS, and `gate-linux.sh` in `rust.yml`, are the end of T8.4
   (checked with actionlint). The smoke scripts' use of Git for fixtures stays: harness, not app.

**File boundary (from the lead, 2026-12-21):** until `nogit/speed` is merged, `native_write/worktree_writer.rs`, `path_removal.rs`, `worktree_guard.rs`, `native_worktree_remove.rs`
and their speed tests are changed only where T8.1 forces it (import lines after the error types move); each such edit is named in its commit message.

## 7. The engine's remaining "not built in" answers (`no_command_route`)

20 call sites outside tests. Evidence: `crates/sgd_core/tests/native_declines_probe.rs` (committed, `#[ignore]`: `cargo test -p sgd_core --test native_declines_probe -- --ignored --nocapture`),
which makes each input with real Git 2.56.1 in a disposable repository and asks the engine eight reads (`history_page`, `commit_files`, `patch` of a commit, `count_commits`,
`read_pending_tip`, `read_sync_tips`, `list_branch_tips`, `stashes`). BUILD004 ran Git for all of these, so it answered every input here (where Git itself can).
"Reach" = a user can bring this input to the app by opening such a repository; no UI sets it.

### 7.1 Results of the probe (engine, `Git::native`)

| Input | Result for the 8 reads |
| --- | --- |
| plain, a shallow clone (`--depth 1`), a commit message in ISO-8859-1, an included config file that is missing, a `remotes/` file, a symbolic branch | all 8 answer (`ok`) |
| **SHA-256 repository** | `open` declines: "the repository format is not supported (unknown object format 'sha256')": every read of the repository is refused |
| **reftable repository** (`--ref-format=reftable`) | `open` declines: "unsupported extension name": every read refused |
| **grafts file** (`.git/info/grafts`) | history, commit files, patch of a commit, count, pending tip, stash list: refused. Sync tips and branch tips answer |
| **replace ref** (`git replace`) | the same set refused. Sync tips and branch tips answer |
| **`log.showSignature=true`** | history and pending tip refused; the other six answer |

### 7.2 Site by site

| # | Site (read) | What makes the engine decline | Reach | BUILD004 | Call |
| --- | --- | --- | --- | --- | --- |
| 1 | `cherry_pick.rs:255` read the cherry-pick in progress | `native_picks::cherry_pick_commits`: the commit reader declines (grafts, replace refs, `log.showSignature`, the environment variables listed in `config_context`), or a commit message in a character set the reader does not convert | a cherry-pick in a repository with one of those | handled by Git | named refusal (rare input, state of a half-done cherry-pick still on disk) |
| 2 | `cherry_pick.rs:383` list branch tips (for the missing-commits check) | `try_branch_tips`: unreadable `include`, a link in the repository path, `core.worktree` that disagrees with the checkout, a symbolic ref the reader leaves, an unreadable worktree record | reachable (a repository folder behind a junction or symlink is common) | handled | **parity gap, small**: the check is skipped with a refusal where a link is in the path; fix = resolve links and read |
| 3 | `comparison.rs:55` patch of a file | the 60-odd guards of `native_patch` (probe table above for commits): grafts, replace refs, shallow only for the syntax-side read (7), a file larger than `core.bigFileThreshold` or the display limit, a NUL-byte `diff` attribute, quoted names (a name with a character Git quotes), a path that changes between file, link and submodule, assume-unchanged and skip-worktree files, an intent-to-add file, `core.safecrlf` Git would reject, an offline cloud file, two sides with different `diff` attributes on a rename, a split or sparse index | all reachable; a file over the limit is normal (a large generated file) | Git printed a patch or "binary" | **parity gap for: large text files, quoted names, sparse index**; named refusal for the rest. Size: the three are a day each (limit: print `Binary files differ` or a truncated patch as Git does; quoting: Git's own C-quoting; sparse: read the sparse index) |
| 4 | `comparison.rs:116` export the patch | same guards plus the 4 MiB export limit | reachable (Save patch) | handled | same as 3 |
| 5 | `comparison.rs:165` text of a file for syntax colouring | `try_blob_side`: another checkout than the one opened, grafts or replace refs (`can_read_commit_objects`), split or sparse index, attribute files that cannot be read | reachable, cosmetic (only colours) | handled | **acceptable named refusal** (a diff without syntax colours is still shown; to be confirmed in the view: it must not hide the diff) |
| 6 | `history.rs:37` history page | `commit_reader`: grafts file, replace refs, `log.showSignature=true`, `Git`-affecting environment variables (`GIT_CONFIG_*`, `GIT_GRAFT_FILE`, ...), SHA-256 / reftable (open fails). A commit message in another character set is **not** a decline (shown with a note) | grafts and replace refs: reachable but rare (repositories converted from SVN or with `git replace`); showSignature: a setting some people have | handled | **grafts / replace refs: parity gap, medium** (needs a walk that follows graft parents and replaced objects, as `libgit2` does not). `log.showSignature`: **trivial gap**, Git's `--no-show-signature` equivalent is "ignore the setting": we print no signature lines anyway; fix = drop the guard after checking `git log` output with the setting on (the format is fixed by `--format`, so it should not change) |
| 7 | `history.rs:132` files of a commit | `native_diff` cases: renames that could pair either way (equal similarity), more candidates than the rename limit, `diff.orderFile`, `diff.relative`, a submodule ignore rule; grafts and replace refs | reachable, mostly rare; a rename-heavy commit (a big move) reaches the limit | handled | **parity gap, small to medium** for the rename limit and ties; named refusal for `diff.orderFile` / `diff.relative` |
| 8 | `history_search.rs:51` search the messages | same as 6, plus a message the matcher cannot read as text | as 6 | handled | as 6 |
| 9 | `inventory.rs:56` branches, worktrees and remotes | `try_read_inventory`: unreadable `include`, a non-empty `remotes/` or `branches/` folder (legacy remote files), a link in the repository path, `core.worktree` disagreeing, a symbolic branch ref (`refs/heads/alias` is read, per the probe, but a symbolic ref that points outside `refs/heads` is left to Git) | link in path: reachable; legacy `remotes/` files: only old repositories | handled | **parity gap, small** (link in path), named refusal for legacy remote files |
| 10 | `repository.rs:564` newest unpublished commit | the commit reader (6) plus `range_set` over remote-tracking refs that do not resolve | as 6 | handled | as 6 |
| 11 | `repository.rs:604` count the commits | `can_read_objects(.., allow_shallow=true)` fails: grafts, replace refs; shallow allowed | as 6 | handled | as 6 |
| 12 | `speed_up.rs:120` Speed up Git | not a decline of an input: the whole surface answers `Unsupported` in the engine today ("it sets up Git's file monitor and untracked cache, which Simple Git Desktop does not run") | every user (Settings, Repository settings, status-row offer; see section 8) | handled (Git's `core.fsmonitor`, `core.untrackedCache`) | owned by speed-opus, see `speedup-native.md` |
| 13 | `stash.rs:60` stash list | `try_read_stash_list`: reftable, grafts file, replace refs, a `refs/stash` without a readable reflog, a reflog that is not UTF-8 | grafts / replace: rare; reftable: refused at open anyway | handled | as 6 (the message names "reftable, replaced or grafted commits, or an unusual reflog": accurate) |
| 14 | `submodule_details.rs:90` read `.gitmodules` | `read_gitmodules_natively` cannot parse it as a configuration file (a syntax error Git itself reports) | a broken `.gitmodules` | Git printed its error | **acceptable named refusal** (Git also fails) |
| 15 | `submodule_details.rs:159` compare the commits of a submodule | `try_compare_native`: the submodule's reader declines (grafts, replace refs, `showSignature`, the submodule's own SHA-256 / reftable) | rare | handled | as 6 |
| 16 | `submodule_details.rs:349` ahead/behind of a submodule | `reader_at` cannot open the submodule (SHA-256, reftable, missing objects: a missing object is not a decline, it answers `None`), or `graph_ahead_behind` fails | rare | handled | acceptable named refusal |
| 17 | `submodule_details.rs:414` count the commits a submodule would lose | `reader_at` as 16 | rare | handled | acceptable named refusal |
| 18 | `sync_commits.rs:29` HEAD and its upstream | `try_read_sync_tips`: libgit2 cannot open the repository (SHA-256, reftable) or fails on an odd upstream configuration (an upstream whose remote is not configured). Grafts and replace refs **do not** decline here (probe) | open failure: SHA-256 / reftable only | handled | covered by the open failure (7.3) |
| 19 | `sync_commits.rs:154` commits of a range | the commit reader (6) | as 6 | handled | as 6 |
| 20 | `unpushed.rs:44` unpushed commits | `try_list_unpushed_native`: sync tips (18) or the range reader | as 6 | handled | as 6 |

### 7.3 What stands out

1. **SHA-256 and reftable repositories are refused whole, at open.** Every read answers "the repository format is not supported" and nothing is shown. BUILD004 (Git 2.46)
   handled both. Reftable is the default of Git 3.0, so this class grows. Whether libgit2 (the vendored version in `git2`) reads reftable or SHA-256 is a question
   for the pinned library; it does not today. This is the largest item and an owner decision (a named refusal of the repository, or a feature wait).
2. **Grafts and replace refs** decline six reads at once (6, 8, 10, 11, 13, 20 and the history-derived ones). Rare, but a converted repository (SVN, `git replace` history rewrites)
   shows an empty or refused History. A medium job: the walk must substitute replaced objects and graft parents; libgit2 supports neither.
3. **`log.showSignature=true`** refuses History and the pending tip for a setting that does not change our output. Trivial to lift once confirmed.
4. **Large files, quoted names, sparse index** in the patch read (3, 4) are the user-visible gaps of the patch path; a refusal there leaves the Changes diff pane with a message
   instead of a diff, which BUILD004 never did.
5. **Links in the repository path** (a folder behind a junction or symlink) decline branch tips and the inventory (2, 9). Common on Windows (a dev drive mapped by a junction):
   a real parity gap, small.
6. The cherry-pick, submodule and sync-range sites decline only through the shared commit reader: fixing (2) fixes them.

Not covered by the probe and read from the code only: rename-limit and tie cases (7), the patch guards of (3) beyond the commit patch (the working-tree and staged kinds),
environment variables (`GIT_CONFIG_*`, `GIT_GRAFT_FILE`, ... in the user's environment, refused by `config_context`), the submodule cases (15-17).

## 8. What the user sees today for Speed up Git and the credential manager (Rust app, built-in engine)

From the code (`sgd_workspace`), not a render. **Speed up Git is hidden everywhere today, by the engine check `is_native()`** (the comment cites "owner decision 3"):

| Surface | Today with the engine | Where |
| --- | --- | --- |
| Settings and Repository settings: the Speed up checkbox | not offered (`engine_is_builtin`) | `settings_host.rs:233` and its users in `repository_settings_dialog.rs` |
| Clone dialog: the "Speed up Git" checkbox | hidden (`dialog.hide_speed_up()`) | `header_actions_registry.rs:123-129` |
| Adding or initializing a repository: the silent speed-up and its Undo notice | nothing is tried (`after_added` returns at once) | `speed_up_feature.rs:117` |
| The one-time status-row offer "Speed up Git for N repositories in your list?" | never made; the "offered" flag stays unused | `speed_up_feature.rs:260` |
| The diagnostics report ("Copy diagnostics") | the two speed-up lines (file monitor, untracked cache) are left out | `settings_feature.rs:288` |
| Anything that still calls `read_speed_up` / `set_speed_up` / `turn_on` | `Unsupported`: "it sets up Git's file monitor and untracked cache, which Simple Git Desktop does not run" | `speed_up.rs:120` |

The credential manager (`credentials.rs`): the sign-in surfaces of the engine go through `network_auth`; the Git-program calls (`credential-manager --version`, `credential fill/approve/reject`)
answer `Unsupported` and no surface calls them in the app.

**Consequence for T8.1.** The owner now wants Speed up implemented natively (speed-opus, `speedup-native.md`), so these branches will be reversed by that work. T8.1 therefore does not
touch them: `Git::is_native()` stays (it returns `true` in a build without `command-git`), the workspace code keeps its `is_native()` conditions, and only the Git calls inside
`speed_up.rs` go behind `command-git`. When speed-opus merges, the conditions are replaced by a capability check there.
