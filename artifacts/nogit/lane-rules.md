> **Windows machine only.** Paths, the slot script and its variables below do not exist on the Linux machine: see `START-HERE.md`.

# Rules for every no-Git lane

Read these, then `AGENTS.md`, `docs/RUST.md`, the specification
`C:\dev\simple-git-desktop\artifacts\planning\git-cli-independence.md`, the handoff
`C:\dev\simple-git-desktop\artifacts\handoff\sonnet-no-git-runtime.md` and the boundary contract
`C:\dev\simple-git-desktop\artifacts\nogit\boundary-contract.md`. Where AGENTS.md talks about the C# edition, the Rust
rules in `docs/RUST.md` apply instead.

## Where you work

- Only in your own worktree `D:\dev\sgd-wt\nogit-<lane>` on branch `nogit/<lane>`. Never check out, merge or rebase
  other branches yourself; the lead merges into `nogit/main` and tells you when to take it.
- Evidence and reports (not committed): `C:\dev\simple-git-desktop\artifacts\nogit\<lane>\`. Keep private data out of reports, verdict files and anything you quote (raw logs may hold local temp paths; write them as `%TEMP%\...`, never the account name):
  no user names, real repository paths, remote URLs or tokens. Use `example.com` and fictional names.
- Edit only the files your brief lists as yours. If you need a change in another lane's file, a new external
  dependency, or a change to `Cargo.toml`/`Cargo.lock` (only lane D may), stop that part and put it in your report.

## The owner's machine

- Follow AGENTS.md "Keep the user's data out of it" and "Working on someone else's machine" exactly: disposable
  repositories only, isolated settings (`SIMPLE_GIT_DESKTOP_SETTINGS_PATH` absolute, in a temp folder) and Git
  configuration (`GIT_CONFIG_GLOBAL` to a temp file, `GIT_CONFIG_NOSYSTEM=1`) for anything you launch, nothing shown
  on the interactive desktop, stop only processes you started and only by their process ID.
- Never replace, rename, hide or mask the owner's installed Git, never change PATH for anything but a process you
  start, never touch the global Git config, credentials, SSH keys, known_hosts or the owner's app settings.
- Before launching an app binary, check that it cannot hand its arguments to the owner's running copy (window reuse:
  `sgd_app/src/platform/instance`, keyed by the settings file; tracing disables it). If unsure, stop and report.

## Builds (the machine ran out of memory once)

- **Every Cargo command that compiles (build, test, clippy, run) goes through the build slot:**
  `pwsh -NoProfile -File C:/dev/simple-git-desktop/artifacts/nogit/cargo-slot.ps1 cargo test -p sgd_core --profile dev-opt --locked --test open_status`
  It allows two builds machine-wide (the lanes and the lead share it), waits for memory, and sets `CARGO_BUILD_JOBS=3`.
  It can wait a long time: the machine has little commit headroom (about 22 GB free when this started). Do reading,
  writing and design work while you wait (run it in the background if your tools allow), never bypass it, and never
  run two Cargo commands at once. `cargo fmt` needs no slot.
- **Since 2026-12-15 21:20** the script compiles `cargo test` in a build slot, gives that slot back, and runs the tests in
  one of three run slots. Use the same command as before. Do not edit sources between the two steps of your own
  command: the second step would compile again outside the build slot. Tests from two or three lanes can run at the
  same time, so rerun a timing failure alone before you call it real.
- **Waiting for a build is not a reason to stop.** Start the slot command with `run_in_background` and its output in a
  log, then wait with Monitor (an until-loop on the log: "Finished", "error: could not compile", "test result"), or
  run it in the foreground with the 600000 ms timeout and rerun on a timeout. Never end your turn or hand back while a
  build of yours is queued or running; edit, write tests or draft the report meanwhile.
- **Never build in another worktree** than your own.
- A new worktree on Windows does not compile OpenSSL (about 60 minutes, and it holds a build slot). For every Cargo command
  there, set `OPENSSL_NO_VENDOR=1`, `OPENSSL_STATIC=1` and `OPENSSL_DIR=D:/dev/sgd-wt/tools/openssl-3.6.3-static` (openssl-src
  300.6.1+3.6.3, copied from nogit-main; checked 2026-12-16 with sgd_core and one example, not with the app). Only for
  reviews and tests: packages and CI build OpenSSL themselves. The four lanes' worktrees have their own copy and stay as
  they are.
- Use the `dev-opt` profile and `--locked`. Check drive C before a build: stop and report if less than 40 GB is free.
- The lead's baseline of the untouched tree (clippy and the full workspace tests) is being written to
  `C:\dev\simple-git-desktop\artifacts\nogit\baseline\` (`clippy.log`, `test.log`); use it to tell existing failures
  from yours once it is there.
- While working, build and run single test binaries or filters (`--test <name>`, `--lib <module>`). Confirm a filter
  actually ran tests; "0 passed" is "not run". Full workspace suites and self-checks are the lead's job at gates.
- Fixture repositories: generated, small (a few hundred MB at most unless your brief says otherwise), in temp
  folders; delete your `simplegit-*` and fixture folders when done.

## Test names (the skip-word trap, 2026-12-22)

Outside the measurement window the functional runs use `-- --skip speed --skip timing --skip perf --skip bench --skip flush_to_disk`, and
cargo skips by substring of the full test name. A test whose name contains one of those words is never run in those calls, and
passes by silence: one of ours (`files_above_the_speed_limit…`) was skipped for a day. Test names, module names and file names
under `tests/` must not contain `speed`, `timing`, `perf`, `bench` or `flush_to_disk`, except for the tests that really are
measurements. After adding a test, check that its name appears as `ok` in the run's output, not only the count.

## Code

- Keep the existing domains, operation tracker, generations and bounded caches (docs/ARCHITECTURE.md, docs/RUST.md).
  Nothing blocks the UI thread. No generic abstraction layer that duplicates native operations.
- Compare with Git as the **oracle in the test harness only** (the existing `common` helpers, separate processes),
  never inside the product.
- `cargo fmt --all` and clippy (`cargo clippy -p <crate> --all-targets --locked --profile dev-opt -- -D warnings`) clean
  for the crates you touched.
- Commit early and often on your branch with the repository's identity, subjects in the project's style
  (`Area: what changes for the user`), ending with `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`.
  No pushes, no tags, no installs, no publishing.

## Decisions and reports

- You implement; you do not decide product scope. Anything the specification marks as an owner decision, any
  behaviour that would differ from Git, any data-safety doubt: write it down as a blocker with evidence (smallest
  fixture, steps, Git's result, ours) and continue with independent work.
- Never count a skipped or unsupported case as a pass.
- Finish with `C:\dev\simple-git-desktop\artifacts\nogit\<lane>\report-wave1.md`: commits (hashes and subjects),
  files changed, every command you ran with its result, what is done, what is not, blockers and open questions, and
  what you would do next. Your final message summarises the same in under 400 words.

## SSH and credentials in tests (added after G1 of lane D)

- Any test that starts `ssh` or `plink` isolates it completely:
  - `-F <temp file>` (or `-F none`);
  - `-o IdentityAgent=none`;
  - `-o UserKnownHostsFile=<temp>`;
  - `-o GlobalKnownHostsFile=` pointed at the null device;
  - `-o IdentitiesOnly=yes -i <test key>`;
  - `BatchMode=yes`.

  Win32-OpenSSH otherwise reads the owner's `~/.ssh/config` and uses the agent pipe even when HOME and
  `SSH_AUTH_SOCK` are changed.
- Never call `Cred::credential_helper` / `CredentialHelper`, Git Credential Manager or any credential store, keychain
  or agent.


## Git commands in scripts (added 2026-12-16 after an incident)

An Opus reviewer's scenario script failed to `cd` into its temporary repository, and its Git commands ran in the owner's
checkout `C:\dev\simple-git-desktop` instead: two commits on `main` and a branch. It was undone, but it must not happen again.

- Every Git command in a script names its repository explicitly: `git -C "$repo" ...` with an absolute path under your
  own temporary folder. Never rely on the current folder, and never `cd dir; git ...` (a failed `cd` carries on).
- Start every script with `set -eu` and check the folder before the first Git command:
  `case "$(cd "$repo" && pwd -W)" in "$TEMP_ROOT"*) ;; *) echo "wrong folder"; exit 1;; esac`.
- Export `GIT_CEILING_DIRECTORIES` set to the parent of your temporary root, so Git never finds a repository above it.
- Never run Git with the current folder inside `C:\dev\simple-git-desktop` or another lane's worktree, except the
  read-only commands the brief allows (`log`, `diff`, `show`, `status`).
- If a command did run in the wrong place anyway, stop, change nothing more, and report exactly what happened.

## Speed (owner, 2026-12-19; replaces the 1.5x allowance)

- Every operation must be at least as fast as the Git command it replaces, or as BUILD004 for the app's journeys. A median ratio above 1.00x over at least 9 interleaved pairs is a defect, however small.
- Dig into a slow cell by phase (sgd_trace spans against GIT_TRACE2_PERF), name the losing phase and why, and send the lead the fix's design before writing it.
- Measure only from 19:00 to 06:30, through the slot with SGD_MEASURE=1 and SGD_MEASURE_TIMEOUT. See the plan, section 8.
- A run counts only if the machine was quiet. Since 2026-12-20 the slot waits until the CPU load is at most 25 % and refuses with exit 4 after 30 minutes (SGD_MEASURE_MAXLOAD, SGD_MEASURE_WAIT). On exit 4, do functional work and try again later. The 2026-12-20 day runs (CPU 73-100 %) don't count.

- (2026-12-22) Something on this machine deletes files with old modification times under %TEMP%. Extract downloaded
  archives with `tar -m` (or touch the files), so a crate unpacked with its original 2006 times keeps its files.
- (2026-12-22) Test names must not contain the skip words (speed, timing, perf, bench, flush_to_disk): the functional
  runs pass `--skip` for each, and a test named with one of them is silently left out.

- (2026-12-22, the move to D:) Worktrees, tools and the slot folder are in D:\dev\sgd-wt; each worktree builds in its own target folder there (D:\sgd-build only for an explicit CARGO_TARGET_DIR); formerly planned
  D:\sgd-build\<worktree> (not used by default; a build folder on C: is refused with exit 5; a build is refused with
  exit 6 below 35 GB free on its drive); BUILD004 and the other release builds in D:\sgd-artifacts\release. The main
  checkout C:\dev\simple-git-desktop (and its artifacts, the slot script, the fixtures) stays on C:. Tests' Git:
  SIMPLE_GIT_DESKTOP_TEST_GIT=D:/dev/sgd-wt/tools/mingit-2.56.1/cmd/git.exe.
