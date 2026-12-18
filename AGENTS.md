# AGENTS.md

Guidance for AI coding agents (and humans who like checklists) working on **Simple Git Desktop**. Humans should also read
[CONTRIBUTING.md](CONTRIBUTING.md). When this file and the code disagree, the code wins: fix this file in the same change.

## What this is

A cross-platform desktop Git client (Windows x64, macOS on Apple silicon, Linux x64). Version 1.0 on `main`
uses Rust and GPUI. Follow [the Rust guide](docs/RUST.md#commands) to build and test it. The .NET 10
and Avalonia 12 instructions below cover the C# edition preserved on `c_sharp/main`.
The app is built around Git worktrees. The title bar holds **repository → worktree → branch**
selectors. It drives the user's installed Git (2.36 or later) and reads some data in-process with libgit2 where that is
provably identical to Git.
Licence: GPL-3.0-or-later (0.34.3 and earlier: Apache-2.0). R32 is the earlier Windows-only WPF release, kept in `src/SimpleGit.R32` as a reference.

## Repository map

| Path | What it is |
| --- | --- |
| `crates/` | The Rust/GPUI edition (`sgd_core`, `sgd_model`, `sgd_workspace`, `sgd_app`, `sgd_trace`, `sgd_selfcheck_macros`). See `docs/RUST.md` and `.github/workflows/rust.yml`. |
| `src/SimpleGit.Core` | Git access: process runner, reads, writes, caches. No UI. Public API is `GitRepository` (partial class, one file per topic: `GitRepository.Stash.cs`, `.SyncCommits.cs`, …). |
| `src/SimpleGit.Workspace` | UI-free application layer: view models, workflows (`Workflow/`), commands (`Commands/`), dialogs (`Dialogs/`), the operation tracker (`Operations/`), settings (`Settings/`), formatting (`Formatting/`) and platform interfaces (`Platform/`). |
| `src/SimpleGit.Desktop` | Avalonia app: views (`Views/*.axaml`), controls (`Controls/`, including the drawn diff), theme (`Theme/`), platform implementations (`Platform/`), headless self-checks and screenshot renders (`Shots/`), benchmarks (`Bench/`). |
| `src/SimpleGit.R32` | Frozen WPF reference copy of R32. Windows-only. Do not add features or rename anything in it. |
| `tests/SimpleGit.Core.Tests` | xUnit v3 tests against real Git in disposable repositories (`Sandbox.cs`). **Not in `SimpleGit.sln`.** |
| `tests/SimpleGit.Core.Tests.Throttle` | Helper program that slows a Git transport stream for Core.Tests' fetch and push tests. |
| `tests/SimpleGit.Workspace.Tests` | xUnit v3 tests of view models and workflows, many against real Git (`TestGitConfig.cs`, `*Harness.cs`). |
| `tests/SimpleGit.IntegrationTests` | A console program (not a test project) with end-to-end Git checks. |
| `tools/` | Benchmarks and QA drivers (`tools/README.md`); `tools/demo/new-demo-repository.sh` makes the README screenshot repository. |
| `design/` | `palette.json` (colors) → `generate_palette.py`; `check_contrast.py`; `generate_icons.py` (Lucide); `icon/` (app icon masters); `lab/` (a small Avalonia mock app: `dotnet run --project design/lab -c Release -- design/lab/shots`). |
| `packaging/` | `build.ps1` (all packages and installers), `installers/<os>.ps1`, per-OS files (`windows/msix/`: the Microsoft Store package), Docker images, package tests, smoke tests. |
| `.github/` | Workflows (`ci.yml`, `release-smoke.yml`; see "Continuous integration") and the issue forms. |
| `docs/` | `ARCHITECTURE.md` (rules), `DESIGN.md` (UI spec), `INSTALL.md`, `PACKAGING.md`, `AUTH-DESIGN.md`, `PARITY.md` (R32 behavior), `perf/` and `qa/` (historical records). |

Before adding something, search for it. For example, the row view models in `Workspace/Workflow`
(`FileItem` and `CommitItem` in `Items.cs`, `StashItem` in `StashWorkflow.cs`) already carry `Tooltip` and
`AccessibleName`. Commit and stash rows also carry `RelativeDate` and `AbsoluteDate`, formatted by
`Workspace/Formatting/RelativeTimeFormatter`. `Controls/RelativeTime` shows a relative date with the absolute date as
its tooltip.

## Build, run, test

You need the .NET 10 SDK (pinned in `global.json`) and Git 2.36+. Commands are run from the repository root.

```sh
# Windows: the whole solution (includes the Windows-only R32 project)
dotnet build SimpleGit.sln -c Release
# Linux/macOS: build the app project; SimpleGit.sln includes R32, which needs Windows
dotnet build src/SimpleGit.Desktop -c Release

# Run the app on a checkout (isolate it first: see "Keep the user's data out of it")
dotnet run --project src/SimpleGit.Desktop -c Release -- path/to/checkout

# Tests: run BOTH projects. `dotnet test SimpleGit.sln` does not run Core.Tests (not in the solution).
dotnet test tests/SimpleGit.Core.Tests -c Release
dotnet test tests/SimpleGit.Workspace.Tests -c Release
# One class or test
dotnet test tests/SimpleGit.Workspace.Tests -c Release --filter "FullyQualifiedName~StashGitTests"
```

- **Warnings:** the Windows solution build reports 63 warnings today: 52 xUnit analyzer warnings in Workspace.Tests,
  9 `CS0618` for `Bitmap.Save` in `Shots/`, one `CS0109` and one `CS8604`. Core.Tests' warnings appear only in its own
  build during `dotnet test`. Build once before you change anything, save the sorted warning lines, compare them
  after your change, and add none.
- **Durations:** on an idle machine a test suite takes several minutes. On a loaded machine expect 30-45 minutes per
  suite and about 25 minutes for the `changes` self-check area. Start long runs in the background, and don't overlap them with
  each other or with self-checks. Run focused test classes while you work and the full suites before you finish.
- **Parallel builds:** after a build, start headless modes with `dotnet run --no-build …`. A `dotnet run` that builds
  while `dotnet test` builds the same projects can fail on locked files.

## Headless self-checks and screenshots

The desktop app has modes that render the real window off-screen, drive it on throwaway fixture repositories, and exit
with 0 (pass) or non-zero (fail). They never show a window. Use them for every UI or workflow change.

```sh
# after `dotnet build …` (or drop --no-build to build first)
dotnet run --project src/SimpleGit.Desktop -c Release --no-build -- --selfcheck --area changes
dotnet run --project src/SimpleGit.Desktop -c Release --no-build -- --selfcheck --area all
dotnet run --project src/SimpleGit.Desktop -c Release --no-build -- --shots artifacts/shots --area changes
```

**The Rust edition** (`crates/`, on `main`) has the same two modes in its own binary, `simple-git-desktop
--selfcheck --area <name>` and `--shots <dir> --area <name>`, with the same exit-code rule. Its self-checks are the view
tests themselves (`#[sgd_selfcheck_macros::view_test]`) run on GPUI's test platform, its renders are windows that are never
shown; see `docs/RUST.md`, "Headless self-checks and renders". The rest of this section describes the C# app.

Which area covers what:

| Feature | Self-check | Screenshots |
| --- | --- | --- |
| Keyboard shortcuts, F5/F6 pane focus, worktree flyout keyboard, dialog focus, Cancel, error persistence | `--selfcheck --area shell` | `--shots <dir> --area shell` (main views also at 2.0; includes the stash and sync renders) |
| Title bar, selectors, worktrees and the lock dialog, branches, sync and its commits card, switching with changes | `header` | `header`, `sync` |
| Changes lists, conflicts, composer and its identity picker, Commit button, stash row, stash list and detail | `changes` (stash: `StashSelfCheck.Changes`) | `changes`, `stash`, `sync` (Commit button) |
| History, squash, undo | `history` | `history` |
| History of another branch, cherry-pick, its banner, the conflict tools and the success notice's Show | `history` (alone: `cherrypick`) | `cherrypick` |
| Settings, identities, repository settings | `settings` | `settings` |
| "Speed up Git": the Clone checkbox, status-row notice buttons and the one-time offer; the Repository settings checkbox | `header`, `settings` (`SpeedUpCheck`) | `speedup` |
| Settings' About group: Copy diagnostics, "Check for updates" and the update notice (a fake HTTP client, no network) | `settings` (`UpdatesCheck`) | `settings` (`UpdatesShots`) |
| Submodules: their Changes rows (stage button, Stage all, keyboard), a submodule's detail, the Submodules row and list, the Git processes of a refresh and F5, Initialize, Open and Back (title, status row, repository flyout), Pull latest, Stage the new pointer, Check out recorded, Update all, Sync URL, Add and Remove submodule | `submodules` (`SubmoduleShots.Check`; "changed inside" timing stays in `changes`) | `submodules` |

- `--selfcheck --area all` runs every area in child processes (`submodules` included). There is no `--selfcheck --area stash`, `sync` or `speedup`;
  `--selfcheck --area cherrypick` runs only the cherry-pick checks, which `history` runs too.
- Without `--repo`, `shell` and `changes` run `Shots/New-ChangesFixture.ps1` from the app's base folder (next to the
  executable; in the macOS bundle that is `Contents/Resources/app`, see "Releases"); where that folder is read-only (the Microsoft Store package), set `SIMPLE_GIT_DESKTOP_FIXTURE_SCRIPT` to the script's full path.
  Every self-check prints `Package identity: <name or none>` first.
