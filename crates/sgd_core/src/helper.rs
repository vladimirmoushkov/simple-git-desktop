//! A long-lived `git diff-tree --stdin` process and the pool that keeps one warm per repository (ports of
//! `GitHelpers.cs` `GitHelper`/`DiffTreeHelper` and `GitHelperPool.cs`). A commit's file list then costs one request on
//! a pipe, not a process start. Any trouble (a dead process, a timeout, an unexpected record) kills the helper; the
//! caller falls back to another route.

use crate::Git;
use crate::model::RepositoryLocation;
use crate::native::{file_stamp, same_path};
use crate::process::full_path;
use std::collections::HashMap;
use std::io::Write;
use std::process::{Child, ChildStdin};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_PER_KIND: usize = 2;
const IDLE_LIFETIME: Duration = Duration::from_secs(30);
const RETRY_AFTER_FAILURE: Duration = Duration::from_secs(60);
pub(crate) const DIFF_TREE_ARGUMENTS: [&str; 8] =
    ["diff-tree", "--stdin", "-r", "-z", "-M", "-l500", "--root", "--always"];

/// A helper could not answer (not started, died, timed out, protocol error). The caller uses another route.
#[derive(Debug)]
pub(crate) struct Unavailable;

type Answer<T> = Result<T, Unavailable>;

/// One changed file as diff-tree reports it.
#[derive(Debug, Clone)]
pub(crate) struct RawChange {
    pub source_mode: String,
    pub target_mode: String,
    pub status: char,
    pub path: String,
    pub old_path: Option<String>,
}

/// Helper processes of this process that have not been stopped yet, across every `Git` instance (C#:
/// `HelperRegistry.Count`).
pub(crate) static RUNNING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub(crate) struct DiffTreeHelper {
    child: Child,
    input: Option<ChildStdin>,
    output: Receiver<Vec<u8>>,
    buffer: Vec<u8>,
    start: usize,
    stamp: String,
    last_use: Instant,
    sequence: u64,
    broken: bool,
}

