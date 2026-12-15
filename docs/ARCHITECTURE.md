# Architecture decision

## Decision

The portable client is an Avalonia 12 frontend over two UI-free libraries. The WPF client stays in the repository as the Windows reference and R32 stays packaged for comparison.

| Project | Role | UI framework |
| --- | --- | --- |
| `SimpleGit.Core` | Git reads and writes: in-process reads through libgit2 where they are provably identical to Git, the Git command line everywhere else | none |
| `SimpleGit.Workspace` | Workflows, view state, cancellation, caches, the comparison model, syntax tokenizing, settings, the operation tracker, the command registry, and the interfaces for OS-specific services | none |
| `SimpleGit.Desktop` | Avalonia views, the custom-drawn comparison control, the theme, and the OS adapters in `Platform/` | Avalonia 12.2 |
| `SimpleGit.R32` | The WPF client as shipped in R32 | WPF, Windows only |

## Why Avalonia

The prototype opened a worktree, showed History, and rendered and scrolled a 58,000-line split comparison before the decision was made. It was then run against R32 in ten interleaved rounds per scenario on the same machine under the same load. [Prototype measurements](perf/PROTOTYPE-AVALONIA.md) · [R32 baseline](perf/BASELINE-R32.md)

| Paired medians on `reference-repo` (ms) | R32 | Prototype | Rounds the prototype was faster |
| --- | ---: | ---: | ---: |
| Tab switch into History, first response | 38.8 | 20.4 | 10 of 10 |
| First commit row | 102.6 | 76.0 | 8 of 10 |
| History diff | 246.0 | 182.6 | 8 of 10 |
| Back to an unchanged Changes diff | 22.3 | 9.0 | 10 of 10 |
| Return to an unchanged History view | 17.6 | 7.2 | 10 of 10 |
| Usable window from launch | 1,564 | 1,592 | 5 of 10 |
| First diff at startup | 1,556 | 1,676 | 3 of 10 |
| First diff after selecting a file in a commit | 44.2 | 68.4 | 1 of 10 |

The prototype uses more memory than R32 (235 MB against 127 MB working set once usable). One project builds for Windows x64, macOS Apple Silicon and Linux x64.

## Result

The finished client was measured the same way as the packaged build that ships (self-contained, ReadyToRun composite), in interleaved pairs against R32, with other jobs keeping 12–94 % of the processors busy. Times are taken at the UI-thread commit of the frame, the point R32's probe can observe. [Final measurements](perf/FINAL.md)

| Median / p95 on `reference-repo` unless noted (ms) | Target (p95) | R32 | New client | Rounds faster |
| --- | ---: | ---: | ---: | ---: |
| Tab switch into History, first entry | 50 | 30.4 / 40.1 | 11.1 / 17.0 | 20 of 20 |
| Cancel acknowledged during a search of 1,000,000 commits | 50 | 3.9 / 20.6 | 8.8 / 15.5 | 5 of 20 |
| Return to an unchanged History view | 100 | 19.6 / 24.4 | 6.0 / 8.5 | 20 of 20 |
| First History row | 300 | 163 / 286 | 33.0 / 102 | 20 of 20 |
| Small History diff | 500 | 375 / 591 | 131 / 301 | 20 of 20 |
| Refresh of an unchanged checkout with a diff open | 350 | 510 / 908 | 36.6 / 125 | 20 of 20 |
| Usable window from launch | 2,000 | 800 / 1,305 | 651 / 1,025 | 16 of 20 |
| First small diff from launch | 3,000 | 886 / 1,303 | 533 / 900 | 19 of 20 |
| Scroll step in a 60,005-line diff (scale fixture) | 50 | 16.7 / 31.9 | 1.3 / 2.1 | 10 of 10 |

The cost is memory: 276 MB working set once usable against R32's 126 MB, and up to 433 MB with the largest diff open. About 40 MB of that is the managed heap; the rest is the graphics device, Skia and native libraries. Every cache is bounded.

## Rules the code follows

The .NET design below records the 0.34.3 implementation. The [Rust edition](RUST.md) implements these rules in
`sgd_core`, `sgd_model`, `sgd_workspace` and `sgd_app`. Git remains the only index writer. On a cancelled
submodule add, cleanup may remove a previously absent directory only if an atomic empty-directory removal succeeds.
A cancelled clone cleans only its private transfer directory. Neither operation empties a user-selected folder.