- `--repo <path>`: `shell` reads an existing checkout with linked worktrees; `changes` writes, so it accepts only a
  checkout made by `Shots/New-ChangesFixture.ps1`. Runs with `--repo` use your Git configuration: set
  `GIT_CONFIG_GLOBAL` and `GIT_CONFIG_NOSYSTEM=1` for them.
- `--large <checkout>` adds History checks against a large read-only checkout you supply.
- Area renders are 1.0 and 1.5 at 1270×810 and 1040×608 (`sync` also crops the title bar). Only `shell`'s main views
  also render at 2.0. To check 200 % for another surface, add 2.0 to that file's `Scales` while you check it.
- **Windows: the executable is a GUI-subsystem program.** PowerShell's `&` returns immediately, without waiting and
  without an exit code. Use `dotnet run …`, which waits, or
  `(Start-Process src/SimpleGit.Desktop/bin/Release/net10.0/SimpleGit.Desktop.exe -ArgumentList '--selfcheck','--area','shell' -Wait -PassThru -NoNewWindow).ExitCode`.
  Packaged builds name the executable `SimpleGitDesktop`.
- **A failing check:** checks that measure time, and checks that wait for Git, can fail when the machine is busy. Run
  self-checks with nothing else heavy running. If a check fails, rerun the area once with the machine quiet. If it fails
  again, run the same area on an unchanged copy of HEAD before calling it a real failure, and report flaky checks
  separately.
