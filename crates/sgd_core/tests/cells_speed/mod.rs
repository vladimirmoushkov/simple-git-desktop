//! What the `*_speed.rs` cells of one operation share: interleaved pairs, Git as the app started it, a generated
//! repository and the comparison of the two copies. A test file includes `common`, `support` and then this module.
//!
//! One pair is the operation once by Git and once by the engine, each in its own copy of one generated repository.
//! Who goes first alternates (A B B A), so that a load that drifts slows both alike. One warm-up pair is not counted.
//! `SGD_SPEED_REPS` sets the counted pairs (9, made odd), `SGD_SPEED_FILES` replaces a cell's sizes by one size,
//! `SGD_GIT_EXE` is the Git program that is timed (default: the test Git) and `SGD_SPEED_MAX`, when set, is the
//! largest ratio of ours to Git's that passes. A run with fewer than 9 pairs says that it is not a measurement.
//!
//! Timed: for Git, from the start of the Git process to its end with its output drained (a process start is part of
//! what the app replaced); for the engine, the one call of `sgd_core`. Not timed: building the repositories, bringing
//! both copies into the state before the operation, making the engine instance and opening the location (the app holds
//! both already), and comparing the copies. The engine instance is new in every pair, so nothing it cached in the pair
//! before helps it.
//!
//! On Windows the timed Git has `core.fscache=true`, as the installer of Git for Windows sets it: the comparison is with the
//! Git that a person has, and without that setting it is slower. [`git_read`] gives it; `common/as_installed.rs` says how.
#![allow(dead_code)]

use super::common;
use super::support::*;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// The counted pairs: an odd number.
pub fn pairs() -> usize {
    env_usize("SGD_SPEED_REPS", 9) | 1
}

/// The cell's `(files, changed)` sizes, or the one size `SGD_SPEED_FILES` asks for (with the first `changed`).
pub fn sizes(default: &[(usize, usize)]) -> Vec<(usize, usize)> {
    match std::env::var("SGD_SPEED_FILES").ok().and_then(|v| v.parse::<usize>().ok()) {
        // (probe: `SGD_SPEED_CHANGED`, how many of them change)
        Some(files) => vec![(files, env_usize("SGD_SPEED_CHANGED", default[0].1).min(files))],
        None => default.to_vec(),
    }
}

/// One operation that is measured.
pub trait Case {
    /// Brings both copies into the same state before the operation. Not timed.
    fn prepare(&mut self, pair: usize);
    /// The operation by Git. Timed.
    fn git(&mut self, pair: usize);
    /// The operation by the engine. Timed.
    fn ours(&mut self, pair: usize);
    /// Panics unless both copies are in the same state now. Not timed.
    fn check(&mut self, pair: usize);
    /// After the last pair. Not timed.
    fn finish(&mut self) {}
}

fn timed(run: impl FnOnce()) -> Duration {
    let started = Instant::now();
    run();
    started.elapsed()
}

fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}

/// Runs the pairs, prints the `EVIDENCE|speed ...` line and returns the ratio of the medians, ours to Git's.
pub fn measure(name: &str, detail: &str, case: &mut dyn Case) -> f64 {
    let counted = pairs();
    let (mut git, mut ours) = (Vec::new(), Vec::new());
    for pair in 0..=counted {
        case.prepare(pair);
        let (git_time, our_time) = if pair % 2 == 1 {
            let first = timed(|| case.git(pair));
            (first, timed(|| case.ours(pair)))
        } else {
            let first = timed(|| case.ours(pair));
            (timed(|| case.git(pair)), first)
        };
        case.check(pair);
        if pair > 0 {
            git.push(git_time);
            ours.push(our_time);
        }
    }
    case.finish();
    git.sort();
    ours.sort();
    let (g, o) = (ms(git[counted / 2]), ms(ours[counted / 2]));
    let ratio = o / g;
    let note = if counted < 9 { " (functional run, not a measurement)" } else { "" };
    evidence(
        &format!("speed {name}"),
        format!(
            "{detail} pairs={counted} git_ms={g:.1} ours_ms={o:.1} ratio={ratio:.2} git_range={:.1}-{:.1} \
             ours_range={:.1}-{:.1}{note}",
            ms(git[0]),
            ms(git[counted - 1]),
            ms(ours[0]),
            ms(ours[counted - 1]),
        ),
    );
    ratio
}

/// Fails the test when `SGD_SPEED_MAX` is set and a ratio is above it (after every line was printed).
pub fn verdict(ratios: &[f64]) {
    let Some(limit) = std::env::var("SGD_SPEED_MAX").ok().and_then(|v| v.parse::<f64>().ok()) else { return };
    let worst = ratios.iter().copied().fold(0.0, f64::max);
    assert!(worst <= limit, "the slowest ratio to Git was {worst:.2}, the limit is {limit}");
}

