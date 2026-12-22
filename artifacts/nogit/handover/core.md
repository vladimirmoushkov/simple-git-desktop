# Handover: lane "core" (branch `nogit/main`)

For an agent on Linux. Paths are relative to the repository root. Read `AGENTS.md` and `docs/RUST.md` first.

## Goal of the lane

Ship the Rust edition without the Git program: the built-in engine (`crates/sgd_core`) must do what Git does, or refuse
by name. This lane owns `crates/sgd_core/src/process.rs` and the command routes (behind the `command-git` feature),
`.github/workflows`, `tools/ci`, `tools/nogit`, `packaging` (except `packaging/publish-release.ps1`,
`packaging/release.ps1` and the release part of `docs/PACKAGING.md`, which another lane owns), and stream R.
For the push address fix it also owned `remote_addresses` and its direct callers in `network_native.rs`
(that file otherwise belongs to the SHA-256/formats lane).

## Branch and commits

`nogit/main`, no push done by this lane.

- `17b313e5` start of this round: the command runner is behind `command-git` (T8.1 steps 2 and 3).
- `e89a341f` Network: a push goes where Git's would (finished, partly tested).
- `1c603c57` WIP: native_picks push URL (complete in intent, last guard never compiled).

`nogit/speed`, then `nogit/formats-b`, were waiting to be merged into `nogit/main` for the second commit. The
coordinator does the merges. libgit2 2.0 is decided (go).

## Done, with test evidence

Both found on Windows with Git 2.56.1.

1. **The engine could push to another repository than Git and report success** (`e89a341f`). Causes: `pushInsteadOf`
   was applied to the result of `insteadOf`, not to the configured address; libgit2 rewrote the address it was given
   a second time. `remote_addresses` now follows Git's `alias_all_urls`; where libgit2 would move the address again,
   fetch, push, test connection and clone refuse ("would rewrite the address a second time").
   Evidence: the seven first twins of `tests/native_push_address.rs` failed 7/7 before and passed 7/7 after;
   9/9 with both commits; `sgd_core` lib 330/330; `native_fetch_differences` 8/8.
2. **`native_picks a_remote_and_the_remote_rewrite_equal_gits` failed on the merge of the speed branch** (`1c603c57`).
   Cause: `nogit/speed`'s commit `dc1fb291` adds a global `url.<test root>/.insteadOf = sgd-test-mirror://` to the
   shared test home, and `native_picks::push_urls` declined on any `url.` setting. No real system or global
   configuration was read (checked). `push_urls` now returns `remote_addresses`.

Git's address rules, checked against 2.56.1: `pushInsteadOf` matches the address as configured; a `pushurl` gets
`insteadOf` only; with several urls only those a `pushInsteadOf` rule matches are pushed to; an empty `url`/`pushurl`
empties the list; the longest prefix wins; of equal length, the base named first; an empty value matches everything.

Address paths checked: fetch/pull, test connection, push/publish, remote rewrite, clone, submodule add, update and
push, a remote's web page (was wrong, fixed), the Settings URL field (shows the configured value, unchanged). No
delete-remote-branch feature exists. Sign-ins and Windows-account approval are keyed by the address libgit2 really
contacts; the authentication profile is chosen by remote name.

No `CHANGELOG.md` line: no released version has `network_native.rs`.

## Unfinished, file by file

`1c603c57` is WIP:

- `crates/sgd_core/src/native_picks.rs`: `upstream` now calls `network_policy::check_values_present` first. Never
  compiled. It declines on any valueless `url`, `pushurl`, `fetch`, `insteadOf`, `branch.*.remote`/`merge` and so
  on, which may change what `tests/native_null_values.rs` expects. That binary was not run.
- `crates/sgd_core/src/network_native.rs`: `native_remote_url` has the same check before `find_remote`. Never compiled.
- `crates/sgd_core/tests/native_picks.rs`: new `url_rules_give_the_remote_rewrite_gits_push_url`. Its form before the
  guard ended the whole binary with an access violation (libgit2 and the valueless rule, the last step of the test).
  Its assertions on the text "missing value" are unverified.
- `crates/sgd_core/tests/native_push_address.rs`: `the_prepared_rewrite_names_the_address_git_names` passed.

Not run with either commit: `network_native`, `native_null_values`, `native_fetch_hooks`, `native_push_hooks`,
`native_submodule_net`, `native_transport`, `native_remote_save`, the other test binaries, `sgd_workspace`, clippy on
the changed files, the self-checks. Real HTTPS and SSH servers were not tried.

## Next steps, in order

1. Build and run on Linux:
   `cargo test -p sgd_core --profile dev-opt --locked --no-fail-fast --test native_picks --test native_push_address
   --test native_null_values --test network_native --test native_fetch_hooks --test native_push_hooks
   --test native_submodule_net --test native_transport --test native_remote_save`, then `--lib`.
   Point `SIMPLE_GIT_DESKTOP_TEST_GIT` at a Git 2.56.1: the twins were written against it. Fix what fails; then
   amend nothing, add a commit.