- New UI needs new self-check steps and shot states. Self-check code is in `Shots/*SelfCheck.cs` and `*Check.cs`,
  renders are in `*Shots.cs`, and areas are wired in `AreaRunner.cs`. Look at the renders yourself.
- **Writing a self-check:** a fixture that writes with Git right after the app wrote must first call
  `AppIdle.Wait(window, checkout)`.
- **Shortcuts in a self-check:** app shortcuts are "Primary" gestures, Cmd on macOS and Ctrl elsewhere, and so is the
  commit message's Ctrl+Enter. Press them with `SelfCheckKeys.Primary` and expect tooltip text from
  `SelfCheckKeys.Text("Primary+1")` ("Ctrl+1" or "⌘1"). Avalonia's own list and diff keys (select all, Ctrl+click,
  the diff's Ctrl+Home) stay `RawInputModifiers.Control`. Pressing Ctrl on macOS made every shortcut miss, and the
  checks after it failed or crashed.
- **Timed checks:** dialogs must be visible within 150 ms of their command and before the read behind them finishes
  (300 ms on macOS: GitHub's 3-core Mac runner starts processes slowly). The read is slowed by `Shots/SlowGit.cs`:
  the app's own executable on Windows, a temporary shell script on macOS and Linux (starting a .NET process per Git
  command starved the UI thread on the Mac runner).
