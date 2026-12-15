//! The Git process runner. Port of `GitProcess.cs`: the same environment, `-c` options and error text.

use crate::cancel::Cancel;
use crate::parse::{SHORTENED_LINE_MARKER, limit_field};
use crate::process_tree::{self, Latch, Stopping};
use crate::progress::{Progress, ProgressTracker, TrackedOperation};
use anyhow::Result;
use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// An error from Git (C#: `GitException`).
#[derive(Debug, Clone)]
pub struct GitError {
    pub message: String,
    pub exit_code: i32,
}

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for GitError {}

pub(crate) fn git_error(message: impl Into<String>, exit_code: i32) -> anyhow::Error {
    anyhow::Error::new(GitError { message: message.into(), exit_code })
}

/// A read or write the built-in Git engine cannot do yet. It is the error of every operation that would need a Git
/// program when none is used (`Git::native`), and of an in-process read that declines in that mode: the app shows it
/// as it shows any error, never as "Git was not found" and never as an answer (a clean checkout) that was not read.
/// [`unsupported`] finds it in an `anyhow::Error`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsupported {
    /// What was asked, as a phrase that follows "can't" ("read the status", "read the history", "do \"fetch\"").
    pub operation: String,
    /// What is missing, or why the in-process read declined ("the index has more than 12000 entries").
    pub requirement: String,
}

impl std::fmt::Display for Unsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Simple Git Desktop can't {} yet: {}.", self.operation, self.requirement)
    }
}

impl std::error::Error for Unsupported {}

/// The `Unsupported` inside `error`, if that is what it is (and not a Git error, a cancellation or an I/O error).
pub fn unsupported(error: &anyhow::Error) -> Option<&Unsupported> {
    error.chain().find_map(|cause| cause.downcast_ref::<Unsupported>())
}

pub(crate) fn unsupported_error(operation: impl Into<String>, requirement: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(Unsupported { operation: operation.into(), requirement: requirement.into() })
}

/// A read that could not finish because the repository changed under it or another Git program was writing to it
/// ("try again"), as opposed to a read the built-in engine cannot do ([`Unsupported`]). The next refresh recovers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Busy {
    /// What was asked, in words a person reads ("status").
    pub operation: String,
    /// What was seen ("the index changed while it was read").
    pub reason: String,
}

impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Another Git program is using this repository, so {} could not be read ({}). Try again in a moment.",
            self.operation, self.reason
        )
    }
}

impl std::error::Error for Busy {}

/// The `Busy` inside `error`, if that is what it is.
pub fn busy(error: &anyhow::Error) -> Option<&Busy> {
    error.chain().find_map(|cause| cause.downcast_ref::<Busy>())
}

pub(crate) fn busy_error(operation: impl Into<String>, reason: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(Busy { operation: operation.into(), reason: reason.into() })
}

/// Why an in-process read declined (the reason `Unsupported` carries in native mode; the command route ignores it).
/// A transient decline (a race with another writer) is `Busy` in native mode, never `Unsupported`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Decline {
    reason: String,
    transient: bool,
}

impl Decline {
    pub(crate) fn new(reason: impl Into<String>) -> Self {
        Decline { reason: reason.into(), transient: false }
    }

    /// The repository changed during the read, or another Git program held it: a retry can succeed.
    pub(crate) fn transient(reason: impl Into<String>) -> Self {
        Decline { reason: reason.into(), transient: true }
    }

    pub(crate) fn reason(&self) -> &str {
        &self.reason
    }

    pub(crate) fn is_transient(&self) -> bool {
        self.transient
    }
}

impl std::fmt::Display for Decline {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}

/// `None` and `Err` become a [`Decline`] with a reason.
pub(crate) trait OrDecline<T> {
    fn or_decline(self, reason: &str) -> Result<T, Decline>;
}

impl<T> OrDecline<T> for Option<T> {
    fn or_decline(self, reason: &str) -> Result<T, Decline> {
        self.ok_or_else(|| Decline::new(reason))
    }
}

impl<T, E> OrDecline<T> for Result<T, E> {
    fn or_decline(self, reason: &str) -> Result<T, Decline> {
        self.map_err(|_| Decline::new(reason))
    }
}

/// How many attempts to run a Git program the native instances remember each (the process-wide count is exact).
const ATTEMPT_LIST_LIMIT: usize = 64;

/// Every attempt to start a Git program by an instance without one (`Git::native`), across the process.
static CLI_ATTEMPTS: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn cli_attempts_total() -> usize {
    CLI_ATTEMPTS.load(Ordering::Relaxed)
}

/// The operation a Git command line asks for: its first word after `-c key=value` pairs and flags, and for
/// `diff-tree --stdin` (the History helper) both.
pub(crate) fn operation_name(args: &[String]) -> String {
    let mut index = 0;
    while index < args.len() {
        if args[index] == "-c" || args[index] == "-C" {
            index += 2;
        } else if args[index].starts_with('-') {
            index += 1;
        } else {
            break;
        }
    }
    let Some(operation) = args.get(index) else { return args.join(" ") };
    if operation == "diff-tree" && args.iter().any(|a| a == "--stdin") {
        return "diff-tree --stdin".to_string();
    }
    operation.clone()
}

/// C#: `GitResult`.
#[derive(Debug)]
pub struct GitResult {
    pub exit_code: i32,
    pub output: String,
    pub error: String,
}

