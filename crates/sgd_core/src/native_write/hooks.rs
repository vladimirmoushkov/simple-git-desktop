//! Running Git's hooks without a Git program: finds the active hooks the way Git does and runs them with Git's `sh`
//! (owner decision 4).
//!
//! **Finding.** `core.hooksPath` when set (bytes; `~/` expanded; a relative path is relative to the folder the hooks run
//! in, the checkout's root; one that cannot be followed refuses the write), otherwise `<common dir>/hooks`. A hook is active when a file of its exact name exists there
//! (so `pre-commit.sample` never is); on Unix it must also be executable (Git ignores a hook that is not, with a
//! hint), on Windows any such file is (Git's `access(X_OK)` is an existence check there), and so is `<name>.exe`
//! (Git strips the extension when it looks for a hook there).
//!
//! **Running.** Through `sh -c 'exec "$0" "$@"' <hook> <arguments>`: the shell finds the interpreter from the hook's
//! `#!` line exactly like Git's own spawn does, so a Python hook runs under Python, not under `sh`. `sh` is
//! `/bin/sh` on Unix and `bin\sh.exe` (then `usr\bin\sh.exe`) under the Git for Windows install roots the engine's
//! configuration context finds (`git_for_windows_roots`: `%ProgramFiles%\Git` and `%LOCALAPPDATA%\Programs\Git`) on
//! Windows, looked up only when an active hook exists, with no PATH or registry search. With an active hook and no `sh`, [`HookSet::ensure_runnable`] refuses *before* the
//! caller writes anything.
//!
//! Working folder, standard input, arguments and environment follow githooks(5) and what a real hook sees (the oracle
//! tests dump both). Standard output goes where standard error does (Git's `stdout_to_stderr`); both are captured
//! together and shown when the hook fails. Cancelling kills the hook's whole process tree: a Job object on Windows, the
//! process group elsewhere. A hook that runs `git` itself is the user's own code; its descendants are the user's
//! processes, not ours.
//!
//! Exit codes: [`Strength::Aborts`] hooks (pre-commit, prepare-commit-msg, commit-msg, reference-transaction
//! `prepared`) stop the operation when they fail; the others only report.

use crate::Cancel;
use crate::Git;
use crate::object_id::Format;
use crate::paths::from_bytes;
use crate::process::{git_error, unsupported_error};
use anyhow::Result;
use git2::Repository;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How a hook's exit code is treated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strength {
    /// A non-zero exit stops the operation (`HookFailed`).
    Aborts,
    /// A non-zero exit is reported in the outcome and nothing else happens.
    Reports,
}

/// What a hook did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookRun {
    pub hook: String,
    pub code: i32,
    /// Standard output and error, interleaved as they came.
    pub output: String,
}

/// A hook that stopped the operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookFailed {
    pub hook: String,
    pub code: i32,
    pub output: String,
}

impl std::fmt::Display for HookFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let output = self.output.trim();
        if output.is_empty() {
            write!(f, "The {} hook failed (exit code {}).", self.hook, self.code)
        } else {
            write!(f, "The {} hook failed (exit code {}):\n{}", self.hook, self.code, output)
        }
    }
}

impl std::error::Error for HookFailed {}

/// The hook that stopped an operation, if that is what `error` is.
pub fn hook_failed(error: &anyhow::Error) -> Option<&HookFailed> {
    error.chain().find_map(|cause| cause.downcast_ref::<HookFailed>())
}

/// The hooks of one checkout.
pub struct HookSet {
    directory: Option<PathBuf>,
    /// Where hooks run: the checkout's root.
    working: PathBuf,
    /// The checkout's own Git folder and the common one.
    git_dir: PathBuf,
    common_dir: PathBuf,
    environment: Vec<(String, String)>,
    /// Variables Git has set in its own environment by now, handed to every hook run from here on.
    added: Vec<(String, String)>,
    shell: Option<PathBuf>,
    shell_roots: Vec<PathBuf>,
    /// `git worktree add` runs `post-checkout` with `GIT_DIR` and `GIT_WORK_TREE` unset.
    omit_git_dir: bool,
}