- **Rendering a tooltip or popup:** the headless pointer starts at 0,0, so `ToolTip.SetIsOpen` alone draws the tooltip
  over the title bar. Set `ToolTip.SetPlacement(control, PlacementMode.BottomEdgeAlignedLeft)` for the shot, and clear
  it afterwards. If you move the pointer with `window.MouseMove`, move it away again, or later renders show hover
  states. Tooltips have a maximum width, so check long lines in the render.
- Tests and headless modes leave `simplegit-*` folders (some hold small fixture repositories) in the temporary folder. Delete the ones your own runs created when you are done.

## Keep the user's data out of it

- The tests and the headless modes already use temporary settings and a private Git configuration, except runs with `--repo` (see above).
- Running the real app on a checkout (`dotnet run … -- <checkout>`) is different. Set:
  - `SIMPLE_GIT_DESKTOP_SETTINGS_PATH` to an **absolute** path of a file in a temporary folder (a relative path is
    ignored and the real settings are used);
  - `GIT_CONFIG_GLOBAL` to a temporary file;
  - `GIT_CONFIG_NOSYSTEM=1`.
- `SIMPLE_GIT_DESKTOP_SETTINGS_PATH` also moves the Git-locations cache (`git-locations-v1.json`) next to that settings
  file. Without it, which includes the tests and the headless modes, the cache is `SimpleGitDesktop/git-locations-v1.json`
  under the local application-data folder (`%LOCALAPPDATA%` on Windows, `~/.local/share` on Linux).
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
- Nothing blocks the UI thread. Git, disk, diffing and tokenizing run on workers; results return through the dispatcher.
- The latest request wins: views carry a generation and a cancellation source; stale results are dropped.
- Caches are bounded (entries and bytes) and keyed by their inputs.
- Writes go through the operation tracker (see `RunWriteAsync` in `Workspace/Header/HeaderActions.cs`). After any
  dialog, re-check that the same checkout is open and nothing else is writing (`SameCheckout`, `CanStillWrite`).
- **Dialogs open in the same frame.** Never await a Git read before showing a dialog. Open it with cached data and load
  the rest behind it with `DialogViewModel.LoadBehindAsync`.
- Commands are registered in `Workspace/Commands/*Commands.cs` with a label, a tooltip and, where useful, a gesture.
  Views bind to them with `input:CommandBinder.Command`.
- OS-specific code stays behind interfaces declared in `Workspace/Platform` and implemented in `Desktop/Platform`.
- The Microsoft Store edition never runs the app's own update check, because the Store updates it: skip the check when
  `PackagedApp.IsPackaged` (`Workspace/Platform`) is true.
- The update check (`Workspace/Settings/UpdateCheck.cs`) is the app's only network access other than Git. Its HTTP
  client (`IHttpFetcher`) is handed over only by the desktop app's own start (`App`); tests, self-checks and renders
  never get it and use a fake. Never add a real network call to them.
- Views (`.axaml`) only bind. Logic belongs in Workspace view models, which are tested in Workspace.Tests.

UI and design (details in `docs/DESIGN.md`):
- Keep the compact layout and its simplicity: refine it, don't redesign it. Clipped or overlapping text is a defect to
  fix, not a note.
- Colors come only from theme resources (`{DynamicResource Sg…}`), generated from `design/palette.json` by
  `python design/generate_palette.py`. New color pairs go in `design/contrast-checks.json`. Run
  `python design/check_contrast.py design/palette.json design/contrast-checks.json`, which must report `failures: 0`.