impl GitResult {
    /// C#: `EnsureSuccess(params int[] alsoAccepted)`.
    pub fn ensure_success(&self, also_accepted: &[i32]) -> Result<()> {
        if self.exit_code == 0 || also_accepted.contains(&self.exit_code) {
            return Ok(());
        }
        let mut message = self.error.trim().to_string();
        if message.is_empty() {
            message = self.output.trim().to_string();
        }
        Err(git_error(
            if message.is_empty() { format!("Git exited with code {}.", self.exit_code) } else { safe_error(&message) },
            self.exit_code,
        ))
    }
}

/// Removes the user info from URLs in an error message (C#: `GitProcess.SafeError`, `(?i)(https?://)[^\s/@]+@`).
pub(crate) fn safe_error(message: &str) -> String {
    let lower = message.to_ascii_lowercase();
    let mut result = String::with_capacity(message.len());
    let mut position = 0;
    while position < message.len() {
        let rest = &lower[position..];
        let scheme = if rest.starts_with("https://") {
            Some(8)
        } else if rest.starts_with("http://") {
            Some(7)
        } else {
            None
        };
        if let Some(length) = scheme {
            let after = position + length;
            let tail = &message[after..];
            let user_end = tail.find(|c: char| c.is_whitespace() || c == '/' || c == '@').unwrap_or(tail.len());
            result.push_str(&message[position..after]);
            if user_end > 0 && tail[user_end..].starts_with('@') {
                position = after + user_end + 1;
            } else {
                position = after;
            }
            continue;
        }
        let ch = message[position..].chars().next().unwrap();
        result.push(ch);
        position += ch.len_utf8();
    }
    result
}

/// Optional observer for every Git child process (C#: `GitProcessObserver`). Off by default; a frontend's tracing sets
/// it to record the arguments, the wall time from start to exit and the exit code.
pub mod observer {
    use std::sync::RwLock;

    type Completed = Box<dyn Fn(&[String], f64, i32) + Send + Sync>;
    type Started = Box<dyn Fn(&[String]) + Send + Sync>;

    static COMPLETED: RwLock<Option<Completed>> = RwLock::new(None);
    static STARTED: RwLock<Option<Started>> = RwLock::new(None);

    /// Called with the arguments, the milliseconds from start to exit and the exit code (-1 when unknown).
    pub fn set_completed(observer: Option<Completed>) {
        *COMPLETED.write().unwrap() = observer;
    }

    /// Called with the arguments when a Git child process has started.
    pub fn set_started(observer: Option<Started>) {
        *STARTED.write().unwrap() = observer;
    }

    pub(crate) fn started(args: &[String]) {
        if let Some(observer) = STARTED.read().unwrap().as_ref() {
            observer(args);
        }
    }

    pub(crate) fn completed(args: &[String], started: std::time::Instant, exit_code: i32) {
        if let Some(observer) = COMPLETED.read().unwrap().as_ref() {
            observer(args, started.elapsed().as_secs_f64() * 1000.0, exit_code);
        }
    }
}

/// Options of one Git command (the C# `RunAsync` parameters). The default is a read: Git may not take optional locks
/// and may not ask for credentials.
#[derive(Default, Clone)]
pub struct RunOptions {
    pub literal_paths: bool,
    pub output_limit: Option<usize>,
    /// A long-lived helper: standard input is a pipe and diagnostics are dropped (C#: `StartHelper`).
    pub helper: bool,
    /// Standard input (C#: `standardInput`). Written whole, then closed.
    pub input: Option<Vec<u8>>,
    /// A write (C#: `readOnly: false`): Git may take optional locks.
    pub write: bool,
    /// Git may ask for credentials (C#: `interactive`); the local client is not used for it.
    pub interactive: bool,
    /// Variables for this one command, after the instance's (C#: `commandEnvironment`).
    pub environment: Vec<(String, String)>,
    /// `GIT_INDEX_FILE` for this one command (C#: `indexFile`).
    pub index_file: Option<PathBuf>,
    /// Stops the command's process tree when cancelled; the call then returns [`Cancelled`].
    pub cancel: Option<Cancel>,
}

/// How [`GitProcess::stream`] reads (C#: the optional parameters of `StreamAsync`).
#[derive(Default, Clone)]
pub(crate) struct StreamOptions {
    pub literal_paths: bool,
    /// Exit code 1 is not an error.
    pub allow_code_one: bool,
    /// Sets `GIT_FLUSH=1`, so Git writes every record when it is complete.
    pub flush_records: bool,
    pub keep_carriage_return: bool,
    pub cancel: Option<Cancel>,
}

/// The real Git binary behind Git for Windows' `cmd\git.exe` wrapper and its Unix tools directory.
#[derive(Debug, Clone)]
pub(crate) struct LocalClient {
    pub executable: PathBuf,
    pub unix_bin: PathBuf,
}

#[derive(Debug)]
pub(crate) struct GitProcess {
    /// The Git program, or None for the built-in engine: then nothing is ever started (`start` records the attempt and
    /// returns `Unsupported`, before any file is looked at).
    executable: Option<PathBuf>,
    /// Variables every command of this instance gets (C#: the `environment` constructor parameter).
    environment: Vec<(String, String)>,
    local: OnceLock<Option<LocalClient>>,
    started: AtomicUsize,
    /// The commands a native instance was asked to run (bounded; the total is `CLI_ATTEMPTS`).
    attempts: Mutex<Vec<String>>,
}