pub fn git_program() -> PathBuf {
    std::env::var_os("SGD_GIT_EXE").map_or_else(common::git_executable, PathBuf::from)
}

/// One Git process as the app started it for a write: the isolated configuration, the dates of `time`, its output
/// drained. Panics with Git's words when it fails.
pub fn git_op(dir: &Path, time: i64, args: &[&str], input: Option<&[u8]>) {
    git_read(dir, time, args, input);
}

/// As [`git_op`], and what Git printed.
pub fn git_read(dir: &Path, time: i64, args: &[&str], input: Option<&[u8]>) -> Vec<u8> {
    assert!(dir.is_absolute() && dir.starts_with(std::env::temp_dir()), "not a temporary folder: {dir:?}");
    let mut command = Command::new(git_program());
    command.arg("-C").arg(dir).args(args).current_dir(dir).env("LC_ALL", "C").env("GIT_TERMINAL_PROMPT", "0");
    command.env_remove("GIT_OPTIONAL_LOCKS");
    if let Some(above) = std::env::temp_dir().parent() {
        command.env("GIT_CEILING_DIRECTORIES", above);
    }
    for (name, value) in base_variables().into_iter().chain(dated(time)) {
        command.env(name, value);
    }
    command.envs(common::as_installed::variables().iter().cloned());
    command.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() });
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().expect("start git");
    if let Some(input) = input {
        child.stdin.take().expect("stdin").write_all(input).expect("write to git");
    }
    let output = child.wait_with_output().expect("wait for git");
    assert!(output.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&output.stderr));
    output.stdout
}

pub fn path_of(file: usize) -> String {
    format!("dir{:03}/sub{}/file{:05}.txt", file / 100, file % 3, file)
}

pub fn text_of(file: usize, version: usize) -> String {
    let mut text = String::new();
    for line in 0..8 {
        text.push_str(&format!("file {file} version {version} line {line}: the quick brown fox jumps over the dog\n"));
    }
    text
}

/// Gives the files `range` the content of `version`.
pub fn change(dir: &Path, range: std::ops::Range<usize>, version: usize) {
    for file in range {
        write(dir, &path_of(file), &text_of(file, version));
    }
}

/// Feeds `stream` to `git fast-import` in `dir` (a repository of the sandbox).
pub fn fast_import(dir: &Path, stream: &[u8]) {
    let mut command = common::command();
    command.current_dir(dir).args(["fast-import", "--quiet", "--done"]).stdin(Stdio::piped());
    for (name, value) in base_variables() {
        command.env(name, value);
    }
    let mut child = command.spawn().expect("start fast-import");
    child.stdin.take().expect("stdin").write_all(stream).expect("write to fast-import");
    assert!(child.wait().expect("wait for fast-import").success());
}

/// One `commit` record for [`fast_import`]: the files `changed` get the content of `version`.
pub fn import_commit(stream: &mut Vec<u8>, time: i64, parent: Option<&str>, changed: &[usize], version: usize) {
    stream.extend_from_slice(
        format!(
            "commit refs/heads/main\ncommitter Fixture Committer <committer@example.com> {time} +0000\ndata 1\nc\n"
        )
        .as_bytes(),
    );
    if let Some(parent) = parent {
        stream.extend_from_slice(format!("from {parent}\n").as_bytes());
    }
    for &file in changed {
        let text = text_of(file, version);
        stream
            .extend_from_slice(format!("M 100644 inline {}\ndata {}\n{text}\n", path_of(file), text.len()).as_bytes());
    }
}

/// As [`fast_import`] for a history too large to hold at once: `write_stream` writes the records, `done` follows.
pub fn fast_import_stream(dir: &Path, write_stream: impl FnOnce(&mut dyn Write)) {
    let mut command = common::command();
    command.current_dir(dir).args(["fast-import", "--quiet", "--done"]).stdin(Stdio::piped());
    for (name, value) in base_variables() {
        command.env(name, value);
    }
    let mut child = command.spawn().expect("start fast-import");
    let mut input = std::io::BufWriter::new(child.stdin.take().expect("stdin"));
    write_stream(&mut input);
    input.write_all(b"done\n").and_then(|()| input.flush()).expect("write to fast-import");
    drop(input);
    assert!(child.wait().expect("wait for fast-import").success());
}

/// One `commit` record on `main` for [`fast_import_stream`]; `changes` are its file lines ([`inline`], `R a b`).
pub fn record(stream: &mut dyn Write, time: i64, changes: &str) {
    write!(
        stream,
        "commit refs/heads/main\ncommitter Fixture Committer <committer@example.com> {time} +0000\ndata 1\nc\n{changes}\n"
    )
    .expect("write to fast-import");
}

