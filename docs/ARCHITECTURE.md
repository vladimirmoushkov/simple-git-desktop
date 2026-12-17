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
`sgd_core`, `sgd_model`, `sgd_workspace` and `sgd_app`. In the C# edition Git is the only index writer; in the Rust
edition's native engine every index write goes through `IndexTxn` (see "The native engine" below). On a cancelled
submodule add, cleanup may remove a previously absent directory only if an atomic empty-directory removal succeeds.
A cancelled clone cleans only its private transfer directory. Neither operation empties a user-selected folder.

- **Nothing blocks the UI thread.** Git, disk, diffing and tokenizing run on worker threads. Results come back through one dispatcher interface.
- **The latest request wins.** Each view owns a generation counter and a cancellation source. A result is applied only if its generation is still current, so switching views, files or repositories never shows a stale result.
- **Immutable results are cached and bounded.** Commit comparisons are keyed by object IDs and options. History pages are keyed by the tip commit. Both live in LRU caches with entry and byte limits.
- **Worktree results are keyed by their inputs.** An uncommitted comparison is keyed by the index stamp, the file's size and modification time, and HEAD. When any of them changes the entry no longer matches.
- **The comparison is drawn, not composed from controls.** One control draws only the visible rows of both panes from a shared scroll position. Plain text appears first and is recolored when tokens arrive.
- **Reads are in-process.** The app starts no Git program (see the nogit boundary below), so the status, History, the files of a commit, the branch, worktree, remote and stash lists, HEAD and its upstream are read with libgit2 and the app's own code (the index parser, `native_renames` for Git's rename pairing, `native_attributes` for attribute rules matched per path). A read the built-in engine cannot answer exactly is refused with its reason; a refusal covers the smallest thing it concerns: a file (`RepositoryStatus::unread`: an intent-to-add entry, a file a filter converts, a name that is not text), or the whole status (`RepositoryStatus::refused`: a replace ref, a sparse or split index), in which case the checkout still opens, History and the branches work, and Changes shows the reason. One status scan per checkout runs at a time with at most one waiting, and a scan a newer request supersedes stops early. The small reads a refresh makes are in-process or cached behind file stamps (HEAD and the upstream, branches with their upstreams, worktrees, remotes, the stash list from the stash reflog, the configured author).
- **A refresh reads only what can have changed.** The workspace status is read in-process and equals `git status --porcelain=v2 --branch --untracked-files=all`: a submodule whose recorded commit moved is listed, and what changed inside each submodule is read in the background, one status per submodule and at most two at a time, kept while the submodule's index, HEAD and references and the file watcher show no change, and read again by F5; the Changes row then says "2 changed inside". The submodule list itself (every gitlink with its recorded commit, initialized or not, and each checkout's HEAD and branch) comes from the index and the submodules' files, without a Git process. Everything else about a submodule runs Git only on demand: the commits between the recorded and the checked-out commit when its detail shows, the distances ("moved +3") and `.gitmodules` when the Submodules list is open. They are cached by their inputs (the two commit IDs, the file's stamp); F5 forgets what can change while the IDs stay (whether a remote has the commit, commits on no branch). A configuration with submodule ignore rules gets Git's own recursive status instead. Returning to the window (Alt+Tab) starts no Git process when the file watcher (the working tree and the Git directories, without `objects/`) saw no event, lost none, the app wrote nothing, and the repository and stash stamps are the ones the last status read started from; F5 always reads.
- **The built-in status judges a file as Git judges it, or names it unread.** Ignore rules come from the app's own reader (`native_ignore`: every `.gitignore` level, `info/exclude`, `core.excludesFile`, the XDG file, negations and the "a folder that is excluded cannot be re-included" rule, one walk of the folders shared with the stale-file check), not from libgit2, whose answer differs for negations and omitted files; `Git::paths_ignored` answers "is this path ignored" from it, or says it cannot tell. A tracked file whose recorded size, change time, modification time (and on Unix inode and owner) no longer fit its index entry, or that is "racy" against the index file's time, is compared as `git status` compares it, with the stat data the walk already reads: another size is modified without reading the file; any other difference reads the file, converts it with the shared converter (`native_convert`: `text`, `eol`, `crlf`, `ident`, `core.autocrlf`) and hashes it against the entry's blob. A filter without a command is ignored as Git ignores it; a filter that does convert, a `working-tree-encoding` or an attribute source that cannot be read names the file as unread. Unread never counts as clean where something is deleted or overwritten afterwards: removing a submodule, deleting a worktree and "No changes to stash" all say that files could not be read (`unknown_state` in the workspace controller) and the submodule's count of changes inside counts them.
- **Reads take no optional locks.** Core runs reads with `GIT_OPTIONAL_LOCKS=0`. A status that takes the optional index lock holds it for its whole scan, so a commit or stage started meanwhile in a terminal or in the app fails, and a status the app cancels (a newer refresh, another checkout) would leave the lock file behind. So the refresh status never writes the refreshed index back and never stores the untracked cache or the fsmonitor token; Git commands that write the index store them.
- **Submodule writes lock the superproject.** Initialize, check out the recorded or the latest commit, add, remove and sync the URL run `git submodule …` (and `git rm`) in the superproject under its write lock, with fetch rules for Cancel where data moves. An open submodule is an ordinary checkout (`RepositoryLocation` of its working tree, its Git directory under the superproject's `.git/modules`); the session carries a `SuperprojectLink`, found from files (the nearest folder above with a `.git`, whose `.gitmodules` and index name the path), for the title and the way back. A submodule is never added to the repository registry.
- **Writes finish.** Network phases can be cancelled. A local write that has started runs to completion while the status row shows that it is finishing. A cherry-pick of several commits is one `git cherry-pick` run for the same reason: stopping it between commits would mean stopping Git mid-sequence.
- **Local writes of the nogit boundary reproduce Git's files, with one stated difference.** `save_remote` (remote add and set-url) edits the repository's `config` text the way Git writes it (an entry on its section's header line is rewritten on a line of its own; a file it cannot edit byte-exactly is refused by name), `drop_stash` rewrites `refs/stash` and its reflog (compared byte for byte but for times, after every drop of every position), and `add_worktree`, `lock_worktree`, `unlock_worktree` and `move_worktree` leave the same administrative folder (`gitdir`, `commondir`, `HEAD`, `ORIG_HEAD`, `index` with Git's cache-tree order, `logs/HEAD`, an empty `refs`) and files as `git worktree`, compared in full against Git in disposable repositories. **A failed "add worktree" also removes the branch it created.** Git leaves that branch behind when the folder is refused (or the checkout fails), which strands a branch the person never asked to keep; the app undoes every step of the call, branch and branch settings included. This is a deliberate difference from Git. A folder called `@`, which Git half-creates and then fails on, is refused before anything is made.
- **Operations in progress are read from Git's state files.** A stopped cherry-pick (`CHERRY_PICK_HEAD`, `sequencer/todo`, `head` and `opts`) is read by Core into `CherryPickState`, so the banner appears after a restart and for a run started in a terminal; outcomes are decided from these files rather than from Git's messages, which older Git words differently.
- **The Rust edition's app never looks for or starts a Git program (nogit boundary).** Its `Git` is `Git::native`: libgit2 and our own code. `GitProcess::start` is the one choke point every command-line read and write goes through; with no executable it records the attempt (`Git::cli_attempts`, `Git::cli_attempts_total`) and returns `Unsupported { operation, requirement }` before touching the file system, so what the app cannot do yet is a named error ("Simple Git Desktop can't read the status yet: …", `operation` being a phrase that follows "can't" and `requirement` a short plain reason that never suggests installing Git), never a guessed answer and never "Git was not found". A read that has an in-process route and a command route (status, History pages and message search, the files of a commit, a patch and a file's text for colouring, the branches/worktrees/remotes inventory, the stash list, HEAD and its upstream, a commit range, Speed up Git) returns `Unsupported` with the reason its in-process answer declined and never goes on to the command route, so no attempt is recorded (`tests/native_no_command_route.rs` has one case for each of these reads and asserts the `Unsupported` reason and the empty attempt list; it lists the reads known today, so a read added later needs its own case, and it does not prove that no read is missing). A read that has no in-process route yet (the branch, worktree and remote lists on their own, submodule and stash details, every write) reaches the choke point: it is refused there and recorded, and the error names the operation. A race with another Git program (the index changed while it was read) is retried and then reported as `Busy` ("try again"), never as `Unsupported`; an open that meets `Busy` is read once more after a short pause (`retry_when_busy` in the workspace controller) and, if the checkout is still busy, fails with that message so the user can open it again; a held `index.lock` does not stop a read, as it does not stop Git's own status. The test and tooling constructors (`Git::find`, `with_executable`, `with_environment`, `GitProcess::new`, `existing_executables`, a `Command` with a Git path) are found by a source scan, `crates/sgd_core/tests/no_git_lookup.rs`, which fails for a call in production code outside the listed constructors (`Git::find(` and `Self::find(` alike, and a `Command::new(` whose argument names Git or an executable, also across lines); `#[cfg(test)]` modules (inline, or in the file a `#[path]` names, relative to the declaring file's folder) and `sgd_app/src/selfcheck/` are exempt. It is a text scan that catches the spellings it lists, not a proof that no production code can start a program. Today the self-checks and renders over a fixture checkout, and the packaged `--selfcheck`, still use a command Git as test tooling (they open fixture repositories that Git builds); only the Welcome and Settings-without-a-checkout scenes run on the built-in engine. Configuration (system, global, XDG, local, worktree, includes) is read from a `ConfigContext` built from the environment, not from `git var` or a Git installation; libgit2's search paths are process-wide, so one process has one context: the built-in engine owns them (a built-in context replaces the paths a command Git's alignment set, and the alignment never displaces them, so mixing both in one test binary never fails a built-in open, and the command route then asks Git itself), which is why a test that names other configuration files is a test binary of its own. The workspace and app tests (and the headless self-checks, which share their environment) set `HOME` and `XDG_CONFIG_HOME` to their private test folder as well as `GIT_CONFIG_GLOBAL`, so a `~/.config/git/config` on the machine never refuses their opens (`sgd_workspace/tests/real_profile.rs` plants one in a child process). `GIT_CONFIG_GLOBAL` redirects the global file only: `$XDG_CONFIG_HOME/git/ignore` and `attributes` still apply, and an `$XDG_CONFIG_HOME/git/config` that Git ignores under it is named as a reason to decline rather than read. A configuration with `includeIf "hasconfig:…"` (which libgit2 1.9.7 does not follow) declines with its reason. `Git::find`, `with_executable` and `with_environment` stay for tests and fixtures only (see the source scan above). The app creates one built-in engine and hands the same instance to the startup read, the workspace controller and the session, so caches and the refused-command record are not split.
- **OS-specific code stays in `Desktop/Platform`.** Git discovery, credentials and SSH agents, file watching, clipboard, opening folders and terminals, theme, and window controls each sit behind a small interface declared in Workspace. Two read-only facts about the running process are plain statics in `Workspace/Platform` instead: `OsInfo.Current` (the OS family) and `PackagedApp.IsPackaged` (running as the Microsoft Store package, which the Store updates, so the app's own update check stays off there).
- **The update check is the app's only network access other than Git.** Git's own traffic (clone, fetch, pull, push, sign-in) is Git's. The update check (`Workspace/Settings/UpdateCheck.cs`) makes one HTTPS GET of `https://api.github.com/repos/vladimirmoushkov/simple-git-desktop/releases/latest` through `IHttpFetcher`, declared in `Workspace/Platform` and implemented by `Desktop/Platform/HttpFetcher.cs`: HTTPS only, no cookies, no credentials, at most 1 MB, and no headers but `User-Agent: SimpleGitDesktop/<version>` and `Accept`. Only the desktop app's own start (`App`) hands the client to the shell, so tests, self-checks, renders and benchmarks never reach the network and use a fake. It does not run in the Microsoft Store edition or with the setting off, waits until the first checkout's reads are done, asks at most once in 24 hours (the time is kept in settings, whatever the answer), gives up after 10 seconds, and fails silently.

## The native engine (Rust edition)

The Rust app starts no Git program. What it can do is in `sgd_core`; what it cannot do is a named refusal.

**The boundary.** `Git::native` (`crates/sgd_core/src/lib.rs`) builds the engine: libgit2 plus our own code, with no Git
executable looked for. `GitProcess::start` (`crates/sgd_core/src/process.rs`) is the one place a Git program would
start; without an executable it records the operation (`Git::cli_attempts()`, at most 64 names, and the process-wide
`Git::cli_attempts_total()`) and returns `Unsupported { operation, requirement }` before touching the disk. Tests and the
headless self-checks assert that list is empty. A read or write the engine cannot do exactly is refused there, never
guessed.

**The write path.** Every native write that changes the working folder, the index or a reference takes the same steps:
1. The repository's write lock (`Git::in_write_lock`, the operation tracker); the caller keeps reads away meanwhile
   (`crates/sgd_core/src/native_write/mod.rs`).
2. The **guard**: `worktree_guard::prove_move` (`native_write/worktree_guard.rs`) proves, path by path, that the move loses
   nothing, and returns a token. What it cannot prove is refused by name before any file changes
   (`checkout_guards.rs` describes the paths of a switch, discard, merge and so on as `Change`s).
3. The **writer**: `worktree_writer::apply` (`native_write/worktree_writer.rs`) takes only that token. It writes each file
   through a temporary file and a rename, never through a link or a junction. `path_removal::remove_untracked`
   (`native_write/path_removal.rs`) deletes untracked and ignored paths (a worktree being removed takes its ignored files),
   looks at every folder again before each delete, and removes only exact names (no Windows alias of another name).
4. **`IndexTxn`** (`native_write/index_txn.rs`) is the only way the index changes: `index.lock` first, edits in a copy,
   rename at the end. **`HeadLock`** (`native_write/head.rs`) does the same for `HEAD`; references change only with an
   expected old value. Every lock and record file is created with `lock_file::create_exclusive`
   (`native_write/lock_file.rs`), which believes "already exists" only when the file can be seen. A lock somebody else
   holds is never removed, and a stale one is never deleted.
5. A stop at any step leaves what the message says: files and index agree, or the error names what is left (`failpoint`
   steps in the tests prove each stop).

**The refusal rules.**
- A refusal covers **only what it concerns**: a file the engine cannot read exactly (`RepositoryStatus::unread`) does not
  stop the status of the others, and a path the guard cannot prove is named while the rest of a move is refused whole,
  with nothing changed.
- **Unread is never clean.** Where something is deleted or overwritten afterwards (removing a worktree or a submodule,
  switching, applying a stash), a file or folder that could not be read is a reason to refuse, never an empty or
  unchanged one. A read error other than "not there" is never taken for "removed".
- **A panic is never a value.** A panic in the middle of a path or a read becomes "not removed completely" or a refusal,
  never "clean", "safe" or "done".

## What was rejected

- **Keeping WPF and adding a second frontend later.** It would keep two interaction layers in step, and R32's code-behind holds the workflows that have to move anyway.
- **A text editor control for the comparison.** R32 spends its first History entry and its large diffs in editor layout and render passes. A purpose-built drawing surface renders only what is visible and keeps both panes on one scroll model.
- **In-process Git reads everywhere.** They are slower than Git on large repositories and need guards for every configuration that could change the result.