const MINGW_DIRECTORIES: [&str; 4] = ["ucrt64", "mingw64", "clangarm64", "mingw32"];
const OUTPUT_LIMIT: usize = 32 * 1024 * 1024;
const ERROR_LIMIT: usize = 16 * 1024;
/// How long a tracked run waits for the output pipes after Git exited (a helper can keep an inherited pipe open).
const PIPE_WAIT: Duration = Duration::from_secs(30);

impl GitProcess {
    pub fn new(executable: PathBuf, environment: Vec<(String, String)>) -> Self {
        GitProcess::build(Some(executable), environment)
    }

    /// The built-in engine's process runner: it starts nothing.
    pub fn native(environment: Vec<(String, String)>) -> Self {
        GitProcess::build(None, environment)
    }

    fn build(executable: Option<PathBuf>, environment: Vec<(String, String)>) -> Self {
        GitProcess {
            executable,
            environment,
            local: OnceLock::new(),
            started: AtomicUsize::new(0),
            attempts: Mutex::new(Vec::new()),
        }
    }

    pub fn executable(&self) -> Option<&Path> {
        self.executable.as_deref()
    }

    /// The commands this native instance was asked to run, oldest first (at most 64).
    pub fn attempts(&self) -> Vec<String> {
        self.attempts.lock().unwrap().clone()
    }

    /// C#: `FindLocalReadClient`. None without a Git program, and without touching the file system.
    pub fn local_client(&self) -> Option<&LocalClient> {
        let executable = self.executable.as_ref()?;
        self.local.get_or_init(|| find_local_client(executable)).as_ref()
    }

    /// The variables every command of this instance gets.
    pub fn environment(&self) -> &[(String, String)] {
        &self.environment
    }

    /// Git processes this instance started (tests; C#: `Started`).
    pub fn started(&self) -> usize {
        self.started.load(Ordering::Relaxed)
    }

    /// A variable as Git will see it: this instance's environment first (an empty value counts), then the process
    /// environment (C#: `Variable`).
    pub fn variable(&self, key: &str) -> Option<String> {
        variable_in(&self.environment, key)
    }

    /// Runs Git in `directory` and collects the output. C#: `RunAsync`.
    pub fn run(&self, directory: &Path, args: &[&str], options: &RunOptions) -> Result<GitResult> {
        let owned: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
        self.run_owned(directory, &owned, options)
    }

    pub fn run_owned(&self, directory: &Path, args: &[String], options: &RunOptions) -> Result<GitResult> {
        let (exit_code, out, err) = self.run_bytes(directory, args, options)?;
        Ok(GitResult {
            exit_code,
            output: String::from_utf8_lossy(&out).into_owned(),
            error: String::from_utf8_lossy(&err).into_owned(),
        })
    }

    /// `run_owned` with the output as Git wrote it (for blob contents, which are decoded like a .NET
    /// `StreamReader` would): the exit code, standard output and standard error.
    pub(crate) fn run_bytes(
        &self,
        directory: &Path,
        args: &[String],
        options: &RunOptions,
    ) -> Result<(i32, Vec<u8>, Vec<u8>)> {
        if let Some(cancel) = &options.cancel {
            cancel.check()?;
        }
        let started = Instant::now();
        let mut child = self.start(directory, args, options)?;
        let member = process_tree::member(child.id());
        let exited = Arc::new(AtomicBool::new(false));
        let registration = options.cancel.as_ref().map(|cancel| {
            let exited = exited.clone();
            cancel.on_cancel(move || {
                if !exited.load(Ordering::SeqCst) {
                    process_tree::kill_tree(member);
                }
            })
        });
        let mut stdout = child.stdout.take().expect("piped");
        let mut stderr = child.stderr.take().expect("piped");
        let input = options.input.clone().map(|data| {
            let mut stdin = child.stdin.take().expect("piped");
            std::thread::spawn(move || {
                let written = stdin.write_all(&data);
                drop(stdin);
                written
            })
        });
        let limit = options.output_limit.unwrap_or(OUTPUT_LIMIT);
        let error_reader = std::thread::spawn(move || read_limited(&mut stderr, ERROR_LIMIT));
        let (out, truncated, out_failed) = read_limited(&mut stdout, limit);
        // On a failed read, close the pipe before waiting for a writer that might be blocked on it.
        drop(stdout);
        // The error text is a courtesy; a failed standard output would hide part of Git's answer.
        let (err, _, _) = error_reader.join().unwrap_or_default();
        let status = child.wait()?;
        exited.store(true, Ordering::SeqCst);
        drop(registration);
        let exit_code = status.code().unwrap_or(-1);
        observer::completed(args, started, exit_code);
        if let Some(cancel) = &options.cancel {
            cancel.check()?;
        }
        if let Some(input) = input {
            // A write that failed because Git stopped reading is Git's failure (its exit code and message say why).
            if let Ok(Err(error)) = input.join()
                && exit_code == 0
            {
                return Err(error.into());
            }
        }
        if out_failed {
            return Err(git_error("Git's output could not be read in full.", exit_code));
        }
        if truncated {
            return Err(git_error("Git returned more data than this view can display.", exit_code));
        }
        Ok((exit_code, out, err))
    }