2. After the speed merge, check `a_remote_and_the_remote_rewrite_equal_gits` passes (the point of task 1).
3. Run clippy and compare with the base (see "Decisions and traps").
4. **Lift the second-rewrite refusal before any release** (the coordinator's next task for this lane, once the merges
   are done). A realistic setup is refused today: `[url "https://mirror.example.com/https://"] insteadOf = https://`.
   Git rewrites once and works. libgit2 has `GIT_REMOTE_CREATE_SKIP_INSTEADOF`
   (`third_party/libgit2-sys/libgit2/include/git2/remote.h`, used in `src/libgit2/remote.c`), which the vendored
   `libgit2-sys` and `git2` do not bind. Add a small safe binding in `third_party/git2` that creates a remote with an
   already resolved address. Design it together with where proxy and `http.<url>.*` settings and credentials are
   looked up: they must use the server really contacted, as Git does. Another lane was adding a file to
   `third_party/git2`; merge first. Then turn the twin
   `a_mirror_rule_whose_result_matches_its_pattern_is_a_known_refusal` into an equality with Git, and drop
   `refuse_second_rewrite`.
5. **Task 2: tell the coordinator before starting.** The rest of T8.1 step 3 and T8.4's CI part:
   - `.github/workflows/rust.yml`: the `tripwire` job exists for ubuntu only. Add it on Windows and macOS (a fake
     `git` first on `PATH` that fails the run). On Windows a shell script is not found by `CreateProcess`: it needs
     a `git.exe`; `tools/nogit/build-probe-tools.ps1` builds one from `tools/nogit/probe-tools`. A tripwire on
     `PATH` does not see a launch by full path; the process gates do.
   - Wire `tools/nogit/linux/gate-linux.sh` into `rust.yml` (read its header; it needs `strace` and, for the app, a
     display wrapper or software rendering). On Linux it can be run locally first, `--controls` before the app.
   - Pin every action to a full commit SHA with the version in a comment. Check the workflow with `actionlint`
     (it was not installed on the Windows machine, so the `command-git-off` and `tripwire` jobs were never linted).
     Nothing was pushed: none of these jobs has run on CI. Say so in the report.
6. Later, in the lane: T8.2 gate refresh; phase 2 (below); the open residuals.

Do not start T8.1 phase 2 (deleting the command routes): it waits for gate G3 and for the lead to read section 7 of
`artifacts/nogit/design/T81-delete-cli.md`.

## Decisions and traps

- A named refusal is safe and acceptable to merge; a silent other answer is not. The mirror refusal must not ship.
- `tests/common/mod.rs` gives all tests one test home. A rule added there reaches every test. Never write it, or set
  process-wide environment variables, during a test.
- Never call a credential helper or keychain. Disposable repositories only; never change the real Git configuration.
- Loading a remote while a `url.<base>.insteadOf` has no value ends the process inside libgit2. Check before
  `find_remote`. Other callers of `find_remote` were not audited for this: worth a look.
- Test names must not contain `speed`, `timing`, `perf`, `bench` or `flush_to_disk`: the functional filter skips them.
- Do not run `cargo fmt -p sgd_core`: the tree is not formatted throughout and it rewrites files of other lanes. Use
  `rustfmt --edition 2024 --check <files>`; `network_native.rs` already differs in `follow_remote_head` at the base.
- `cargo clippy -p sgd_core --all-targets -- -D warnings` fails at the base with three errors in other lanes' files
  (`native_write/integrate.rs`, two `needless_borrow`; `native_write/worktree_writer.rs`, one `needless_range_loop`,
  as seen on Windows).
- Dev-dependencies enable `sgd_core/command-git` for tests; `cargo build -p sgd_app` must leave it off
  (`tools/nogit/check-command-git-off.sh`, `check-binary-has-no-git-runner.sh`). The T81 note names `tools/ci` for
  these scripts; they are in `tools/nogit`.
- The new twins were never run on Linux. Watch `url.` rules built from temporary paths, and `GIT_CONFIG_GLOBAL` in
  `native_push_address.rs` (`global_rules`).
- Do not set `SGD_MEASURE`; measurements belong to the night runs.

## Open residuals (from the lane's earlier round)

- Mapped and `subst` drives unverified for the realpath fix; a UNC twin is skipped; the symlink variant of the link
  twin is untested on Windows.
- `diff.orderFile` stays a named refusal; packed blobs above 256 MiB are declined by the large-read cap.
- `IndexEntry` ids are 20 bytes; SHA-256 and reftable belong to the formats lane.
- A rewrite-panic test added in `8aee829` proves nothing; only the one of `5b9a398` discriminates.
- `tools/nogit/known-gaps.json` is stale.
- M1 `mwindow` bounds for the walk without a commit graph (a measured step); H2b (switch the take-back to the
  writer's created-paths list after the speed merge); the `pull_random` fixture from `b3161ab`.
- Still owed: the remaining `sgd_core` and `sgd_workspace` integration suites, the shipped-build guard at HEAD, and
  `--selfcheck --area all`.

## What needs Windows

- `tools/nogit/run-gate.ps1` (the process gate, T8.2) and the probe tools' Windows controls.
- Running the Windows tripwire job's script, and anything about Windows-account sign-in approval, mapped drives,
  MSI/MSIX packaging.
- The macOS tripwire job needs a Mac or CI.

## Design notes to read

`artifacts/nogit/design/T81-delete-cli.md` (sections 5, 6a, 7), `artifacts/nogit/handover/solo.md`,
`artifacts/nogit/briefs/common.md`. For the follow-up in step 4 also `artifacts/nogit/design/F5-network-formats.md`
if it touches the network code's formats. These notes are not tracked by Git; get them with this file.

No scratch file outside the repository is needed.