/// `core.hooksPath` as Git reads it (`git_config_pathname`): `None` when it is not set. The error says why its folder
/// cannot be told; hooks may be there that Git runs, so no write goes on without them.
pub(crate) fn configured_folder(git: &Git, repo: &Repository) -> std::result::Result<Option<PathBuf>, String> {
    let config = repo.config().map_err(|error| error.message().to_string())?;
    let entry = match config.get_entry("core.hookspath") {
        Ok(entry) => entry,
        Err(error) if error.code() == git2::ErrorCode::NotFound => return Ok(None),
        Err(error) => return Err(error.message().to_string()),
    };
    if !entry.has_value() {
        return Err("it is set without a value".to_string());
    }
    let (value, optional) = match entry.value_bytes().strip_prefix(b":(optional)") {
        Some(rest) => (rest, true),
        None => (entry.value_bytes(), false),
    };
    let shown = String::from_utf8_lossy(value);
    let path = |bytes: &[u8]| from_bytes(bytes).ok_or_else(|| format!("{shown} is not UTF-8 text"));
    let folder = if value.starts_with(b"%(prefix)/") {
        return Err(format!("{shown} is in the folder of a Git installation"));
    } else if value.first() == Some(&b'~') {
        let end = value.iter().position(|b| *b == b'/').unwrap_or(value.len());
        if end != 1 {
            return Err(format!("{shown} is in another user's folder"));
        }
        let home = git
            .variable_os("HOME")
            .or_else(|| cfg!(windows).then(|| git.variable_os("USERPROFILE")).flatten())
            .ok_or_else(|| format!("{shown} is in the home folder, and HOME is not set"))?;
        let below = &value[value.iter().position(|b| !matches!(b, b'~' | b'/')).unwrap_or(value.len())..];
        PathBuf::from(home).join(path(below)?)
    } else if value.is_empty() {
        // Git puts the name of the hook after it: `/pre-commit`
        PathBuf::from("/")
    } else {
        path(value)?
    };
    let folder = repo.workdir().unwrap_or_else(|| repo.path()).join(folder);
    if optional && std::fs::symlink_metadata(&folder).is_err() {
        return Ok(None);
    }
    Ok(Some(folder))
}

impl HookSet {
    /// The hooks Git would run. Refuses `operation` when `core.hooksPath` names a folder that cannot be told.
    pub fn locate(git: &Git, repo: &Repository, operation: &str) -> Result<HookSet> {
        let working = repo.workdir().unwrap_or_else(|| repo.path()).to_path_buf();
        let directory = configured_folder(git, repo).map_err(|reason| {
            unsupported_error(
                operation.to_string(),
                format!("core.hooksPath cannot be followed as Git follows it ({reason}); nothing was changed"),
            )
        })?;
        let directory = Some(directory.unwrap_or_else(|| repo.commondir().join("hooks")));
        let roots: Vec<PathBuf> = crate::config_context::git_for_windows_roots_in(&|name| git.variable(name));
        let mut environment: Vec<(String, String)> = git.instance_variables().to_vec();
        environment.retain(|(key, _)| !is_repository_variable(key));
        Ok(HookSet {
            directory,
            working,
            git_dir: repo.path().to_path_buf(),
            common_dir: repo.commondir().to_path_buf(),
            environment,
            added: Vec::new(),
            shell: None,
            shell_roots: roots,
            omit_git_dir: false,
        })
    }

    /// Hooks run without `GIT_DIR`, as the `post-checkout` hook of `git worktree add` does.
    pub fn omit_git_dir(&mut self) {
        self.omit_git_dir = true;
    }

    /// The hook `name`, when it is active (on Windows also `name.exe`).
    pub fn find(&self, name: &str) -> Option<PathBuf> {
        let directory = self.directory.as_ref()?;
        let mut candidates = vec![directory.join(name)];
        if cfg!(windows) {
            candidates.push(directory.join(format!("{name}.exe")));
        }
        for path in candidates {
            let Ok(metadata) = std::fs::metadata(&path) else { continue };
            if !metadata.is_file() {
                continue;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if metadata.permissions().mode() & 0o111 == 0 {
                    continue;
                }
            }
            return Some(path);
        }
        None
    }

    /// Sets a variable for every hook run from now on, as Git does when it exports the author of a commit.
    pub fn set_environment(&mut self, key: &str, value: &str) {
        self.added.retain(|(existing, _)| existing != key);
        self.added.push((key.to_string(), value.to_string()));
    }