- **Nothing blocks the UI thread.** Git, disk, diffing and tokenizing run on worker threads. Results come back through one dispatcher interface.
- **The latest request wins.** Each view owns a generation counter and a cancellation source. A result is applied only if its generation is still current, so switching views, files or repositories never shows a stale result.
- **Immutable results are cached and bounded.** Commit comparisons are keyed by object IDs and options. History pages are keyed by the tip commit. Both live in LRU caches with entry and byte limits.
- **Worktree results are keyed by their inputs.** An uncommitted comparison is keyed by the index stamp, the file's size and modification time, and HEAD. When any of them changes the entry no longer matches.
- **The comparison is drawn, not composed from controls.** One control draws only the visible rows of both panes from a shared scroll position. Plain text appears first and is recolored when tokens arrive.
- **Reads pick the faster correct route for the repository.** In-process reads avoid process starts, which cost 0.3–3 s each on a busy Windows machine with real-time scanning. Status stays with Git on large repositories: Git's status on 100,000 paths took about 0.5 s against about 7 s in-process, only Git uses fsmonitor and the untracked cache, and Git stays the only writer of the index. The small reads a refresh makes are in-process or cached behind file stamps: HEAD and the upstream (the sync tips), branches with their upstreams, worktrees, remotes, the stash list (from the stash reflog), and the configured author (kept while the configuration files and HEAD are unchanged). Each has a Git command fallback for what the in-process route cannot read exactly (reftable, replace references and grafts, include files for the inventory, environment variables that change what Git reads), and equivalence tests against Git on both routes. Long-lived Git helper processes remove process-start cost from repeated reads.
- **A refresh reads only what can have changed.** The workspace status runs `git -c status.showUntrackedFiles=all status --porcelain=v2 --branch --untracked-files=all --ignore-submodules=dirty -z`: a submodule whose recorded commit moved is still listed, but Git no longer runs a status inside every submodule. Whether a submodule has modified or untracked files inside, and how many, is read afterwards in the background, one `git status` per submodule and at most two at a time, kept while the submodule's index, HEAD and references and the file watcher show no change, and read again by F5; the Changes row then says "2 changed inside". The submodule list itself (every gitlink with its recorded commit, initialized or not, and each checkout's HEAD and branch) comes from the index and the submodules' files, without a Git process. Everything else about a submodule runs Git only on demand: the commits between the recorded and the checked-out commit when its detail shows, the distances ("moved +3") and `.gitmodules` when the Submodules list is open. They are cached by their inputs (the two commit IDs, the file's stamp); F5 forgets what can change while the IDs stay (whether a remote has the commit, commits on no branch). A configuration with submodule ignore rules gets Git's own recursive status instead. Returning to the window (Alt+Tab) starts no Git process when the file watcher (the working tree and the Git directories, without `objects/`) saw no event, lost none, the app wrote nothing, and the repository and stash stamps are the ones the last status read started from; F5 always reads.
- **Reads take no optional locks.** Core runs reads with `GIT_OPTIONAL_LOCKS=0`. A status that takes the optional index lock holds it for its whole scan, so a commit or stage started meanwhile in a terminal or in the app fails, and a status the app cancels (a newer refresh, another checkout) would leave the lock file behind. So the refresh status never writes the refreshed index back and never stores the untracked cache or the fsmonitor token; Git commands that write the index store them.
- **Submodule writes lock the superproject.** Initialize, check out the recorded or the latest commit, add, remove and sync the URL run `git submodule …` (and `git rm`) in the superproject under its write lock, with fetch rules for Cancel where data moves. An open submodule is an ordinary checkout (`RepositoryLocation` of its working tree, its Git directory under the superproject's `.git/modules`); the session carries a `SuperprojectLink`, found from files (the nearest folder above with a `.git`, whose `.gitmodules` and index name the path), for the title and the way back. A submodule is never added to the repository registry.
- **Writes finish.** Network phases can be cancelled. A local write that has started runs to completion while the status row shows that it is finishing. A cherry-pick of several commits is one `git cherry-pick` run for the same reason: stopping it between commits would mean stopping Git mid-sequence.
- **Operations in progress are read from Git's state files.** A stopped cherry-pick (`CHERRY_PICK_HEAD`, `sequencer/todo`, `head` and `opts`) is read by Core into `CherryPickState`, so the banner appears after a restart and for a run started in a terminal; outcomes are decided from these files rather than from Git's messages, which older Git words differently.
- **The Rust edition's app never looks for or starts a Git program (nogit boundary).** Its `Git` is `Git::native`: libgit2 and our own code. `GitProcess::start` is the one choke point every command-line read and write goes through; with no executable it records the attempt (`Git::cli_attempts`, `Git::cli_attempts_total`) and returns `Unsupported { operation, requirement }` before touching the file system, so what the built-in engine cannot do yet is a named error, never a guessed answer and never "Git was not found". A read that has an in-process route and a command route (status, History pages and message search, the files of a commit, a patch and a file's text for colouring, the branches/worktrees/remotes inventory, the stash list, HEAD and its upstream, a commit range, Speed up Git) returns `Unsupported` with the reason its in-process answer declined and never goes on to the command route, so no attempt is recorded (`tests/native_no_command_route.rs` asserts each). A read that has no in-process route yet (the branch, worktree and remote lists on their own, submodule and stash details, every write) reaches the choke point: it is refused there and recorded, and the error names the operation. A race with another Git program (the index changed while it was read) is retried and then reported as `Busy` ("try again"), never as `Unsupported`; a held `index.lock` does not stop a read, as it does not stop Git's own status. The test and tooling constructors (`Git::find`, `with_executable`, `with_environment`, `GitProcess::new`, `existing_executables`, a `Command` with a Git path) are found by a source scan, `crates/sgd_core/tests/no_git_lookup.rs`, which fails for a call in production code outside the listed constructors; `#[cfg(test)]` modules and `sgd_app/src/selfcheck/` are exempt. Today the self-checks and renders over a fixture checkout, and the packaged `--selfcheck`, still use a command Git as test tooling (they open fixture repositories that Git builds); only the Welcome and Settings-without-a-checkout scenes run on the built-in engine. Configuration (system, global, XDG, local, worktree, includes) is read from a `ConfigContext` built from the environment, not from `git var` or a Git installation; libgit2's search paths are process-wide, so one process has one context: the built-in engine owns them (a built-in context replaces the paths a command Git's alignment set, and the alignment never displaces them, so mixing both in one test binary never fails a built-in open, and the command route then asks Git itself), which is why a test that names other configuration files is a test binary of its own. `GIT_CONFIG_GLOBAL` redirects the global file only: `$XDG_CONFIG_HOME/git/ignore` and `attributes` still apply, and an `$XDG_CONFIG_HOME/git/config` that Git ignores under it is named as a reason to decline rather than read. A configuration with `includeIf "hasconfig:…"` (which libgit2 1.9.7 does not follow) declines with its reason. `Git::find`, `with_executable` and `with_environment` stay for tests and fixtures only (see the source scan above). The app creates one built-in engine and hands the same instance to the startup read, the workspace controller and the session, so caches and the refused-command record are not split.
- **OS-specific code stays in `Desktop/Platform`.** Git discovery, credentials and SSH agents, file watching, clipboard, opening folders and terminals, theme, and window controls each sit behind a small interface declared in Workspace. Two read-only facts about the running process are plain statics in `Workspace/Platform` instead: `OsInfo.Current` (the OS family) and `PackagedApp.IsPackaged` (running as the Microsoft Store package, which the Store updates, so the app's own update check stays off there).
- **The update check is the app's only network access other than Git.** Git's own traffic (clone, fetch, pull, push, sign-in) is Git's. The update check (`Workspace/Settings/UpdateCheck.cs`) makes one HTTPS GET of `https://api.github.com/repos/vladimirmoushkov/simple-git-desktop/releases/latest` through `IHttpFetcher`, declared in `Workspace/Platform` and implemented by `Desktop/Platform/HttpFetcher.cs`: HTTPS only, no cookies, no credentials, at most 1 MB, and no headers but `User-Agent: SimpleGitDesktop/<version>` and `Accept`. Only the desktop app's own start (`App`) hands the client to the shell, so tests, self-checks, renders and benchmarks never reach the network and use a fake. It does not run in the Microsoft Store edition or with the setting off, waits until the first checkout's reads are done, asks at most once in 24 hours (the time is kept in settings, whatever the answer), gives up after 10 seconds, and fails silently.

## What was rejected

- **Keeping WPF and adding a second frontend later.** It would keep two interaction layers in step, and R32's code-behind holds the workflows that have to move anyway.
- **A text editor control for the comparison.** R32 spends its first History entry and its large diffs in editor layout and render passes. A purpose-built drawing surface renders only what is visible and keeps both panes on one scroll model.
- **In-process Git reads everywhere.** They are slower than Git on large repositories and need guards for every configuration that could change the result.