/// The line of a [`record`] that gives `path` the content `text`.
pub fn inline(path: &str, text: &str) -> String {
    format!("M 100644 inline {path}\ndata {}\n{text}\n", text.len())
}

/// A repository whose history `write_stream` gives, `main` checked out.
pub fn build_history(dir: &Path, write_stream: impl FnOnce(&mut dyn Write)) {
    std::fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "-q", "--initial-branch=main"]);
    configure(dir);
    fast_import_stream(dir, write_stream);
    git_ok(dir, &["checkout", "-q", "-f", "main"]);
    settle(dir);
}

fn configure(dir: &Path) {
    git_ok(dir, &["config", "user.name", COMMITTER.0]);
    git_ok(dir, &["config", "user.email", COMMITTER.1]);
    git_ok(dir, &["config", "core.autocrlf", "false"]);
}

/// A repository of `files` tracked files (100 to a folder) and `history` further commits of 10 files each, `main`
/// checked out. The same call gives the same object ids in every folder.
pub fn build_repository(dir: &Path, files: usize, history: usize) {
    std::fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "-q", "--initial-branch=main"]);
    configure(dir);
    let mut stream = Vec::new();
    let all: Vec<usize> = (0..files).collect();
    import_commit(&mut stream, T0, None, &all, 0);
    for n in 0..history {
        let changed: Vec<usize> = (0..10.min(files)).map(|k| (n * 37 + k * 101) % files).collect();
        import_commit(&mut stream, T0 + 1 + n as i64, None, &changed, n + 1);
    }
    stream.extend_from_slice(b"done\n");
    fast_import(dir, &stream);
    git_ok(dir, &["checkout", "-q", "-f", "main"]);
    settle(dir);
}

/// Waits until the files are older than the index and refreshes it, as in a checkout that was not written this second.
pub fn settle(dir: &Path) {
    std::thread::sleep(Duration::from_millis(1100));
    git_ok(dir, &["update-index", "-q", "--refresh"]);
}

/// Two copies built by the same recipe: `git/repo` for Git and `ours/repo` for the engine.
pub struct Twins {
    pub sandbox: Sandbox,
    pub git: PathBuf,
    pub ours: PathBuf,
}

impl Twins {
    pub fn new(name: &str, build: impl Fn(&Path)) -> Twins {
        let sandbox = Sandbox::new(name);
        let (git, ours) = (sandbox.path("git").join("repo"), sandbox.path("ours").join("repo"));
        build(&git);
        build(&ours);
        Twins { sandbox, git, ours }
    }

    pub fn repository(name: &str, files: usize, history: usize) -> Twins {
        Twins::new(name, |dir| build_repository(dir, files, history))
    }

    pub fn both(&self, run: impl Fn(&Path)) {
        run(&self.git);
        run(&self.ours);
    }

    /// `text` of one copy with that copy's own folder written as `<side>`.
    pub fn neutral(&self, side: &Path, text: &str) -> String {
        let parent = side.parent().expect("a copy has a parent").display().to_string();
        text.replace(&parent.replace('\\', "\\\\"), "<side>")
            .replace(&parent, "<side>")
            .replace(&parent.replace('\\', "/"), "<side>")
    }

    /// Everything [`snapshot`] lists (HEAD, refs, index, status, configuration, files, reflogs) is the same in both.
    pub fn assert_same(&self, what: &str) {
        self.assert_texts(what, &snapshot(&self.git), &snapshot(&self.ours));
    }

    /// As [`Twins::assert_same`] without the reflogs, for an operation whose plain Git command words them otherwise.
    pub fn assert_same_without_reflogs(&self, what: &str) {
        let cut = |dir: &Path| {
            let text = snapshot(dir);
            text.split("-- reflogs\n").next().unwrap_or_default().to_string()
        };
        self.assert_texts(what, &cut(&self.git), &cut(&self.ours));
    }

    pub fn assert_texts(&self, what: &str, git: &str, ours: &str) {
        let (git, ours) = (self.neutral(&self.git, git), self.neutral(&self.ours, ours));
        if git != ours {
            let differing: Vec<String> = git
                .lines()
                .zip(ours.lines())
                .filter(|(a, b)| a != b)
                .take(20)
                .map(|(a, b)| format!("git:  {a}\nours: {b}"))
                .collect();
            panic!(
                "{what}: ours differs from Git's ({} and {} lines)\n{}",
                git.lines().count(),
                ours.lines().count(),
                scrub(&differing.join("\n"))
            );
        }
    }

    /// The engine's copy is sound after the last pair.
    pub fn fsck(&self) {
        git_ok(&self.ours, &["fsck", "--strict", "--no-dangling", "--no-progress"]);
    }
}
