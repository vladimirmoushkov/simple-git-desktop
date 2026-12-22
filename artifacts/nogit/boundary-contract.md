# No-CLI boundary contract (lead decision, 2026-12-14)

Every lane reads this. Lane A implements it in wave 1; the other lanes build on it from wave 2. Names are binding
unless the lane reports a concrete reason to change one; the lead decides.

## 1. Two constructors, one choke point

- `Git::native(environment: impl IntoIterator<Item = (String, String)>) -> Git` is the **only** constructor that
  production code (startup, workspace, settings, idle work, diagnostics) may call. It never searches PATH or install
  folders, never reads `git-locations-v1.json`, never runs `git var` or `git version`, never starts a helper.
- `Git::find`, `Git::with_executable` and `Git::with_environment` stay for the test oracle, fixture preparation and
  the packaged self-check's fixture setup (until T8.2 moves that out). T8.1 puts them behind a non-default Cargo
  feature. Until then a unit test greps the production sources and fails if they are called outside an allow-list
  (the self-check fixture files and test code).
- `pub executable: Arc<PathBuf>` becomes private: `pub fn executable(&self) -> Option<&Path>` (None in native mode).
- **The choke point is `GitProcess` in `process.rs`.** Its executable becomes `Option<PathBuf>`. With `None`, every
  `run`, `run_owned`, `start`, `start_helper` and `local_client` returns an Unsupported error **before touching the
  filesystem or spawning**, and records the attempt (operation = the Git subcommand, for example `"rev-parse"`,
  `"diff-tree --stdin"`) in a bounded per-instance list plus a process-wide counter. `Git::cli_attempts() -> Vec<String>`
  and `Git::cli_attempts_total() -> usize` expose them to tests, the self-check and the trace. This is the in-app
  test seam that the external process gate (lane B) complements; neither replaces the other.
- `helper.rs` (`diff-tree --stdin`) and the `locations` resolver go through the same choke point, so in native mode they
  also record an attempt and do nothing. `warm_up` becomes a no-op in native mode.

## 2. Errors

- New error type in `process.rs`, exported from the crate: `Unsupported { operation: String, requirement: String }`,
  carried in `anyhow::Error`, with a classifier `sgd_core::unsupported(&anyhow::Error) -> Option<&Unsupported>` in the
  style of the existing classifiers. Display text: `"{operation} isn't supported by the built-in Git engine yet
  ({requirement})."` The UI shows it through the existing error surfaces.
- It must be distinguishable from empty results, cancellation, stale reads, an existing lock and I/O errors. An
  unsupported read never returns an empty or "clean" result.
- **Writes:** a ported operation is entirely native. Never mix a native mutation with a CLI step: an unported write
  must fail at its first step, before anything on disk changes. Today every write starts with a Git process, so in
  native mode an unported write fails with Unsupported before mutating; keep it that way.

## 3. Routes in native mode

- Every read that has an in-process route and a command route: in native mode, when the in-process route declines,
  return Unsupported with the **reason it declined** (for example "the index has more than 12,000 entries",
  "core.fsmonitor is set"), never the command route. `ReadOptions` forcing `Command` is refused with Unsupported.
- Lanes port reads by removing declines (making the native route cover more), not by adding fallbacks.

## 4. Configuration context (replaces `git var` and the locations cache in native mode)

- Built once from the process environment: `HOME` (Windows: `HOME`, then `HOMEDRIVE`+`HOMEPATH`, then `USERPROFILE`,
  as Git for Windows does), `XDG_CONFIG_HOME`, `GIT_CONFIG_GLOBAL`, `GIT_CONFIG_SYSTEM`, `GIT_CONFIG_NOSYSTEM`,
  `GIT_CEILING_DIRECTORIES`.
- Scopes and precedence as Git: system < XDG < global (`~/.gitconfig`) < local < worktree (`extensions.worktreeConfig`).
  Includes and `includeIf` (`gitdir:`, `gitdir/i:`, `onbranch:`) follow libgit2; lane A tests where libgit2 and Git agree
  and lists where they do not.
- **System scope policy (proposal, decided at G1):** `GIT_CONFIG_SYSTEM` when set; `GIT_CONFIG_NOSYSTEM` honoured;
  otherwise Unix `/etc/gitconfig`, Windows `%PROGRAMDATA%\Git\config` only. No path derived from a Git installation.
  Lane A measures the consequence on a fixture whose expected status depends on Git for Windows' system defaults
  (`core.autocrlf=true`, CRLF files) and reports it.
- Environment Git uses that libgit2 cannot honour (`GIT_CONFIG_COUNT`/`GIT_CONFIG_KEY_n`/`GIT_CONFIG_VALUE_n`,
  `GIT_CONFIG_PARAMETERS`, `GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE`, `GIT_OBJECT_DIRECTORY`): reads that depend on
  them return Unsupported naming the variable. Lane A lists which reads that covers.
- libgit2's search paths are process-wide: set them once from the context before the first handle is opened. A second
  native `Git` with a different context in the same process gets Unsupported for config-dependent reads (tests use one
  context per test binary, as `TestGitConfig` already does).
- **Known gap (G1 decision):** libgit2's `git_libgit2_init` on Windows guesses its system and template folders by
  looking for `git.exe`/`git.cmd` on PATH and in the Git for Windows registry key (`libgit2/src/libgit2/sysdir.c`,
  `find_sysdir_in_path`, `git_win32__find_system_dirs`). Setting the search paths afterwards stops the guessed folders
  from being **used**, not the probe itself. Removing the probe needs a patched `libgit2-sys`. Lane A does not patch
  it in wave 1; lane B's gate shows whether the guessed folders are used.

## 5. Startup, workspace, settings (lane A, wave 1)

- `startup::read` uses `Git::native`; no version thread. Keep the trace fields (`find_ms` reports 0) so trace
  contract v1 stays readable.
- `open` in native mode: libgit2 discovery for every case the command route handled: a subfolder of the checkout,
  `.git` file links, linked worktrees (correct git dir, common dir, worktree), bare repositories, unborn and detached
  HEAD, `GIT_CEILING_DIRECTORIES`, ownership checks (`safe.directory`). An unknown `extensions.*` (for example
  `objectFormat=sha256`, `refStorage=reftable`) is Unsupported, not a failure to open.
- Workspace: no `GitDiscovery`, no `git_missing` state, no "Get Git"/"Check again", no executable choice, no
  warm-up helper, no Git work at idle or with no repository open. An old `GitPath` in settings is read and ignored
  and is written back unchanged (or dropped only if the settings format already drops unknown fields; say which).
- Diagnostics show "Git engine: built-in (libgit2 1.9.7)" and never probe a saved path.
- History "Show commit in terminal" becomes "Copy commit details" (ID, author, date, message, file counts from native
  reads). Open Terminal stays, with no command.
- Authentication settings render without deriving SSH or Git Credential Manager from a Git installation. Account
  checks that need `git credential-manager` return Unsupported until lane D's G1 report.
- Initialize repository: Unsupported until lane C ports it (pending capability, explicit message).