    pub fn is_active(&self, name: &str) -> bool {
        self.find(name).is_some()
    }

    /// The names of `candidates` that are active.
    pub fn active<'a>(&self, candidates: &[&'a str]) -> Vec<&'a str> {
        candidates.iter().copied().filter(|name| self.is_active(name)).collect()
    }

    /// Looks `sh` up, only when something needs it.
    fn shell(&mut self) -> Option<PathBuf> {
        if self.shell.is_none() {
            self.shell = find_shell(&self.shell_roots);
        }
        self.shell.clone()
    }

    /// Refuses, before the caller writes anything, when one of `names` is active and there is no `sh` to run it.
    pub fn ensure_runnable(&mut self, operation: &str, names: &[&str]) -> Result<()> {
        let active = self.active(names);
        if active.is_empty() || self.shell().is_some() {
            return Ok(());
        }
        Err(unsupported_error(
            operation.to_string(),
            format!(
                "the {} hook is active in this repository and needs `sh`, which was not found ({}); nothing was changed",
                active[0],
                if cfg!(windows) {
                    "Git for Windows is expected in %ProgramFiles%\\Git or %LOCALAPPDATA%\\Programs\\Git"
                } else {
                    "/bin/sh is missing"
                }
            ),
        ))
    }

    /// The folder hooks run in.
    pub fn working_directory(&self) -> &Path {
        &self.working
    }

    /// Runs the hook `name` if it is active; None when it is not. `extra_environment` is added to the inherited
    /// environment (the variables Git sets for this hook).
    #[allow(clippy::too_many_arguments)]
    pub fn run(
        &mut self,
        name: &str,
        arguments: &[String],
        stdin: Option<&[u8]>,
        extra_environment: &[(String, String)],
        strength: Strength,
        cancel: &Cancel,
    ) -> Result<Option<HookRun>> {
        let Some(hook) = self.find(name) else { return Ok(None) };
        cancel.check()?;
        let Some(shell) = self.shell() else {
            return Err(unsupported_error(
                "run a hook",
                format!("the {name} hook needs `sh`, which was not found; nothing was changed"),
            ));
        };
        let mut command = Command::new(&shell);
        command.arg("-c").arg("exec \"$0\" \"$@\"").arg(with_slashes(&hook));
        command.args(arguments.iter().map(OsString::from));
        command.current_dir(&self.working);
        for (key, _) in std::env::vars_os().filter_map(|(k, v)| Some((k.into_string().ok()?, v))) {
            if is_repository_variable(&key) {
                command.env_remove(&key);
            }
        }
        for (key, value) in &self.environment {
            command.env(key, value);
        }
        // Git runs hooks from the top of the checkout and says so with an empty prefix.
        command.env("GIT_PREFIX", "");
        // In a linked worktree, and in a checkout whose `.git` is a file (a submodule), Git names the Git folder
        // (not for the hook of `worktree add`, where it names none).
        if (self.git_dir != self.common_dir || !self.working.join(".git").is_dir()) && !self.omit_git_dir {
            // (`components` leaves the last separator out)
            command.env("GIT_DIR", with_slashes(&self.git_dir.components().collect::<PathBuf>()));
        }
        for (key, value) in &self.added {
            command.env(key, value);
        }
        for (key, value) in extra_environment {
            command.env(key, value);
        }
        let run = spawn_and_wait(command, stdin, cancel, name)?;
        if run.code != 0 && strength == Strength::Aborts {
            return Err(anyhow::Error::new(HookFailed { hook: name.to_string(), code: run.code, output: run.output }));
        }
        Ok(Some(run))
    }

    pub fn git_dir(&self) -> &Path {
        &self.git_dir
    }

    pub fn common_dir(&self) -> &Path {
        &self.common_dir
    }
}

/// A path as Git writes it for a hook: with `/` on Windows, its own bytes elsewhere.
fn with_slashes(path: &Path) -> OsString {
    if cfg!(windows) { path.to_string_lossy().replace('\\', "/").into() } else { path.as_os_str().to_owned() }
}