- Icons are vector paths from Lucide, via `design/generate_icons.py`. Every icon button has a tooltip and an accessible
  name. Screen readers get extra detail through `AutomationProperties.HelpText`; `CommandBinder` sets it from the command's description, so set it yourself only on controls without a command.
- Spacing steps are 4/8/12/16 px. Check light and dark, the minimum window (1040 × 608), 150 % and 200 % scaling (see the renders note above), and long names and paths.
- Update `docs/DESIGN.md` when you change how something looks or behaves.

Git behavior:
- A write must leave the repository exactly as the equivalent `git` command would. Test against real Git in disposable
  repositories.
- Git runs with `LC_ALL=C`, so matching Git's English messages is allowed when there is no better signal. Reuse the
  existing classifiers, for example `GitRepository.IsMissingUpstream`.
- **Older Git answers differently.** Git 2.39 (Debian 12, Apple's Command Line Tools on macOS 14 and 15) exits 128
  with a message where newer Git exits 1 quietly, for example `rev-parse --verify --quiet @{upstream}` on a branch
  without an upstream. Every system falls back to the Git command line for what the in-process route cannot read
  exactly, and some reads always use it, so these cases matter everywhere.
  `pwsh packaging/test-linux.ps1 <tar.gz> -Distros debian-12` runs the self-checks against Git 2.39 in a container.
- **Newer Git answers differently too.** CI runners have the newest Git (2.56.1 in December 2026), often newer than a
  development machine. Git 2.56 with `fetch --atomic` prints `From` and the reference lines only after the reference
  transaction, so the fetch's cancellable phase now also ends at `remote: Total` (`ProgressTracker` in
  `Core/GitProgress.cs`); before, a cancellation could kill Git while it held `refs/…/*.lock`.
- Reads have an in-process route and a command route (`GitReadOptions`, `ReadRoute`). A test that should cover the
  command route sets it explicitly (see `SyncCommitsTests`).
- **C# edition:** keep every index write with `git.exe`, so Git's own index extensions (the untracked cache, fsmonitor data) stay intact.
- **Rust edition (native engine):** no index write uses a Git program. Every one goes through `IndexTxn`
  (`crates/sgd_core/src/native_write/index_txn.rs`): it takes `index.lock` with an exclusive create, edits a private copy
  and renames it over `index`, so a competing Git fails cleanly. It reads index versions 2 to 4. It keeps the entry flags,
  the cache tree (`TREE`, invalidated as Git does) and the resolve-undo data (`REUC`). It **drops** `UNTR` (untracked
  cache), `FSMN` (fsmonitor), `EOIE` and `IEOT`: Git rebuilds them at its next index write, and a drop changes no entry
  (worktree remove ignores such a rewrite when it compares the index). It **refuses**, before creating any file, a split
  index (`link`) and a sparse index (`sdir`). Tests against real Git in disposable repositories guard each of these:
  `crates/sgd_core/tests/native_write/index_features.rs` (every extension and version), `index_txn.rs`, `owned_lock.rs`
  and `locks.rs`. A change to what `IndexTxn` keeps or drops needs a case there first.

Tests:
- Never set process-wide environment variables in a test. xUnit runs classes in parallel and they leak. Pass the
  environment to the Git process instead (`Sandbox.RunWith` in Core.Tests). The only process-wide settings are the
  module initializers in `Sandbox.cs` and `TestGitConfig.cs`.
- Waits for work that starts on the thread pool are generous (seconds, returning as soon as the condition holds):
  on a CI runner, parallel test classes can starve the pool for several seconds. Something that must happen at a
  set time, such as releasing a held file, runs on a `Thread` of its own, not in `Task.Run`.
- Core.Tests run with another Git when `SIMPLE_GIT_DESKTOP_TEST_GIT` is its full path. To reproduce CI's newer Git on
  Windows, unpack the portable MinGit of that version into a temporary folder and point the variable at its
  `cmd/git.exe`.