    /// Reads Git's output as records ended by `delimiter` (a byte), handing each to `on_record`, which returns false
    /// to stop reading (Git is then stopped and no exit code is checked). A record longer than `segment_limit`
    /// characters is shortened and marked. After the last record the exit code is checked (C#: `StreamAsync`).
    pub fn stream(
        &self,
        directory: &Path,
        args: &[String],
        delimiter: u8,
        segment_limit: usize,
        options: &StreamOptions,
        on_record: &mut dyn FnMut(String) -> bool,
    ) -> Result<()> {
        if let Some(cancel) = &options.cancel {
            cancel.check()?;
        }
        let started = Instant::now();
        let run = RunOptions {
            literal_paths: options.literal_paths,
            environment: if options.flush_records { vec![("GIT_FLUSH".into(), "1".into())] } else { Vec::new() },
            ..Default::default()
        };
        let mut child = self.start(directory, args, &run)?;
        let member = process_tree::member(child.id());
        let exited = Arc::new(AtomicBool::new(false));
        let registration = options.cancel.as_ref().map(|cancel| {
            let exited = exited.clone();
            cancel.on_cancel(move || {
                if !exited.load(Ordering::SeqCst) {
                    process_tree::kill_tree(member);
                }
            })
        });
        let mut stdout = child.stdout.take().expect("piped");
        let mut stderr = child.stderr.take().expect("piped");
        let error_reader = std::thread::spawn(move || read_limited(&mut stderr, ERROR_LIMIT));

        let mut splitter = Splitter::new(delimiter, segment_limit, options.keep_carriage_return);
        let read = read_records(&mut stdout, &mut splitter, on_record);
        let stopped = matches!(read, Ok(false));
        if stopped {
            // The consumer has what it wants: end Git and what it started (C#: the `finally` block).
            process_tree::kill_tree(member);
        }
        drop(stdout);
        let status = child.wait()?;
        exited.store(true, Ordering::SeqCst);
        drop(registration);
        let (err, _, _) = error_reader.join().unwrap_or_default();
        let exit_code = status.code().unwrap_or(-1);
        observer::completed(args, started, exit_code);
        if stopped {
            return Ok(());
        }
        if let Some(cancel) = &options.cancel {
            cancel.check()?;
        }
        if read.is_err() {
            return Err(git_error("Git's output could not be read in full.", exit_code));
        }
        let result = GitResult { exit_code, output: String::new(), error: String::from_utf8_lossy(&err).into_owned() };
        result.ensure_success(if options.allow_code_one { &[1] } else { &[] })
    }

    /// Copies Git's standard output to `destination` (C#: `CopyOutputAsync`).
    pub fn copy_output(
        &self,
        directory: &Path,
        args: &[String],
        destination: &mut dyn Write,
        allow_code_one: bool,
        cancel: Option<&Cancel>,
    ) -> Result<()> {
        if let Some(cancel) = cancel {
            cancel.check()?;
        }
        let started = Instant::now();
        let run = RunOptions { literal_paths: true, ..Default::default() };
        let mut child = self.start(directory, args, &run)?;
        let member = process_tree::member(child.id());
        let exited = Arc::new(AtomicBool::new(false));
        let registration = cancel.map(|cancel| {
            let exited = exited.clone();
            cancel.on_cancel(move || {
                if !exited.load(Ordering::SeqCst) {
                    process_tree::kill_tree(member);
                }
            })
        });
        let mut stdout = child.stdout.take().expect("piped");
        let mut stderr = child.stderr.take().expect("piped");
        let error_reader = std::thread::spawn(move || read_limited(&mut stderr, ERROR_LIMIT));
        let copied = std::io::copy(&mut stdout, destination);
        if copied.is_err() {
            // The destination failed: nothing more is wanted from Git.
            process_tree::kill_tree(member);
        }
        drop(stdout);
        let status = child.wait()?;
        exited.store(true, Ordering::SeqCst);
        drop(registration);
        let (err, _, _) = error_reader.join().unwrap_or_default();
        let exit_code = status.code().unwrap_or(-1);
        observer::completed(args, started, exit_code);
        if let Some(cancel) = cancel {
            cancel.check()?;
        }
        copied?;
        let result = GitResult { exit_code, output: String::new(), error: String::from_utf8_lossy(&err).into_owned() };
        result.ensure_success(if allow_code_one { &[1] } else { &[] })
    }