/// Variables that name a repository and that a hook must not inherit from the app's own environment (the CLI route
/// removed the same ones from every Git process).
fn is_repository_variable(key: &str) -> bool {
    matches!(
        key.to_ascii_uppercase().as_str(),
        "GIT_DIR"
            | "GIT_WORK_TREE"
            | "GIT_COMMON_DIR"
            | "GIT_INDEX_FILE"
            | "GIT_OBJECT_DIRECTORY"
            | "GIT_ALTERNATE_OBJECT_DIRECTORIES"
            | "GIT_PREFIX"
    )
}

/// Whether the `sh` that hooks run with can be found for `git` (the lookup the engine itself makes when a hook is active:
/// `/bin/sh`, or the Git for Windows folders its environment names). A check that depends on a hook asks this first.
pub fn shell_available(git: &Git) -> bool {
    let roots = crate::config_context::git_for_windows_roots_in(&|name| git.variable(name));
    find_shell(&roots).is_some()
}

fn find_shell(roots: &[PathBuf]) -> Option<PathBuf> {
    if !cfg!(windows) {
        let sh = PathBuf::from("/bin/sh");
        return sh.is_file().then_some(sh);
    }
    for root in roots {
        for candidate in [root.join("bin").join("sh.exe"), root.join("usr").join("bin").join("sh.exe")] {
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------------- processes

/// What it takes to end everything a hook started.
#[derive(Clone)]
struct Tree {
    #[cfg(windows)]
    job: isize,
    #[cfg(unix)]
    group: i32,
}

#[cfg(windows)]
mod os {
    use super::*;
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attributes: *mut core::ffi::c_void, name: *const u16) -> isize;
        fn AssignProcessToJobObject(job: isize, process: isize) -> i32;
        fn TerminateJobObject(job: isize, exit_code: u32) -> i32;
        fn CloseHandle(handle: *mut core::ffi::c_void) -> i32;
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtResumeProcess(process: isize) -> i32;
    }

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_SUSPENDED: u32 = 0x0000_0004;

    pub fn prepare(command: &mut Command) {
        command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    }

    /// Puts the (suspended) child into a new job and lets it run, so nothing it starts can escape the job.
    pub fn adopt(child: &std::process::Child) -> Tree {
        let process = child.as_raw_handle() as isize;
        // SAFETY: plain kernel32 calls on handles this function owns or borrows for the duration of the call.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
            let mut assigned = false;
            if job != 0 {
                assigned = AssignProcessToJobObject(job, process) != 0;
            }
            NtResumeProcess(process);
            Tree { job: if assigned { job } else { 0 } }
        }
    }

    pub fn kill(tree: &Tree, child_id: u32) {
        // SAFETY: the job handle is closed only by `release`, after the last kill.
        unsafe {
            if tree.job != 0 {
                TerminateJobObject(tree.job, 1);
            } else {
                let _ =
                    std::process::Command::new("taskkill").args(["/PID", &child_id.to_string(), "/T", "/F"]).output();
            }
        }
    }

    pub fn release(tree: &Tree) {
        if tree.job != 0 {
            // SAFETY: closes the job handle created in `adopt`; the tree is not used afterwards.
            unsafe { CloseHandle(tree.job as *mut core::ffi::c_void) };
        }
    }
}

#[cfg(unix)]
mod os {
    use super::*;
    use std::os::unix::process::CommandExt;

    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }

    pub fn prepare(command: &mut Command) {
        command.process_group(0);
    }

    pub fn adopt(child: &std::process::Child) -> Tree {
        Tree { group: child.id() as i32 }
    }

    pub fn kill_tree(tree: &Tree, _child_id: u32) {
        // SAFETY: signals the process group this module created for the hook.
        unsafe { kill(-tree.group, 9) };
    }

    pub fn release(_: &Tree) {}
}

#[cfg(windows)]
use os::kill as kill_it;
#[cfg(unix)]
use os::kill_tree as kill_it;