## Names

| Thing | Name |
| --- | --- |
| Product | Simple Git Desktop |
| Code namespaces and projects | `SimpleGit.Core`, `SimpleGit.Workspace`, `SimpleGit.Desktop` |
| Executable | `SimpleGit.Desktop` in a development build; `SimpleGitDesktop` in packages |
| Environment variables | `SIMPLE_GIT_DESKTOP_*` |
| Settings folder | `SimpleGitDesktop` |
| Theme keys, XAML prefix | `Sg…`, `sg:` |

Old names (Git Worktree Client, `GitWorktreeClient`, `git-worktree-client`, `GWC_*`) stay only in a few places. They
are kept in the historical records (`docs/qa/`, `docs/perf/`, `docs/R32-PLAN.md`, `docs/PARITY.md`), in the R32
project and the tools that drive it, and in the one-time settings import. Do not rename them.

## Continuous integration

- `.github/workflows/ci.yml` runs on every push to `main`, every pull request against it, and by hand, on
  `windows-latest`, `ubuntu-24.04` and `macos-15` (Apple silicon): the builds, both test suites and
  `--selfcheck --area all`, with the commands above. The self-checks need no display on any of them. On macOS, `TMPDIR`
  is the runner's temporary folder: the default one is under `/var`, a link to `/private/var`, and Git reports the
  resolved paths. Builds on GitHub Actions map source paths to `/_/` (`Directory.Build.props`).
- GitHub retires runner images. A job cancelled at once with "The configuration '…' is not supported" (macos-14 in
  December 2026) needs a current label in both workflows.
- CI runs the app from a build, not from the packages. Only the release smoke test starts the packaged app: that is
  how the macOS bundle of 0.33.0 and 0.34.0, which did not start at all, reached a release.
- `.github/workflows/release-smoke.yml` tests a published release from its downloaded files on all three systems,
  with `packaging/verify-sums.sh`, `smoke-windows.ps1`, `smoke-linux.sh`, `smoke-macos.sh` and
  `linux/package-test.sh` or, for the Rust edition (1.0.0 and later, told apart by the tag's version), `rust/linux-package-test.sh`
  (see `docs/PACKAGING.md`, "Smoke tests"). It runs when a release or pre-release is published, or by hand:
  `gh workflow run release-smoke.yml -f tag=v1.0.0-rc.1`. How a Rust release is assembled and published:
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
- **Licences:** every package carries `LICENSE`, `NOTICE`, `THIRD-PARTY-NOTICES.md` and the font licences in its `licenses` folder, and the Rust edition's also `THIRD-PARTY-LICENSES.txt` (generated, committed, `python tools/gpui/licences.py check` in CI; see `docs/RUST.md`, "Licences"). A change to `Cargo.lock` regenerates it. A new dependency with a license the audit rejects is not added.
- Release packages need a clean tree with LF line endings. On Windows, `* text=auto` checks text out with CRLF, so set
  `git config core.eol lf` and check the files out again first.
- The version is `<Version>` in `src/SimpleGit.Desktop/SimpleGit.Desktop.csproj`.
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
- **macOS bundle layout:** the .NET launcher resolves the main assembly's symlink, so the app's base folder is
  `Contents/Resources/app`. `packaging/macos/sign-and-zip.sh` keeps Mach-O files in `Contents/MacOS`, the rest in
  `Contents/Resources/app`, and links each way, so either folder has everything. Anything the app looks up next to
  itself (such as `Shots/`) belongs in `Contents/Resources/app`.

## Recent development (December 2026)

- **0.34.0** (2026-12-09, tag on `0dd4d7b`): cherry-pick with `-x`, submodules as sub-repositories, a faster refresh,
  "Speed up Git", the update check and Copy diagnostics, the Microsoft Store package, and CI on all three systems.
  Its macOS downloads, and those of 0.33.0, did not start and were removed from both releases.
- **0.34.1** (2026-12-09, tag on `9436f2f`): fixes the macOS bundle. Published as a pre-release
  first; on GitHub's Mac it starts, is usable after about 1.9 s and passes the self-checks. The smoke test's
  remaining failures were in the test tooling, fixed on `main` afterwards (`80f69e5`): where the fixture script goes
  in the Mac bundle, the cold-launch bench creating an input injector macOS lacks, and the Mac dialog budget.
- **0.34.2** (2026-12-09, tag on `7cd826f`): the brand kit's split-and-merge icon everywhere (`design/icon/README.md`
  says how each file is made), and selector rows that keep their height when their actions appear. The first
  release whose smoke test passed on all three systems, the Mac start included.