    /// Runs a long write or transfer with Git's progress on standard error. Progress lines are reported through
    /// `sink` (on the calling thread, in order) and left out of the error text. Cancellation stops Git (gracefully, see
    /// `process_tree`) only while the tracker says the current phase is cancellable; later requests are ignored and the
    /// operation completes. Returns None after a cancellation that stopped Git. C#: `RunTrackedAsync`.
    #[allow(clippy::too_many_arguments)]
    pub fn run_tracked(
        &self,
        directory: &Path,
        args: &[String],
        operation: TrackedOperation,
        sink: Option<&dyn Fn(Progress)>,
        cancel: Option<&Cancel>,
        interactive: bool,
        environment: &[(String, String)],
    ) -> Result<Option<GitResult>> {
        if let Some(cancel) = cancel {
            cancel.check()?;
        }
        let started = Instant::now();
        let options = RunOptions { write: true, interactive, environment: environment.to_vec(), ..Default::default() };
        let mut child = self.start(directory, args, &options)?;
        let member = process_tree::member(child.id());
        let (sender, receiver) = std::sync::mpsc::channel();
        let tracker = Arc::new(ProgressTracker::new(operation, sink.map(|_| sender)));
        tracker.start();

        // The output pipes: both readers have finished when `closed` is set.
        let closed = Latch::default();
        let open_pipes = Arc::new(AtomicUsize::new(2));
        let finished_pipe = {
            let closed = closed.clone();
            move |open: &AtomicUsize| {
                if open.fetch_sub(1, Ordering::SeqCst) == 1 {
                    closed.set();
                }
            }
        };
        let mut stdout = child.stdout.take().expect("piped");
        let mut stderr = child.stderr.take().expect("piped");
        let output: TrackedOutput = Arc::default();
        {
            let (output, open, finished) = (output.clone(), open_pipes.clone(), finished_pipe.clone());
            std::thread::spawn(move || {
                let (data, _, failed) = read_limited(&mut stdout, 1024 * 1024);
                *output.lock().unwrap() = Some((data, failed));
                finished(&open);
            });
        }
        let messages = Arc::new(Mutex::new(String::new()));
        {
            let (tracker, messages, open, finished) =
                (tracker.clone(), messages.clone(), open_pipes.clone(), finished_pipe.clone());
            std::thread::spawn(move || {
                let mut buffer = vec![0u8; 4096];
                let mut line: Vec<u8> = Vec::new();
                let handle = |line: &mut Vec<u8>| {
                    if line.is_empty() {
                        return;
                    }
                    let text = String::from_utf8_lossy(line).into_owned();
                    line.clear();
                    if !tracker.observe(&text) {
                        let mut messages = messages.lock().unwrap();
                        if messages.len() < ERROR_LIMIT {
                            messages.push_str(&text);
                            messages.push('\n');
                        }
                    }
                };
                loop {
                    let read = match stderr.read(&mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(read) => read,
                    };
                    for &byte in &buffer[..read] {
                        if byte == b'\r' || byte == b'\n' {
                            handle(&mut line);
                        } else {
                            line.push(byte);
                        }
                    }
                }
                handle(&mut line);
                finished(&open);
            });
        }
        // Git's exit: the exit code and when it happened.
        let exit: Arc<Mutex<Option<(i32, Instant)>>> = Arc::default();
        {
            let exit = exit.clone();
            std::thread::spawn(move || {
                let code = child.wait().ok().and_then(|status| status.code()).unwrap_or(-1);
                *exit.lock().unwrap() = Some((code, Instant::now()));
            });
        }

        let stopped = Arc::new(AtomicBool::new(false));
        let stopping: Arc<Mutex<Option<std::thread::JoinHandle<()>>>> = Arc::default();
        let registration = cancel.map(|cancel| {
            let (tracker, stopped, stopping, closed, exit) =
                (tracker.clone(), stopped.clone(), stopping.clone(), closed.clone(), exit.clone());
            cancel.on_cancel(move || {
                if exit.lock().unwrap().is_some() {
                    return; // Git has finished: there is nothing to stop
                }
                tracker.request_cancel(|| {
                    stopped.store(true, Ordering::SeqCst);
                    let stop = Stopping::begin(member);
                    *stopping.lock().unwrap() = Some(std::thread::spawn(move || stop.finish(&closed)));
                });
            })
        });

        // The calling thread hands the reports to the sink until Git has exited and its pipes are closed. A helper can
        // keep an inherited pipe open after Git exits; never wait for it beyond the grace period.
        let deliver = |progress: Progress| {
            if let Some(sink) = sink {
                sink(progress);
            }
        };
        let exit_code = loop {
            if let Ok(progress) = receiver.recv_timeout(Duration::from_millis(10)) {
                deliver(progress);
            }
            let finished = *exit.lock().unwrap();
            if let Some((code, at)) = finished {
                let wait = if stopped.load(Ordering::SeqCst) { process_tree::GRACE } else { PIPE_WAIT };
                if closed.is_set() || at.elapsed() >= wait {
                    break code;
                }
            }
        };
        for progress in receiver.try_iter() {
            deliver(progress);
        }
        drop(registration);
        let stop = stopping.lock().unwrap().take();
        if let Some(stop) = stop {
            let _ = stop.join();
        }
        observer::completed(args, started, exit_code);
        if stopped.load(Ordering::SeqCst) {
            return Ok(None);
        }
        let collected = output.lock().unwrap().take();
        if let Some((_, true)) = &collected {
            return Err(git_error("Git's output could not be read in full.", exit_code));
        }
        let stdout = collected.map(|(data, _)| String::from_utf8_lossy(&data).into_owned());
        let error = messages.lock().unwrap().clone();
        Ok(Some(GitResult { exit_code, output: stdout.unwrap_or_default(), error }))
    }

    /// Starts a long-lived read-only helper (binary standard streams; never takes optional locks).
    pub fn start_helper(&self, directory: &Path, args: &[String]) -> Result<std::process::Child> {
        self.start(directory, args, &RunOptions { helper: true, ..Default::default() })
    }