impl DiffTreeHelper {
    fn start(git: &Git, directory: &std::path::Path, stamp: String) -> Option<DiffTreeHelper> {
        let args: Vec<String> = DIFF_TREE_ARGUMENTS.iter().map(|a| (*a).to_string()).collect();
        // Run inside the Git directory: object reads need no checkout, and a process whose working directory is inside
        // a linked worktree would keep that folder from being moved or removed.
        let mut child = git.inner.process.start_helper(directory, &args).ok()?;
        let (Some(input), Some(mut stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        };
        RUNNING.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (sender, output) = channel();
        // Pipe reads cannot time out; a thread pumps the output so that the request can wait with a deadline.
        std::thread::spawn(move || {
            use std::io::Read;
            let mut chunk = vec![0u8; 64 * 1024];
            loop {
                match stdout.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => {
                        if sender.send(chunk[..read].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        Some(DiffTreeHelper {
            child,
            input: Some(input),
            output,
            buffer: Vec::new(),
            start: 0,
            stamp,
            last_use: Instant::now(),
            sequence: 0,
            broken: false,
        })
    }

    fn is_usable(&mut self) -> bool {
        !self.broken && matches!(self.child.try_wait(), Ok(None))
    }

    fn fill(&mut self, deadline: Instant) -> Answer<()> {
        if self.start == self.buffer.len() {
            self.buffer.clear();
            self.start = 0;
        } else if self.start > 64 * 1024 {
            self.buffer.drain(..self.start);
            self.start = 0;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        match self.output.recv_timeout(remaining) {
            Ok(chunk) => {
                self.buffer.extend_from_slice(&chunk);
                Ok(())
            }
            Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => Err(Unavailable),
        }
    }

    fn peek(&mut self, deadline: Instant) -> Answer<u8> {
        while self.start == self.buffer.len() {
            self.fill(deadline)?;
        }
        Ok(self.buffer[self.start])
    }

    /// Bytes up to (not including) `delimiter`, which is consumed; an oversized record is a protocol error.
    fn read_until(&mut self, delimiter: u8, limit: usize, deadline: Instant) -> Answer<Vec<u8>> {
        let mut collected = Vec::new();
        loop {
            while self.start == self.buffer.len() {
                self.fill(deadline)?;
            }
            let window = &self.buffer[self.start..];
            let found = window.iter().position(|b| *b == delimiter);
            let take = found.unwrap_or(window.len());
            if collected.len() + take > limit {
                return Err(Unavailable);
            }
            collected.extend_from_slice(&window[..take]);
            self.start += take;
            if found.is_some() {
                self.start += 1;
                return Ok(collected);
            }
        }
    }

    /// The changes of `commit` against `parent`, or against the empty tree for a root commit. Each request is followed
    /// by a line that is not an object ID; diff-tree echoes such lines verbatim and flushes, which ends the response.
    pub fn changes(&mut self, commit: &str, parent: Option<&str>) -> Answer<Vec<RawChange>> {
        let result = self.exchange(commit, parent);
        if result.is_err() {
            self.broken = true;
        } else {
            self.last_use = Instant::now();
        }
        result
    }

    fn exchange(&mut self, commit: &str, parent: Option<&str>) -> Answer<Vec<RawChange>> {
        if !self.is_usable() {
            return Err(Unavailable);
        }
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        self.sequence += 1;
        let sentinel = format!("#simplegit-{}", self.sequence);
        let request = match parent {
            None => format!("{commit}\n{sentinel}\n"),
            Some(parent) => format!("{commit} {parent}\n{sentinel}\n"),
        };
        let input = self.input.as_mut().ok_or(Unavailable)?;
        input.write_all(request.as_bytes()).and_then(|_| input.flush()).map_err(|_| Unavailable)?;
        let header = String::from_utf8_lossy(&self.read_until(0, 128, deadline)?).into_owned();
        if !header.eq_ignore_ascii_case(commit) {
            return Err(Unavailable);
        }
        let mut changes = Vec::new();
        loop {
            match self.peek(deadline)? {
                b'#' => {
                    let echo = String::from_utf8_lossy(&self.read_until(b'\n', 128, deadline)?).into_owned();
                    return if echo == sentinel { Ok(changes) } else { Err(Unavailable) };
                }
                b':' => {}
                _ => return Err(Unavailable),
            }
            // ":<src mode> <dst mode> <src id> <dst id> <status>\0<path>\0[<path>\0]"
            let record = String::from_utf8_lossy(&self.read_until(0, 256, deadline)?).into_owned();
            let fields: Vec<&str> = record.split(' ').collect();
            if fields.len() != 5 || fields[4].is_empty() {
                return Err(Unavailable);
            }
            let first = String::from_utf8_lossy(&self.read_until(0, 1 << 20, deadline)?).into_owned();
            let status = fields[4].chars().next().unwrap();
            let (source_mode, target_mode) = (fields[0][1..].to_string(), fields[1].to_string());
            if status == 'R' || status == 'C' {
                let second = String::from_utf8_lossy(&self.read_until(0, 1 << 20, deadline)?).into_owned();
                changes.push(RawChange { source_mode, target_mode, status, path: second, old_path: Some(first) });
            } else {
                changes.push(RawChange { source_mode, target_mode, status, path: first, old_path: None });
            }
        }
    }
}

impl Drop for DiffTreeHelper {
    fn drop(&mut self) {
        self.stop();
        RUNNING.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

impl DiffTreeHelper {
    fn stop(&mut self) {
        if !self.broken {
            // Closing standard input ends the batch loop; Git exits by itself.
            drop(self.input.take());
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                if matches!(self.child.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

#[derive(Default)]
struct Slot {
    common: String,
    idle: Vec<DiffTreeHelper>,
    in_use: usize,
    failed_at: Option<Instant>,
}

#[derive(Default)]
struct State {
    slots: HashMap<String, Slot>,
    disposed: bool,
    sweeper: bool,
}

/// At most two helpers per repository, one request at a time each, closed after 30 s without use, when the repository
/// is released, and when a file Git reads once per process changes (configuration, alternates, grafts, shallow, packed
/// refs, replace refs). A helper that fails is replaced once; if the replacement fails too the caller is told to use a
/// new process, and no helper is tried for a minute.
pub(crate) struct HelperPool {
    shared: std::sync::Arc<Shared>,
}

struct Shared {
    state: Mutex<State>,
    capacity: Condvar,
    wake: Condvar,
    started: std::sync::atomic::AtomicUsize,
}

fn key(location: &RepositoryLocation) -> String {
    full_path(&location.git_directory).to_string_lossy().trim_end_matches(['\\', '/']).to_string()
}

fn common(location: &RepositoryLocation) -> String {
    full_path(&location.common_directory).to_string_lossy().trim_end_matches(['\\', '/']).to_string()
}

/// Files Git reads once per process; a change retires the helper.
fn stamp(git: &Git, location: &RepositoryLocation) -> String {
    let mut files = vec![
        location.common_directory.join("config"),
        location.git_directory.join("config.worktree"),
        location.common_directory.join("objects").join("info").join("alternates"),
        location.common_directory.join("info").join("grafts"),
        location.common_directory.join("shallow"),
        location.common_directory.join("packed-refs"),
        location.common_directory.join("refs").join("replace"),
    ];
    files.extend(git.shared_config_files());
    files.iter().map(|f| file_stamp(f)).collect::<Vec<_>>().join("|")
}

impl HelperPool {
    pub fn new() -> Self {
        HelperPool {
            shared: std::sync::Arc::new(Shared {
                state: Mutex::new(State::default()),
                capacity: Condvar::new(),
                wake: Condvar::new(),
                started: Default::default(),
            }),
        }
    }

    /// Helpers started so far.
    pub fn started(&self) -> usize {
        self.shared.started.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// True when an idle helper is running for the repository (no start cost).
    pub fn is_warm(&self, location: &RepositoryLocation) -> bool {
        let mut state = self.shared.state.lock().unwrap();
        state.slots.get_mut(&key(location)).is_some_and(|slot| slot.idle.iter_mut().any(|h| h.is_usable()))
    }

    /// Runs `use_helper` on a helper, starting one if needed. None when no helper could answer (the caller then uses a
    /// new Git process).
    pub fn try_use<R>(
        &self,
        git: &Git,
        location: &RepositoryLocation,
        use_helper: impl Fn(&mut DiffTreeHelper) -> Answer<R>,
    ) -> Option<R> {
        let slot_key = key(location);
        let stamp = stamp(git, location);
        let mut found: Option<DiffTreeHelper> = None;
        let mut stale: Vec<DiffTreeHelper> = Vec::new();
        {
            let mut state = self.shared.state.lock().unwrap();
            if state.disposed {
                return None;
            }
            let slot = state
                .slots
                .entry(slot_key.clone())
                .or_insert_with(|| Slot { common: common(location), ..Default::default() });
            if slot.failed_at.is_some_and(|at| at.elapsed() < RETRY_AFTER_FAILURE) {
                return None;
            }
            while state.slots.get(&slot_key).map(|s| s.in_use).unwrap_or(0) >= MAX_PER_KIND {
                state = self.shared.capacity.wait(state).unwrap();
                if state.disposed {
                    return None;
                }
            }
            let slot = state.slots.get_mut(&slot_key)?;
            slot.in_use += 1;
            // Take: newest first; keep one usable helper with the current stamp, retire the others.
            while let Some(mut helper) = slot.idle.pop() {
                if found.is_none() && helper.is_usable() && helper.stamp == stamp {
                    found = Some(helper);
                } else {
                    stale.push(helper);
                }
            }
        }
        drop(stale);

        for _ in 0..2 {
            let Some(mut helper) = found.take().or_else(|| self.start(git, location, &stamp)) else { break };
            match use_helper(&mut helper) {
                Ok(result) => {
                    self.give_back(&slot_key, Some(helper));
                    return Some(result);
                }
                Err(Unavailable) => {
                    helper.broken = true;
                    drop(helper);
                }
            }
        }
        {
            let mut state = self.shared.state.lock().unwrap();
            if let Some(slot) = state.slots.get_mut(&slot_key) {
                slot.failed_at = Some(Instant::now());
            }
        }
        self.give_back(&slot_key, None);
        None
    }

    fn start(&self, git: &Git, location: &RepositoryLocation, stamp: &str) -> Option<DiffTreeHelper> {
        let helper = DiffTreeHelper::start(git, &location.git_directory, stamp.to_string())?;
        self.shared.started.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.start_sweeper();
        Some(helper)
    }

    fn give_back(&self, slot_key: &str, helper: Option<DiffTreeHelper>) {
        let mut rejected = None;
        {
            let mut state = self.shared.state.lock().unwrap();
            let disposed = state.disposed;
            if let Some(slot) = state.slots.get_mut(slot_key) {
                slot.in_use = slot.in_use.saturating_sub(1);
                if let Some(mut helper) = helper {
                    if !disposed && helper.is_usable() {
                        slot.idle.push(helper);
                    } else {
                        rejected = Some(helper);
                    }
                }
            } else {
                rejected = helper;
            }
        }
        self.shared.capacity.notify_all();
        drop(rejected);
    }

    /// Stops the helpers of every checkout of one repository (when the UI closes it).
    pub fn release(&self, location: &RepositoryLocation) {
        let target = common(location);
        let mut closing = Vec::new();
        {
            let mut state = self.shared.state.lock().unwrap();
            for slot in state.slots.values_mut() {
                if same_path(std::path::Path::new(&slot.common), std::path::Path::new(&target)) {
                    closing.append(&mut slot.idle);
                    slot.failed_at = None;
                }
            }
        }
        drop(closing);
    }

    fn start_sweeper(&self) {
        {
            let mut state = self.shared.state.lock().unwrap();
            if state.sweeper {
                return;
            }
            state.sweeper = true;
        }
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            let mut state = shared.state.lock().unwrap();
            loop {
                let (next, _) = shared.wake.wait_timeout(state, IDLE_LIFETIME).unwrap();
                state = next;
                if state.disposed {
                    return;
                }
                let mut closing = Vec::new();
                for slot in state.slots.values_mut() {
                    let mut index = 0;
                    while index < slot.idle.len() {
                        if !slot.idle[index].is_usable() || slot.idle[index].last_use.elapsed() >= IDLE_LIFETIME {
                            closing.push(slot.idle.remove(index));
                        } else {
                            index += 1;
                        }
                    }
                }
                if !closing.is_empty() {
                    // Closing waits for the process: not under the lock.
                    drop(state);
                    drop(closing);
                    state = shared.state.lock().unwrap();
                }
            }
        });
    }
}

impl Drop for HelperPool {
    fn drop(&mut self) {
        let mut closing = Vec::new();
        {
            let mut state = self.shared.state.lock().unwrap();
            state.disposed = true;
            for slot in state.slots.values_mut() {
                closing.append(&mut slot.idle);
            }
        }
        self.shared.wake.notify_all();
        self.shared.capacity.notify_all();
        drop(closing);
    }
}

impl std::fmt::Debug for HelperPool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HelperPool")
    }
}