- **0.34.3** (published 2026-12-10, tag on `136b4bd`, the latest release): the app icon across the title and status rows opens the GitHub page
  (`workspace.openProjectPage`; hidden on macOS, where the traffic lights take that corner), and the folder and
  terminal buttons moved to the end of the sidebar column. The status row is two parts at the sidebar seam: the
  path, a notice and those buttons on the left; busy and errors on the right, over the comparison. Also fixes F5
  jumping to the top of a large diff on a busy machine (`DiffView.TryRestore` waits for enough rows).
- **Microsoft Store:** Microsoft approved the app (product 9P031ZHR6D4R); it is listed at
  https://apps.microsoft.com/detail/9P031ZHR6D4R since December 2026, and the README's download section links it.
  Each new submission needs a higher version than the last one submitted (0.34.3's MSIX is built for the next).
- **CI flakiness:** timing-sensitive tests and checks have each failed once on GitHub's runners and were made
  robust as found (`SettingsStoreTests`, `SyncCardTimingTests`, the Changes F5 viewport check, the header dialog
  budget). Expect more of the same kind; fix them the same way (see "Tests"). But read the failure's numbers before
  calling it timing: the F5 viewport check failed again after a longer wait, and was a real race in the product
  (offset 300, then 0 for good), now reproduced deterministically by the Changes self-check.
- **Open (macOS):** in 0.34.3's release smoke test the Changes self-check once found the file context menu not
  open 10 s after a headless right-click on a selected row (selection and label right, the menu's items never
  bound); the rerun passed, as did CI's Mac job on the same commit. Not yet understood; if it recurs, start from
  `RightClick` in `ChangesSelfCheck` and the list's `ContextFlyout` opening on macOS.
- **Memory:** 0.34.1 on Windows uses about 300 MB private memory (GitHub Desktop 3.7.1: about 270 MB over four
  processes). Reduce it only where that costs no speed: measure the start, the first History row, opening a diff,
  a refresh and dialog openings before and after, on a generated fixture, and drop changes that slow them.
- **Next (0.35 candidates):** the memory work above; a CI job that builds the macOS package and starts it on the Mac
  runner; repeating the suites on CI to flush out timing-sensitive tests; Compare two commits; winget, Homebrew and
  AUR. Code signing waits until SignPath accepts the project.

## Commits and pull requests

- One topic per commit or pull request. Subjects are short and present tense, and say what changes for the user,
  usually with the area first: `History: a cancelled read clears the commit details`.
- User-visible changes go under `## Unreleased` at the top of `CHANGELOG.md`, in `### Added`, `### Changed` and
  `### Fixed`. Create the section if it is missing.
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

1. No build errors, and no new warnings in the solution build or in the Core.Tests build that `dotnet test` runs.
2. The focused tests pass, then both full suites (`Core.Tests` and `Workspace.Tests`).
3. For UI or workflow changes: the self-check areas that cover the feature pass (see the area table), and you looked at
   the `--shots` renders in light and dark.
4. `docs/DESIGN.md`, `docs/ARCHITECTURE.md`, `CHANGELOG.md` and this file are updated where the change affects them.
5. Nothing private was added, and only disposable repositories and temporary settings were used.