fn spawn_and_wait(mut command: Command, stdin: Option<&[u8]>, cancel: &Cancel, name: &str) -> Result<HookRun> {
    os::prepare(&mut command);
    let (mut reader, writer) = std::io::pipe().map_err(|e| git_error(format!("fatal: {e}"), 128))?;
    command
        .stdout(writer.try_clone().map_err(|e| git_error(format!("fatal: {e}"), 128))?)
        .stderr(writer)
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() });
    let mut child = command.spawn().map_err(|e| git_error(format!("fatal: cannot run the {name} hook: {e}"), 128))?;
    // `command` still owns copies of the write end: drop them so the reader sees the end of the output.
    drop(command);
    let tree = os::adopt(&child);
    let child_id = child.id();
    let stopped = Arc::new(Mutex::new(false));
    let registration = {
        let (tree, stopped) = (tree.clone(), stopped.clone());
        cancel.on_cancel(move || {
            *stopped.lock().unwrap() = true;
            kill_it(&tree, child_id);
        })
    };
    let output = Arc::new(Mutex::new(Vec::<u8>::new()));
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    {
        let output = output.clone();
        std::thread::spawn(move || {
            let mut buffer = [0u8; 8192];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => output.lock().unwrap().extend_from_slice(&buffer[..n]),
                }
            }
            let _ = tx.send(());
        });
    }
    if let (Some(data), Some(mut pipe)) = (stdin, child.stdin.take()) {
        let data = data.to_vec();
        std::thread::spawn(move || {
            let _ = pipe.write_all(&data);
        });
    }
    let status = child.wait();
    // A hook that left a background process holding the output must not hold us: wait a moment for the rest.
    let _ = rx.recv_timeout(Duration::from_millis(1500));
    drop(registration);
    os::release(&tree);
    let was_stopped = *stopped.lock().unwrap();
    if was_stopped || cancel.is_cancelled() {
        return Err(crate::cancel::Cancelled.into());
    }
    let status = status.map_err(|e| git_error(format!("fatal: the {name} hook could not be waited for: {e}"), 128))?;
    let text = String::from_utf8_lossy(&output.lock().unwrap()).into_owned();
    Ok(HookRun { hook: name.to_string(), code: status.code().unwrap_or(-1), output: text })
}

// ------------------------------------------------------------------------------------------ reference-transaction

/// The one call of the `reference-transaction` hook, for every writer of references (commit, undo, squash, branches and
/// the fetch's batches): the state (`preparing`, `prepared`, `committed`, `aborted`) is its argument and `lines` (one
/// `<old> <new> <ref>` line for each reference) its standard input.
pub(crate) fn announce_state(
    hooks: &mut HookSet,
    state: &str,
    lines: &[u8],
    strength: Strength,
    cancel: &Cancel,
) -> Result<Option<HookRun>> {
    hooks.run("reference-transaction", &[state.to_string()], Some(lines), &[], strength, cancel)
}

/// One ref transaction as Git 2.56 announces it to the `reference-transaction` hook; every write of the engine that
/// updates a ref announces it through this type, so the rules are in one place. Checked against Git 2.56.1 (what CI
/// uses; 2.46.2 differs in the first two points):
///
/// 1. The states are `preparing`, `prepared`, then `committed` or `aborted`. 2.46.2 had no `preparing`. A hook that
///    fails on `preparing` or `prepared` stops the write ([`Strength::Aborts`]) and gets `aborted` with the lines of
///    the state it failed on; `committed` and `aborted` only report.
/// 2. An update made through `HEAD` (a commit, a reset, a merge, a pick) is announced to `preparing` as one line for
///    `HEAD` with the branch's old and new value, and to `prepared`, `committed` and `aborted` as one line for the
///    branch alone (2.46.2: a `HEAD` line with a zero old value, then the branch line, in every state). See
///    [`RefTransaction::head_update`]. An update of the branch by its own name (`update-ref refs/heads/<b>`, which
///    undo and squash use in the command-line engine) has no `HEAD` line in 2.56 in any state ([`RefTransaction::new`]).
/// 3. Deleting a ref goes through `preparing`, `aborted` (a first pass of the transaction), `prepared` and
///    `committed`. The first pass is announced with zero old and new values; with `update-ref -d <ref> <old>` the other
///    states carry `<old>`, with `branch -d` zeros ([`RefTransaction::deletion`], [`RefTransaction::prepare_deletion`]).
/// 4. A pseudo ref (`ORIG_HEAD`, `AUTO_MERGE`, `CHERRY_PICK_HEAD`) and a plain ref update (a new branch, the symbolic
///    `HEAD` of a switch) are announced with the same lines in every state ([`RefTransaction::new`]).
#[derive(Debug, Clone)]
pub(crate) struct RefTransaction {
    /// What `preparing` is given.
    preparing: Vec<u8>,
    /// What `prepared`, `committed` and `aborted` are given.
    lines: Vec<u8>,
    /// What the `aborted` of a deletion's first pass is given.
    first_pass: Vec<u8>,
}