    /// C#: `Start`.
    fn start(&self, directory: &Path, args: &[String], options: &RunOptions) -> Result<std::process::Child> {
        // The one place every Git program of this library starts (run, stream, tracked runs, helpers): without a Git
        // program it records the attempt and refuses, before anything on disk is looked at.
        let Some(executable) = &self.executable else {
            let operation = operation_name(args);
            if std::env::var_os("SGD_CORE_TRACE").is_some() {
                eprintln!("  [refused] {operation}: {args:?}");
            }
            CLI_ATTEMPTS.fetch_add(1, Ordering::Relaxed);
            {
                let mut attempts = self.attempts.lock().unwrap();
                if attempts.len() < ATTEMPT_LIST_LIMIT {
                    attempts.push(operation.clone());
                }
            }
            return Err(unsupported_error(
                format!("do \"{operation}\""),
                "that part of Git is not built into Simple Git Desktop",
            ));
        };
        // Local commands (reads and writes, including hooks) start the real binary with the wrapper's environment
        // (Git for Windows' cmd\git.exe only prepares it), saving one process each. Network operations, credential
        // helpers and the version check keep the selected executable.
        let local = if uses_local_client(args, options.interactive) { self.local_client() } else { None };
        let mut command = Command::new(local.map(|l| &l.executable).unwrap_or(executable));
        command.current_dir(directory);
        command
            .stdin(if options.helper || options.input.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(if options.helper { Stdio::null() } else { Stdio::piped() });
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        #[cfg(unix)]
        {
            // The leader of its own group: stopping Git can then end everything it started (see `process_tree`).
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        command.args(["--no-pager", "-c", "color.ui=false", "-c", "core.quotepath=false"]);
        if options.literal_paths {
            command.arg("--literal-pathspecs");
        }
        command.args(args);

        // The instance's variables, then this command's.
        let mut set: Vec<(String, String)> = self.environment.clone();
        set.extend(options.environment.iter().cloned());
        for (key, value) in &set {
            command.env(key, value);
        }
        if let Some(client) = local {
            apply_wrapper_environment(&mut command, client, &set);
        }
        for variable in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_NAMESPACE",
            "GIT_PREFIX",
        ] {
            command.env_remove(variable);
        }
        if let Some(index) = &options.index_file {
            command.env("GIT_INDEX_FILE", index);
        }
        command.env("LC_ALL", "C");
        command.env("GIT_TERMINAL_PROMPT", "0");
        if !options.write {
            command.env("GIT_OPTIONAL_LOCKS", "0");
        }
        if !options.interactive {
            command.env("GCM_INTERACTIVE", "0");
        }
        let traced = |key: &OsStr| {
            let upper = key.to_string_lossy().to_ascii_uppercase();
            upper.starts_with("GIT_TRACE") || upper.starts_with("GCM_TRACE") || upper == "GIT_CURL_VERBOSE"
        };
        for (key, _) in std::env::vars_os() {
            if traced(&key) {
                command.env_remove(&key);
            }
        }
        for (key, _) in &set {
            if traced(OsStr::new(key)) {
                command.env_remove(key);
            }
        }
        let child = spawn_retrying_busy(&mut command)
            .map_err(|e| git_error(format!("Unable to start Git in {}. {}", directory.display(), e), -1))?;
        self.started.fetch_add(1, Ordering::Relaxed);
        observer::started(args);
        Ok(child)
    }
}

/// Starts the command, trying again a few times when Linux answers "Text file busy" (`ETXTBSY`): a program file that
/// was just written (a credential helper or a test's stand-in for Git) can still be open for writing in a child that
/// another thread of this process forked in the moment before it closed the file. The child closes it at its own exec,
/// so a short wait is enough. Other errors are returned at once.
fn spawn_retrying_busy(command: &mut Command) -> std::io::Result<Child> {
    const ETXTBSY: i32 = 26;
    let mut attempt = 0;
    loop {
        match command.spawn() {
            Err(error) if cfg!(target_os = "linux") && error.raw_os_error() == Some(ETXTBSY) && attempt < 5 => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(20 * attempt));
            }
            result => return result,
        }
    }
}

/// The standard output of a tracked command, collected by its reader thread: the bytes and whether the read failed
/// part-way (which the caller must not show as the whole answer).
type TrackedOutput = Arc<Mutex<Option<(Vec<u8>, bool)>>>;

/// A variable of `overrides` (the last one wins; names compare ignoring case on Windows), else of the process.
fn variable_in(overrides: &[(String, String)], key: &str) -> Option<String> {
    let same = |name: &str| if cfg!(windows) { name.eq_ignore_ascii_case(key) } else { name == key };
    overrides
        .iter()
        .rev()
        .find(|(name, _)| same(name))
        .map(|(_, value)| value.clone())
        .or_else(|| std::env::var(key).ok())
}

/// Only a clean end of stream completes an unterminated record. False means the consumer stopped.
fn read_records(
    reader: &mut impl Read,
    splitter: &mut Splitter,
    on_record: &mut dyn FnMut(String) -> bool,
) -> std::io::Result<bool> {
    let mut buffer = [0; 8192];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => return Ok(splitter.finish().is_none_or(on_record)),
            Ok(n) => {
                if !splitter.push(&buffer[..n]).into_iter().all(&mut *on_record) {
                    return Ok(false);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
}

/// Reads at most `limit` bytes. The third element is true when the read failed part-way: the data is then only what
/// arrived before the failure, and a caller that treats it as the whole output would report truncated Git data as
/// complete. A clean end of the stream is not a failure.
fn read_limited(reader: &mut impl Read, limit: usize) -> (Vec<u8>, bool, bool) {
    let mut data = Vec::new();
    let mut buffer = vec![0u8; 64 * 1024];
    let mut truncated = false;
    let mut failed = false;
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                failed = true;
                break;
            }
            Ok(read) => {
                let take = read.min(limit.saturating_sub(data.len()));
                data.extend_from_slice(&buffer[..take]);
                truncated |= take != read;
            }
        }
    }
    (data, truncated, failed)
}

