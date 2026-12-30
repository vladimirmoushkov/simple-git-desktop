# AGENTS.md

Guidance for AI coding agents (and humans who like checklists) working on **Simple Git Desktop**. Humans should also read
[CONTRIBUTING.md](CONTRIBUTING.md). When this file and the code disagree, the code wins: fix this file in the same change.

## What this is

A cross-platform desktop Git client (Windows x64, macOS on Apple silicon, Linux x64). Version 1.0 on `main`
uses Rust and GPUI. Follow [the Rust guide](docs/RUST.md#commands) to build and test it.
The app is built around Git worktrees. The title bar holds **repository → worktree → branch**
selectors. It reads and writes repositories with its own engine (libgit2 and our own code) and starts no Git program:
what the engine cannot do as Git does is refused by name.
Licence: GPL-3.0-or-later (0.34.3 and earlier: Apache-2.0). The .NET edition that shipped through 0.34.3, with R32, the
earlier Windows-only WPF release, is kept on the branch `c_sharp/main`.

## Repository map

| Path | What it is |
| --- | --- |
| `crates/sgd_core` | The Git engine: reads, writes, transport, hooks and signing. No UI. |
| `crates/sgd_model` | Comparison rows (split and unified, inline changes). |
| `crates/sgd_workspace` | Application logic without rendering: view models, workflows (`workflow/`), commands (`commands/`), dialog models (`dialogs/`), the operation tracker (`operations/`), settings (`settings/`), formatting (`formatting/`) and platform interfaces (`platform/`). |
| `crates/sgd_app` | The binary: views (`views/`), the drawn diff (`comparison/`), platform implementations (`platform/`), headless self-checks and renders (`selfcheck/`). |
| `crates/sgd_trace`, `crates/sgd_selfcheck_macros` | The bench trace; the `view_test` macro. |
| `tools/` | Benchmarks and QA drivers (`tools/README.md`); `tools/demo/new-demo-repository.sh` makes the README screenshot repository. |
| `design/` | `palette.json` (colors) → `generate_palette.py`; `check_contrast.py`; `icons.json`; `icon/` (app icon masters). |
| `packaging/` | `build.ps1` (all packages and installers), `installers/<os>.ps1`, per-OS files (`windows/msix/`: the Microsoft Store package), Docker images, package tests, smoke tests. |
| `.github/` | Workflows (`rust.yml`, `rust-packages.yml`, `release-smoke.yml`; see "Continuous integration") and the issue forms. |
| `docs/` | `ARCHITECTURE.md` (rules), `DESIGN.md` (UI spec), `RUST.md` (development guide), `INSTALL.md`, `PACKAGING.md`, `AUTH-DESIGN.md`, `PARITY.md` (R32 behavior), `perf/` and `qa/` (historical records). |

Before adding something, search for it. For example, the row view models in `sgd_workspace` (`FileItem`, `CommitItem`,
`StashItem`) already carry the tooltip and accessible name, and `formatting/relative_time_formatter.rs` formats the
relative and absolute dates.

## Build, run, test

You need the Rust toolchain of `rust-toolchain.toml`, the [native build prerequisites](docs/RUST.md#commands), and Git
for the sources and the tests (the app needs none). Commands are run from the repository root.

The build, test, clippy and format commands are in [docs/RUST.md, "Commands"](docs/RUST.md#commands). To run the app on
a checkout (isolate it first: see "Keep the user's data out of it"):

```sh
cargo run --locked --profile dev-opt -p sgd_app -- path/to/checkout
```

- **Warnings:** clippy runs with `-D warnings`; add none.
- **Durations:** a first build and the full suites take long, longer on a loaded machine. Start long runs in the
  background, and don't overlap them with each other or with self-checks. Run focused test programs while you work and
  the full suites before you finish.

## Headless self-checks and screenshots

The binary has modes that drive the views on throwaway fixture repositories and exit with 0 (pass) or non-zero (fail).
They never show a window. Use them for every UI or workflow change. The commands and their areas are in
[docs/RUST.md, "Headless self-checks and renders"](docs/RUST.md#headless-self-checks-and-renders); the checks make their
own repositories.

- The self-checks are the view tests themselves (`#[sgd_selfcheck_macros::view_test]`), so new UI needs a new test
  with that attribute and, where it shows something new, a new scene in `selfcheck/shots`. Look at the renders yourself.
- **Windows: the executable is a GUI-subsystem program.** PowerShell's `&` returns immediately, without waiting and
  without an exit code. Use `cargo run`, which waits, or `Start-Process -Wait -PassThru -NoNewWindow`.
- **A failing check:** if a check fails on a busy machine, rerun the area once with the machine quiet. If it fails
  again, run the same area on an unchanged copy of HEAD before calling it a real failure, and report flaky checks
  separately.
- Tests and headless modes can leave `simplegit-*` folders (some hold small fixture repositories) in the temporary
  folder. Delete the ones your own runs created when you are done.

## Keep the user's data out of it

- The tests and the headless modes already use temporary settings and a private Git configuration.
- Running the real app on a checkout (`cargo run … -- <checkout>`) is different. Set:
  - `SIMPLE_GIT_DESKTOP_SETTINGS_PATH` to an **absolute** path of a file in a temporary folder (a relative path is
    ignored and the real settings are used);
  - `GIT_CONFIG_GLOBAL` to a temporary file;
  - `GIT_CONFIG_NOSYSTEM=1`.
- Use disposable repositories, never a real checkout, for anything that writes. Use fictional names and `example.com`
  addresses in test data: no real people, paths, remote URLs or private project names.
- Never change the global Git config, credentials, SSH keys or known_hosts.

## Working on someone else's machine

Agents often run on the maintainer's own workstation, next to their other work. On top of the section above:

- **Nothing on the screen.** Never show an app window on the interactive desktop or capture the screen. Use the
  headless modes and the bench runner's private desktop, unless the machine's owner asks otherwise.
- **Processes:** stop only processes you started, by their process ID, never by name. Never close the owner's own
  running copy of the app; an MSI upgrade needs it closed, so ask.
- **Other repositories are read-only.** Write only to this checkout and to disposable repositories, and never copy
  another repository to test or measure: its ignored folders (dependencies, build output) can be far larger than the
  tracked files, and such a copy once filled the disk. Use generated fixtures (`tools/README.md`, "Fixtures") shaped
  like the case at hand, a few GB at most, and check free space before writing large data. Read-only timings on a
  real repository (with `GIT_OPTIONAL_LOCKS=0`) are for the lead agent, not for sub-agents.
- **Installs:** installing a package on the machine (the MSI, or the MSIX test install) needs the owner's OK each time.
- **Accounts:** never create accounts, pass identity checks or submit anything in Partner Center, SignPath or any
  other service for the owner. They do that themselves.
- **Authentication:** report simulated authentication tests separately from checks against real HTTPS, SSH or
  hardware keys.

## Working with sub-agents

- The lead agent delegates implementation, porting and QA, each in its own worktree and branch. It reads every
  agent's decisions and diffs, looks at the renders itself (light and dark, the minimum window, long names and paths)
  and fixes visual flaws itself instead of handing them back.
- Every brief repeats "Keep the user's data out of it" and "Working on someone else's machine". A brief that writes
  large data states a size limit and a free-space check.
- On a busy machine run two or three agents at most, and their test suites and self-checks one at a time: run
  together, both suites and `--selfcheck --area all` once gave 14 false failures (all timeouts) that passed alone.
  Compare timings only from interleaved baseline and new runs, because the load drifts.
- An agent that goes idle without its final report may simply be done. Look at its worktree (`git log`, `git status`)
  and its processes at once, and take over the review, merge and checks instead of waiting.

## Rules for changes

Architecture (details in `docs/ARCHITECTURE.md`):
- Nothing blocks the UI thread. Git, disk, diffing and tokenizing run on GPUI's background executor.
- The latest request wins: a view that reads again cancels the read before; stale results are dropped.
- Caches are bounded (entries and bytes) and keyed by their inputs.
- Writes go through the operation tracker (see `run_write` in `sgd_workspace/src/header`). After any dialog, re-check
  that the same checkout is open and nothing else is writing (`same_checkout`, `can_still_write`).
- **Dialogs open in the same frame.** Never wait for a repository read before showing a dialog. Open it with cached data
  and load the rest behind it (`load_behind`).
- Commands are registered in `sgd_workspace/src/commands` with a label, a tooltip and, where useful, a gesture. Views
  bind to them with `bind_command`.
- OS-specific code stays behind interfaces declared in `sgd_workspace/src/platform` and implemented in
  `sgd_app/src/platform`.
- The Microsoft Store edition never runs the app's own update check, because the Store updates it: skip the check when
  `PackagedApp::is_packaged()` is true.
- The update check (`sgd_workspace/src/settings/update_check.rs`) is the app's only network access besides the servers
  of the repositories. Its HTTP client (`HttpFetcher`) is handed over only by the desktop app's own start
  (`UpdateCheck::enable`); tests, self-checks and renders never get it. Never add a real network call to them.
- Views draw and pass events on. Logic belongs in `sgd_workspace`, where it is tested without rendering.

UI and design (details in `docs/DESIGN.md`):
- Keep the compact layout and its simplicity: refine it, don't redesign it. Clipped or overlapping text is a defect to
  fix, not a note.
- Colors come only from `Palette` (`sgd_app/src/palette.rs`), generated from `design/palette.json` by
  `python design/generate_palette.py`. New color pairs go in `design/contrast-checks.json`. Run
  `python design/check_contrast.py design/palette.json design/contrast-checks.json`, which must report `failures: 0`.
- Icons are Lucide SVG files in `crates/sgd_app/assets/icons`, named by key in `design/icons.json`. Every icon button has
  a tooltip and an accessible name (`docs/RUST.md`, "Accessibility").
- Spacing steps are 4/8/12/16 px. Check light and dark, the minimum window (1040 × 608), 150 % and 200 % scaling (see the renders note in docs/RUST.md), and long names and paths.
- Update `docs/DESIGN.md` when you change how something looks or behaves.

Git behavior:
- A write must leave the repository exactly as the equivalent `git` command would. Test against real Git in disposable
  repositories.
- No production code looks for or starts a Git program (`crates/sgd_core/tests/no_git_lookup.rs`); tests
  start Git themselves to compare with it. What is started, and what holds that: docs/ARCHITECTURE.md, "What the app
  starts".
- No index write uses a Git program. Every one goes through `IndexTxn`
  (`crates/sgd_core/src/native_write/index_txn.rs`): it takes `index.lock` with an exclusive create, edits a private copy
  and renames it over `index`, so a competing Git fails cleanly. It reads index versions 2 to 4. It keeps the entry flags,
  the cache tree (`TREE`, invalidated as Git does) and the resolve-undo data (`REUC`). It **drops** `UNTR` (untracked
  cache), `FSMN` (fsmonitor), `EOIE` and `IEOT`: Git rebuilds them at its next index write, and a drop changes no entry
  (worktree remove ignores such a rewrite when it compares the index). It **refuses**, before creating any file, a split
  index (`link`) and a sparse index (`sdir`). Tests against real Git in disposable repositories guard each of these:
  `crates/sgd_core/tests/native_write/index_features.rs` (every extension and version), `index_txn.rs`, `owned_lock.rs`
  and `locks.rs`. A change to what `IndexTxn` keeps or drops needs a case there first.

Tests:
- Never set process-wide environment variables in a test. Tests run in parallel threads of one process. Give a variable
  to the Git process that needs it (`common::run_with` in `crates/sgd_core/tests/common`).
- Waits for work on another thread are generous (seconds, returning as soon as the condition holds): a CI runner can be
  slow to schedule it.
- The tests compare with another Git when `SIMPLE_GIT_DESKTOP_TEST_GIT` is its full path. To reproduce CI's newer Git on
  Windows, unpack the portable MinGit of that version into a temporary folder and point the variable at its
  `cmd/git.exe`.

## Names

| Thing | Name |
| --- | --- |
| Product | Simple Git Desktop |
| Crates | `sgd_core`, `sgd_model`, `sgd_workspace`, `sgd_app` |
| Executable | `simple-git-desktop` in a development build; `SimpleGitDesktop` in packages |
| Environment variables | `SIMPLE_GIT_DESKTOP_*` |
| Settings folder | `SimpleGitDesktop` |

Old names (Git Worktree Client, `GitWorktreeClient`, `git-worktree-client`, `GWC_*`) stay only in a few places. They
are kept in the historical records (`docs/qa/`, `docs/perf/`, `docs/R32-PLAN.md`, `docs/PARITY.md`), in the bench tools
that drive R32, and in the one-time settings import. Do not rename them.

## Continuous integration

- `.github/workflows/rust.yml` runs on pushes to `main`, pull requests and by hand, on Windows x64, Linux x64 and macOS
  on Apple silicon: the format, clippy, the tests and the self-check (`docs/RUST.md`, "Commands").
- GitHub retires runner images. A job cancelled at once with "The configuration '…' is not supported" (macos-14 in
  December 2026) needs a current label in both workflows.
- `rust.yml` runs the app from a build. `rust-packages.yml` runs the smoke test on the packages it builds; the release
  smoke test starts the published ones: that is how the macOS bundle of 0.33.0 and 0.34.0, which did not start at all,
  reached a release.
- `.github/workflows/release-smoke.yml` tests a published release from its downloaded files on all three systems,
  with `packaging/verify-sums.sh`, `smoke-windows.ps1`, `smoke-linux.sh`, `smoke-macos.sh` and
  `rust/linux-package-test.sh`
  (see `docs/PACKAGING.md`, "Smoke tests"). It runs when a release or pre-release is published, or by hand:
  `gh workflow run release-smoke.yml -f tag=v1.0.0-rc.1`. How a release is assembled and published:
  `docs/PACKAGING.md`, "Publishing a release" (`packaging/publish-release.ps1`).
- Every action is pinned to a full commit SHA with its version in a comment. When you change one, look the SHA up
  (`gh api repos/<owner>/<action>/git/ref/tags/<tag>`, and the tag object behind it if the tag is annotated) and
  update the comment too. Check workflow changes with [actionlint](https://github.com/rhysd/actionlint), which also
  runs shellcheck on the scripts.
- The workflows only read the repository (`permissions: contents: read`) and never set the runner's global Git
  identity: the tests and self-checks bring their own configuration.

## Releases

- Releases are described in `docs/PACKAGING.md`.
- After a release is published, check the **Release smoke test** run (see "Continuous integration").
- Do not run `packaging/build.ps1` (20-40 minutes, needs Docker) or the MSI install test in
  `packaging/windows/INSTALLER.md` (it installs into the current user's profile) unless the machine's owner asks.
- **Licences:** every package carries `LICENSE`, `NOTICE`, `THIRD-PARTY-NOTICES.md` and the font licences in its `licenses` folder, and `THIRD-PARTY-LICENSES.txt` (generated, committed, `python tools/gpui/licences.py check` in CI; see `docs/RUST.md`, "Licences"). A change to `Cargo.lock` regenerates it. A new dependency with a license the audit rejects is not added.
- Release packages need a clean tree with LF line endings. On Windows, `* text=auto` checks text out with CRLF, so set
  `git config core.eol lf` and check the files out again first.
- The version is `[workspace.package] version` in `Cargo.toml`.
- Publish a new release as a **pre-release** first: the release smoke test runs when a release is published, and
  starts every package on its system (the only place the macOS package is started). Mark it the latest release when
  the smoke test passes. If a published package turns out broken, delete that asset, put a note at the top of the
  release notes and fix it in a patch release. Never move or reuse a tag.
- The GitHub release carries the eight packages and a `SHA256SUMS` without the MSIX: the MSIX is unsigned until the
  Store signs it, so it would not install from GitHub. It goes to Partner Center (`docs/store/listing.md`).
- **Code signing:** only the Store's MSIX is signed (by Microsoft), so SmartScreen warns on the MSI and the zip. The
  Store takes no unsigned MSI or EXE (those need a trusted-root certificate), which is why it gets the MSIX. SignPath
  Foundation declined for now (December 2026: the project needs more community traction first), so the MSI, the zip
  and the macOS and Linux packages stay unsigned; do not add signing steps. If signing comes later: no certificate
  silences SmartScreen at once (reputation builds over weeks), and sign only our own files, never third-party ones.

## Recent development (December 2026)

- **0.34.0 to 0.34.3** (C# edition; 2026-12-09 to 2026-12-10, tags on `0dd4d7b`, `9436f2f`, `7cd826f` and `136b4bd`;
  0.34.3 is the latest full release). The macOS downloads of 0.33.0 and 0.34.0 did not start and were removed from both
  releases; 0.34.1 fixed the macOS bundle, and 0.34.2 was the first release whose smoke test passed on all three systems.
- **Microsoft Store:** Microsoft approved the app (product 9P031ZHR6D4R); it is listed at
  https://apps.microsoft.com/detail/9P031ZHR6D4R since December 2026, and the README's download section links it.
  Each new submission needs a higher version than the last one submitted (0.34.3's MSIX is built for the next).
- **CI flakiness:** timing-sensitive tests and checks have each failed once on GitHub's runners and were made robust as
  found. Expect more of the same kind; fix them the same way (see "Tests"). But read the failure's numbers before calling
  it timing: a viewport check of the Changes area in the C# edition failed again after a longer wait, and was a real race in the product (offset 300, then
  0 for good), then reproduced deterministically by the Changes self-check (here: `crates/sgd_app/src/selfcheck`).
- **Memory:** reduce it only where that costs no speed: measure the start, the first History row, opening a diff, a
  refresh and dialog openings before and after, on a generated fixture, and drop changes that slow them.
- **Later candidates:** winget, Homebrew and AUR. Code signing waits until SignPath accepts the project.

## Commits and pull requests

- One topic per commit or pull request. Subjects are short and present tense, and say what changes for the user,
  usually with the area first: `History: a cancelled read clears the commit details`.
- A change that somebody coming from the last release (a release candidate counts) would notice gets one line under
  `## Unreleased` in `CHANGELOG.md`, in that person's words and never about a state that was not released; every other
  change, with its reason, goes into `docs/CHANGELOG-1.0.0-rc.2-full.md`.
- Commit with the identity configured for the repository. Never put personal email addresses, credentials or tokens in
  commits, code, test data or packages. Do not rewrite published history.

## Pushing to GitHub

- Push only `main` and release tags to `origin`, the project's GitHub repository, and only when the owner asks.
- Before a push, search the outgoing commits (`git log -p origin/main..main`), and before a release the packages too,
  for personal email addresses, private project or company names, local user folders and tokens. Look at every hit:
  short names also match inside identifiers in binaries.
- Sign in without touching the machine's credential store: the GitHub CLI with its own `GH_CONFIG_DIR` in a temporary
  folder, `gh auth login --hostname github.com --git-protocol https --web --scopes workflow` (the owner enters the
  one-time code, which expires after about 15 minutes; `workflow` is needed for changes under `.github/workflows`),
  then `git -c credential.helper= -c "credential.helper=!<path to gh> auth git-credential" push origin main`.
- Afterwards run `gh auth logout`, delete that folder, and check that no GitHub entry is left in the credential store
  (`cmdkey /list` on Windows).

## Done means

1. No build errors and no new warnings (clippy with `-D warnings`), and the format check passes.
2. The focused tests pass, then the full suites (`cargo test --workspace`).
3. For UI or workflow changes: the self-check areas that cover the feature pass (docs/RUST.md lists them), and you looked at
   the `--shots` renders in light and dark.
4. `docs/DESIGN.md`, `docs/ARCHITECTURE.md`, `CHANGELOG.md` and this file are updated where the change affects them.
5. Nothing private was added, and only disposable repositories and temporary settings were used.