impl RefTransaction {
    /// The same lines (`<old> <new> <ref>\n`, see `commit::transaction_line`) in every state.
    pub(crate) fn new(lines: Vec<u8>) -> Self {
        RefTransaction { preparing: lines.clone(), first_pass: lines.clone(), lines }
    }

    /// The deletion of `reference` that was at `old`, as `update-ref -d <reference> <old>` announces it.
    pub(crate) fn deletion(old: git2::Oid, reference: &str) -> Self {
        use super::commit::transaction_line;
        let ids = Format::of_id(old);
        let lines = transaction_line(ids, Some(old), None, reference);
        RefTransaction { preparing: lines.clone(), first_pass: transaction_line(ids, None, None, reference), lines }
    }

    /// The update of the branch `branch_ref` (`refs/heads/<name>`) that HEAD points at: `old` to `new` (`None` is
    /// zeros, as a creation shows them).
    pub(crate) fn head_update(old: Option<git2::Oid>, new: git2::Oid, branch_ref: &str) -> Self {
        use super::commit::transaction_line;
        let line = |name: &str| transaction_line(Format::of_id(new), old, Some(new), name);
        let lines = line(branch_ref);
        RefTransaction { preparing: line("HEAD"), first_pass: lines.clone(), lines }
    }

    fn run(
        &self,
        hooks: &mut HookSet,
        state: &str,
        lines: &[u8],
        strength: Strength,
        cancel: &Cancel,
    ) -> Result<Option<HookRun>> {
        announce_state(hooks, state, lines, strength, cancel)
    }

    /// `preparing`, then `prepared`. A hook that refuses stops the write: it is `aborted` and the error returned.
    pub(crate) fn prepare(&self, hooks: &mut HookSet, cancel: &Cancel) -> Result<()> {
        self.prepare_after(hooks, cancel, false)
    }

    /// As [`prepare`](Self::prepare) for the deletion of a ref: `preparing`, an `aborted` of that first pass, then
    /// `prepared`.
    pub(crate) fn prepare_deletion(&self, hooks: &mut HookSet, cancel: &Cancel) -> Result<()> {
        self.prepare_after(hooks, cancel, true)
    }

    fn prepare_after(&self, hooks: &mut HookSet, cancel: &Cancel, deletion: bool) -> Result<()> {
        if let Err(error) = self.run(hooks, "preparing", &self.preparing, Strength::Aborts, cancel) {
            let _ = self.run(hooks, "aborted", &self.preparing, Strength::Reports, &Cancel::new());
            return Err(error);
        }
        if deletion {
            let _ = self.run(hooks, "aborted", &self.first_pass, Strength::Reports, &Cancel::new());
        }
        if let Err(error) = self.run(hooks, "prepared", &self.lines, Strength::Aborts, cancel) {
            let _ = self.run(hooks, "aborted", &self.lines, Strength::Reports, &Cancel::new());
            return Err(error);
        }
        Ok(())
    }

    /// `committed`: the update is done; what the hook says is returned, nothing fails.
    pub(crate) fn committed(&self, hooks: &mut HookSet) -> Option<HookRun> {
        self.run(hooks, "committed", &self.lines, Strength::Reports, &Cancel::new()).ok().flatten()
    }

    /// `aborted`: the update failed after `prepared`.
    pub(crate) fn aborted(&self, hooks: &mut HookSet) {
        let _ = self.run(hooks, "aborted", &self.lines, Strength::Reports, &Cancel::new());
    }

    /// `committed` or `aborted`, by name.
    pub(crate) fn ended(&self, hooks: &mut HookSet, state: &str) {
        let _ = self.run(hooks, state, &self.lines, Strength::Reports, &Cancel::new());
    }
}

/// Git's environment for a hook that sees an index: `GIT_INDEX_FILE` as an absolute path (Git passes the path it
/// opened, relative to the working folder when it was started inside the checkout, absolute here), and for the
/// commit flows `GIT_EDITOR=:` (no editor is ever started).
pub fn index_environment(index: &Path) -> Vec<(String, String)> {
    vec![("GIT_INDEX_FILE".to_string(), index.to_string_lossy().replace('\\', "/"))]
}