/// Splits a byte stream into records (C#: `SplitOutputAsync` and `FinishSegment`). A record keeps at most `limit`
/// characters; the rest is dropped and the record ends with [`SHORTENED_LINE_MARKER`].
struct Splitter {
    delimiter: u8,
    limit: usize,
    keep_carriage_return: bool,
    record: Vec<u8>,
    truncated: bool,
}

impl Splitter {
    fn new(delimiter: u8, limit: usize, keep_carriage_return: bool) -> Splitter {
        Splitter { delimiter, limit, keep_carriage_return, record: Vec::new(), truncated: false }
    }

    /// The records completed by `data`.
    fn push(&mut self, data: &[u8]) -> Vec<String> {
        let mut records = Vec::new();
        // A character takes at most four bytes of UTF-8.
        let room = self.limit.saturating_mul(4);
        let mut rest = data;
        loop {
            let boundary = rest.iter().position(|&byte| byte == self.delimiter);
            let part = &rest[..boundary.unwrap_or(rest.len())];
            let take = part.len().min(room.saturating_sub(self.record.len()));
            self.record.extend_from_slice(&part[..take]);
            self.truncated |= take != part.len();
            match boundary {
                None => break,
                Some(at) => {
                    records.push(self.finish_segment());
                    rest = &rest[at + 1..];
                }
            }
        }
        records
    }

    /// The last record, when the stream did not end with a delimiter.
    fn finish(&mut self) -> Option<String> {
        if self.record.is_empty() && !self.truncated { None } else { Some(self.finish_segment()) }
    }

    fn finish_segment(&mut self) -> String {
        let bytes = std::mem::take(&mut self.record);
        let truncated = std::mem::take(&mut self.truncated);
        let mut text = String::from_utf8_lossy(&bytes).into_owned();
        if !self.keep_carriage_return && self.delimiter == b'\n' && text.ends_with('\r') {
            text.pop();
        }
        if text.chars().count() > self.limit {
            limit_field(&text, self.limit)
        } else if truncated {
            text + SHORTENED_LINE_MARKER
        } else {
            text
        }
    }
}

/// C#: `UsesLocalClient`: everything but the network commands, credential helpers and the version check.
fn uses_local_client(args: &[String], interactive: bool) -> bool {
    if interactive {
        return false;
    }
    let mut index = 0;
    while index < args.len() {
        if args[index] == "-c" {
            index += 2;
            continue;
        }
        return !matches!(
            args[index].as_str(),
            "--version"
                | "credential-manager"
                | "fetch"
                | "pull"
                | "push"
                | "clone"
                | "ls-remote"
                | "remote-https"
                | "submodule"
        );
    }
    false
}

/// What Git for Windows' git-wrapper sets before starting the real binary: MSYSTEM, MSYS=disable_pcon and PATH
/// starting with `<mingw>\bin`, `usr\bin` and `%HOME%\bin` (C#: `ApplyWrapperEnvironment`).
fn apply_wrapper_environment(command: &mut Command, client: &LocalClient, overrides: &[(String, String)]) {
    // The environment the command will have: its own variables first, then the process's.
    let variable = |key: &str| variable_in(overrides, key);
    let bin = client.executable.parent().unwrap_or(Path::new(""));
    let system = bin.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_ascii_uppercase());
    if variable("MSYSTEM").is_none()
        && let Some(system) = system
    {
        command.env("MSYSTEM", system);
    }
    if variable("MSYS").is_none() {
        command.env("MSYS", "disable_pcon");
    }
    let mut home = variable("HOME").filter(|h| !h.is_empty()).map(PathBuf::from);
    if home.is_none() {
        let drive = variable("HOMEDRIVE").unwrap_or_default();
        let path = variable("HOMEPATH").unwrap_or_default();
        let combined = format!("{drive}{path}");
        home = if !drive.is_empty() && !path.is_empty() && Path::new(&combined).is_dir() {
            Some(PathBuf::from(combined))
        } else {
            variable("USERPROFILE").map(PathBuf::from)
        };
    }
    let mut parts: Vec<PathBuf> = vec![bin.to_path_buf(), client.unix_bin.clone()];
    if let Some(home) = home {
        parts.push(home.join("bin"));
    }
    if let Some(path) = variable("PATH") {
        parts.extend(std::env::split_paths(&path));
    }
    if let Ok(joined) = std::env::join_paths(parts) {
        command.env("PATH", joined);
    }
}

fn find_local_client(path: &Path) -> Option<LocalClient> {
    if !cfg!(windows) {
        return None;
    }
    let commands = path.parent()?;
    let is_git_exe = path.file_name()?.to_string_lossy().eq_ignore_ascii_case("git.exe");
    let is_cmd = commands.file_name()?.to_string_lossy().eq_ignore_ascii_case("cmd");
    let root = commands.parent()?;
    if !is_git_exe || !is_cmd || !root.join("git-bash.exe").exists() {
        return None;
    }
    let unix_bin = root.join("usr").join("bin");
    MINGW_DIRECTORIES
        .iter()
        .map(|target| root.join(target).join("bin").join("git.exe"))
        .find(|p| p.exists())
        .map(|executable| LocalClient { executable, unix_bin })
}

