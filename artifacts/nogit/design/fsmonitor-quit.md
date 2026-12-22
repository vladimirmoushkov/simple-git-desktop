# Stopping Git's file monitor daemon before a worktree goes away (decision 5 of `speedup-native.md`)

Status: DRAFT for the coordinator's approval, 2026-12-22 (agent refresh). Nothing is coded.

Where a statement rests on Git's sources, they were read at tag v2.46.2 (`compat/simple-ipc/ipc-win32.c`,
`builtin/fsmonitor--daemon.c`, `fsmonitor-ipc.c`, `compat/fsmonitor/fsm-ipc-*.c`) through a page summary, not as whole
files. The bytes marked (check) are first confirmed against Git 2.56.1's running daemon in a test, before the code that
relies on them.

## 1. What happens today

- With `core.fsmonitor=true` the user's own Git starts a daemon per worktree. It keeps the worktree's folder open, so on
  Windows the folder may not be deletable while it runs.
- The command route stops it first: `Git::relocate_worktree` (move and remove) calls `Git::stop_file_monitor`, which
  runs `git fsmonitor--daemon stop` (at most 15 s, every failure ignored).
- The native removal (`native_worktree_remove::remove`) does not stop it.

## 2. The wire format

Windows, a named pipe:

- Name: `\\.\pipe\` + the real path of `<worktree's git dir>/fsmonitor--daemon.ipc`, `/` turned into `\`, and the drive's
  `:` turned into `_`. Example: `\\.\pipe\C_\work\repo\.git\worktrees\side\fsmonitor--daemon.ipc` (check: the spelling
  Git's "real path" gives, long names and capitals; pipe names compare without case).
- Open with read and write access, byte mode. `ERROR_FILE_NOT_FOUND`: no daemon. `ERROR_PIPE_BUSY`: wait, then again.
- Request, pkt-line: `0008quit` then the flush `0000`: 12 bytes (check).
- Reply: none; the daemon ends the connection. Git's client then asks every 50 ms until nothing listens.

macOS, a Unix stream socket, the same packets: `<git dir>/fsmonitor--daemon.ipc`. When the Git directory is on a remote
file system, `.git-fsmonitor-<SHA-1 of the worktree path>` in `fsmonitor.socketdir`, or in the home folder. Linux: Git has
no daemon in the versions read; nothing is done (check 2.56.1).

## 3. The proposal

A new module `crates/sgd_core/src/fsmonitor_ipc.rs` (mine), one function:

    pub(crate) fn quit(git_dir: &Path, limit: Duration) -> Result<Quit>   // NotRunning | Stopped

1. Connect. Nothing there: `NotRunning`, and the removal goes on at once (one failed open, no wait).
2. Windows: take the server's process id from the connected pipe (`GetNamedPipeServerProcessId`) and open that process
   for waiting only. Send the request. Wait until the process has ended: the pipe can be gone before the daemon has
   closed its folder handle. The process is never killed.
   macOS: wait until the socket refuses a connection.
3. The limit, 2 s, covers all of it. Every read and write is overlapped or has a timeout, so a daemon that hangs
   cannot hold the removal.
4. Failed or too slow: the removal refuses, nothing is changed:
   "Git's file monitor is still running for this worktree and did not stop. Run `git fsmonitor--daemon stop` in it, then
   remove the worktree again."

Differences from the old route: that one ignored a failure and tried the delete anyway. Decision 5 asks for the refusal,
which is the safer one: the old way could stop halfway on a folder that is still held.

`Git::stop_file_monitor` stays the command route's.

## 4. The one call site (file of the agent "writer")

`native_worktree_remove::remove`, right after `step("worktree-remove:checked", false)?` and inside `if present`, for
every `force` value:

    crate::fsmonitor_ipc::quit(&found.admin, Duration::from_secs(2)).map_err(nothing_changed)?;

After the checks, so a removal that is refused (locked, not a worktree) leaves the daemon alone; before the first delete.
With `force == 0` a removal refused later for changed files has already stopped the daemon. That costs the user
nothing lasting: their next Git command starts it again. The old route stopped it before any check.

A native worktree move, if it has the same need, would call the same function (not part of this item).

## 5. Tests (Git 2.56.1 is used by the tests only)

- Wire format: start the daemon in a disposable worktree, record its process id, call `quit`; `Stopped`, that process has
  ended, and `git fsmonitor--daemon status` says it is not watching. Twin: the same with `git fsmonitor--daemon stop`.
- Removal: with the daemon running, clean and forced removals; folder and registration gone, as after Git's own
  `worktree remove`, and the daemon's process has ended.
- The main checkout's daemon and another worktree's daemon keep running.
- No daemon: `NotRunning`, and no wait.
- A pipe of our own under that name that never answers, and one that stays busy: refused within about 2 s, every file,
  the index and the registration as before.
- A path with spaces and non-ASCII letters, and a worktree opened by another spelling (short name, other capitals).

Only processes the test started are ever stopped, by process id.

## 6. For the coordinator to decide

1. The call after the checks (proposed) or before them (as the old route)?
2. macOS in this item (proposed: yes, the same function over a socket; tested on the Mac CI job only) or Windows first?
3. The refusal's wording in section 3.