/// Git for Windows' installation root for any of its three executables (C#: `GitInstallation.WindowsRoot`).
pub(crate) fn windows_root(executable: &Path) -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let directory = executable.parent()?;
    let name = directory.file_name()?.to_string_lossy().to_string();
    let lower = name.to_ascii_lowercase();
    let mut root = if lower == "cmd" || lower == "bin" { directory.parent().map(Path::to_path_buf) } else { None };
    if let (Some(r), true) = (&root, lower == "bin")
        && let Some(mingw) = r.file_name()
        && MINGW_DIRECTORIES.iter().any(|m| mingw.to_string_lossy().eq_ignore_ascii_case(m))
    {
        root = r.parent().map(Path::to_path_buf);
    }
    root.filter(|r| r.join("git-bash.exe").exists() && r.join("etc").is_dir())
}

/// C#: `Path.GetFullPath` (lexical: separators and `..` normalised, no symbolic links resolved).
pub(crate) fn full_path(path: impl AsRef<Path>) -> PathBuf {
    let path = path.as_ref();
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let text = absolute.to_string_lossy();
    if cfg!(windows) {
        let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
        PathBuf::from(text.replace('/', "\\"))
    } else {
        absolute
    }
}

/// Executable candidates in the order of `GitProcess.ExistingExecutables`.
pub(crate) fn existing_executables() -> Vec<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut candidates: Vec<PathBuf> = Vec::new();
    if cfg!(windows) {
        for dir in std::env::split_paths(&path) {
            let text = dir.to_string_lossy().trim().trim_matches('"').to_string();
            let dir = PathBuf::from(text);
            if dir.is_absolute() {
                candidates.push(dir.join("git.exe"));
            }
        }
        let mut homes: Vec<OsString> = Vec::new();
        for variable in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(home) = std::env::var_os(variable) {
                homes.push(home);
            }
        }
        for home in homes {
            candidates.push(PathBuf::from(home).join("Git").join("cmd").join("git.exe"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            candidates.push(PathBuf::from(local).join("Programs").join("Git").join("cmd").join("git.exe"));
        }
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            candidates.push(
                PathBuf::from(profile)
                    .join("scoop")
                    .join("apps")
                    .join("git")
                    .join("current")
                    .join("cmd")
                    .join("git.exe"),
            );
        }
    } else {
        let xcode = [
            "/Library/Developer/CommandLineTools/usr/bin/git",
            "/Applications/Xcode.app/Contents/Developer/usr/bin/git",
        ];
        let mut directories: Vec<PathBuf> = std::env::split_paths(&path).filter(|d| d.is_absolute()).collect();
        for fixed in
            ["/usr/bin", "/usr/local/bin", "/opt/homebrew/bin", "/home/linuxbrew/.linuxbrew/bin", "/opt/local/bin"]
        {
            directories.push(PathBuf::from(fixed));
        }
        for directory in directories {
            let candidate = directory.join("git");
            if cfg!(target_os = "macos") && candidate == Path::new("/usr/bin/git") {
                candidates.extend(xcode.iter().map(PathBuf::from));
            } else {
                candidates.push(candidate);
            }
        }
        if cfg!(target_os = "macos") {
            candidates.extend(xcode.iter().map(PathBuf::from));
        }
    }
    let mut seen: Vec<String> = Vec::new();
    candidates
        .into_iter()
        .filter(|p| {
            let key =
                if cfg!(windows) { p.to_string_lossy().to_ascii_lowercase() } else { p.to_string_lossy().to_string() };
            if seen.contains(&key) {
                false
            } else {
                seen.push(key);
                true
            }
        })
        .filter(|p| p.is_file())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Error, ErrorKind, Read};

    /// A reader that hands over `given` bytes and then fails, as a pipe whose writer died mid-answer would.
    struct FailsAfter {
        given: &'static [u8],
        sent: usize,
    }

    impl Read for FailsAfter {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let left = self.given.len() - self.sent;
            if left == 0 {
                return Err(Error::new(ErrorKind::BrokenPipe, "the writer went away"));
            }
            let take = left.min(buf.len());
            buf[..take].copy_from_slice(&self.given[self.sent..self.sent + take]);
            self.sent += take;
            Ok(take)
        }
    }

    #[test]
    fn a_failed_stream_never_emits_an_unfinished_record() {
        let mut reader = FailsAfter { given: b"one\npart", sent: 0 };
        let mut rows = Vec::new();
        let result = read_records(&mut reader, &mut Splitter::new(b'\n', 100, false), &mut |line| {
            rows.push(line);
            true
        });
        assert_eq!(result.unwrap_err().kind(), ErrorKind::BrokenPipe);
        assert_eq!(rows, ["one"]);

        let mut clean = &b"one\nlast"[..];
        let completed = read_records(&mut clean, &mut Splitter::new(b'\n', 100, false), &mut |line| {
            rows.push(line);
            true
        })
        .unwrap();
        assert!(completed);
        assert_eq!(rows, ["one", "one", "last"]);
    }

    #[test]
    fn a_read_that_fails_part_way_is_reported_and_not_as_the_end_of_the_output() {
        let (data, truncated, failed) = read_limited(&mut FailsAfter { given: b"abcd", sent: 0 }, 1024);
        assert_eq!(data, b"abcd");
        assert!(!truncated);
        assert!(failed, "a failed read must not look like a clean end of the stream");

        let (data, truncated, failed) = read_limited(&mut FailsAfter { given: b"abcd", sent: 0 }, 2);
        assert_eq!(data, b"ab");
        assert!(truncated);
        assert!(failed);

        let (data, truncated, failed) = read_limited(&mut &b"abcd"[..], 1024);
        assert_eq!(data, b"abcd");
        assert!(!truncated);
        assert!(!failed);
    }
}
