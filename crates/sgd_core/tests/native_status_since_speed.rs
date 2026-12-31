//! Section 8 of the artifacts design note "speedup-native": how long the built-in engine's status takes next to
//! `git status` with Git's own speed-ups on (`core.fsmonitor=true` with its daemon warmed, where this Git has one, and
//! `core.untrackedCache=true`), in a checkout of 100,000 tracked files of 1-4 KB in about 6,000 folders (depth 1-6),
//! 20,000 ignored files in `target/` and 2 submodules of 2,000 files. Git and ours each have their own copy, changed
//! alike; ours is given the paths of each change, as the watch hands them over (`Git::status_since`).
//!
//! Cases: no change; 1 file modified; 100 files modified in 10 folders; a new folder of 1,000 untracked files; a
//! `.gitignore` edited; 5,000 files changed by another program's switch; the first status after start. Each turn
//! measures Git, ours and our full scan, in alternating order. `SGD_SPEED_REPS` sets the turns (9), `SGD_STATUS_FILES`
//! the tracked files (100,000), `SGD_SPEED_MAX` the largest ratio of ours to Git's that passes (1.0). Each case prints
//! an `EVIDENCE|speed status|...` line with the medians and their ratio; the memory line gives the process's private
//! bytes before and after the first scan. The fixture (about 1 GB for both copies) is refused below 40 GB free and
//! deleted at the end.
//!
//! Run through the build slot with SGD_MEASURE=1, from 19:00 to 06:45:
//! `--ignored --nocapture --exact status_since_is_not_slower_than_git_with_its_speed_ups`.

#![allow(clippy::type_complexity)]

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::{Git, RepositoryLocation, WatchJournal};
use std::io::Write;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};
use support::*;

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// The folder of tracked file `file`: about 6,000 folders, 1 to 6 deep.
fn folder_of(file: usize) -> String {
    let folder = file / 17;
    let mut parts: Vec<String> = (0..folder % 6).map(|level| format!("l{level}{}", (folder >> level) % 4)).collect();
    parts.push(format!("f{folder:04}"));
    parts.join("/")
}

fn path_of(file: usize) -> String {
    format!("{}/file{file:06}.txt", folder_of(file))
}

/// 1 to 4 KB of text; `version` changes every line.
fn text_of(file: usize, version: usize) -> String {
    let size = 1024 + (file * 37) % 3072;
    let line = format!("file {file} version {version}: the quick brown fox jumps over the lazy dog\n");
    line.repeat(size / line.len() + 1)
}

/// A repository of `files` files on `main`, made with `fast-import`, checked out.
fn import(dir: &Path, files: usize, name: &dyn Fn(usize) -> String) {
    std::fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(dir, &["config", "user.name", COMMITTER.0]);
    git_ok(dir, &["config", "user.email", COMMITTER.1]);
    git_ok(dir, &["config", "core.autocrlf", "false"]);
    let mut stream: Vec<u8> = Vec::new();
    for file in 0..files {
        let text = text_of(file, 0);
        stream.extend_from_slice(format!("blob\nmark :{}\ndata {}\n{text}\n", file + 1, text.len()).as_bytes());
    }
    let ignore = "target/\n*.log\n";
    stream.extend_from_slice(format!("blob\nmark :{}\ndata {}\n{ignore}\n", files + 1, ignore.len()).as_bytes());
    stream.extend_from_slice(
        format!(
            "commit refs/heads/main\nmark :{}\ncommitter {} <{}> {T0} +0000\ndata 1\nc\n",
            files + 2,
            COMMITTER.0,
            COMMITTER.1
        )
        .as_bytes(),
    );
    for file in 0..files {
        stream.extend_from_slice(format!("M 100644 :{} {}\n", file + 1, name(file)).as_bytes());
    }
    stream.extend_from_slice(format!("M 100644 :{} .gitignore\n\ndone\n", files + 1).as_bytes());
    let mut command = common::command();
    command.current_dir(dir).args(["fast-import", "--quiet", "--done"]).stdin(Stdio::piped());
    for (name, value) in base_variables() {
        command.env(name, value);
    }
    let mut child = command.spawn().unwrap();
    child.stdin.take().unwrap().write_all(&stream).unwrap();
    assert!(child.wait().unwrap().success(), "fast-import");
    git_ok(dir, &["checkout", "-q", "-f", "main"]);
}

/// Git's copy: the main repository, its two submodules, the branch `switched` (the first `switched` files changed),
/// and the ignored files. Ours is cloned from it and gets the same ignored files.
fn build(sb: &Sandbox, files: usize, switched: usize) -> (std::path::PathBuf, std::path::PathBuf) {
    let (theirs, ours) = (sb.path("git"), sb.path("ours"));
    import(&theirs, files, &path_of);
    for name in ["a", "b"] {
        let sub = sb.path(&format!("sub-{name}"));
        import(&sub, 2_000, &|file| format!("s{}/part{file:05}.txt", file / 50));
        let url = sub.to_string_lossy().replace('\\', "/");
        git_ok(&theirs, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", &url, &format!("subs/{name}")]);
    }
    git_dated_ok(&theirs, T0 + 1, &["commit", "-q", "-m", "submodules"]);
    git_ok(&theirs, &["switch", "-q", "-c", "switched"]);
    for file in 0..switched {
        write(&theirs, &path_of(file), &text_of(file, 1));
    }
    git_ok(&theirs, &["add", "-A"]);
    git_dated_ok(&theirs, T0 + 2, &["commit", "-q", "-m", "switched"]);
    git_ok(&theirs, &["switch", "-q", "main"]);
    let (from, to) = (theirs.to_string_lossy().into_owned(), ours.to_string_lossy().into_owned());
    git_ok(
        &sb.root,
        &["-c", "protocol.file.allow=always", "clone", "-q", "--recurse-submodules", "--no-local", &from, &to],
    );
    git_ok(&ours, &["branch", "-q", "switched", "origin/switched"]);
    for dir in [&theirs, &ours] {
        for n in 0..20_000 {
            write(dir, &format!("target/debug/d{}/o{n:05}.o", n / 400), "built\n");
        }
        // untracked files the `.gitignore` case hides and shows by turns
        for n in 0..20 {
            write(dir, &format!("{}/note{n}.bak", folder_of(1_700)), "note\n");
        }
    }
    (theirs, ours)
}

#[cfg(windows)]
fn free_bytes(path: &Path) -> u64 {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(folder: *const u16, free: *mut u64, total: *mut u64, total_free: *mut u64) -> i32;
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut free = 0u64;
    // SAFETY: a NUL-terminated path and one out value; the others may be null.
    unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
    free
}

#[cfg(not(windows))]
fn free_bytes(_: &Path) -> u64 {
    u64::MAX
}

/// The process's private bytes (Windows; 0 elsewhere).
#[cfg(windows)]
fn private_bytes() -> usize {
    #[repr(C)]
    struct Counters {
        size: u32,
        page_faults: u32,
        peak_working_set: usize,
        working_set: usize,
        peak_paged: usize,
        paged: usize,
        peak_nonpaged: usize,
        nonpaged: usize,
        pagefile: usize,
        peak_pagefile: usize,
        private: usize,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn K32GetProcessMemoryInfo(process: *mut std::ffi::c_void, counters: *mut Counters, size: u32) -> i32;
    }
    let mut counters = Counters {
        size: std::mem::size_of::<Counters>() as u32,
        page_faults: 0,
        peak_working_set: 0,
        working_set: 0,
        peak_paged: 0,
        paged: 0,
        peak_nonpaged: 0,
        nonpaged: 0,
        pagefile: 0,
        peak_pagefile: 0,
        private: 0,
    };
    // SAFETY: a plain query of this process with a correctly sized structure.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.size) };
    counters.private
}

#[cfg(not(windows))]
fn private_bytes() -> usize {
    0
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    if values.len().is_multiple_of(2) { (values[mid - 1] + values[mid]) / 2.0 } else { values[mid] }
}

/// Git's status as a person runs it: with the optional locks, so Git keeps its caches in the index.
fn git_status(dir: &Path) -> Duration {
    let started = Instant::now();
    git_timed_ok(
        dir,
        &[("GIT_OPTIONAL_LOCKS".to_string(), "1".to_string())],
        &["status", "--porcelain=v2", "--branch", "--untracked-files=all"],
    );
    started.elapsed()
}

/// Our copy, read the way the app reads it: the engine, the checkout, and where the journal stands.
struct Ours {
    git: Git,
    location: RepositoryLocation,
    position: u64,
}

impl Ours {
    fn read(&mut self, paths: Option<Vec<String>>) -> (Duration, &'static str) {
        let journal = WatchJournal { since: self.position, now: self.position + 1, paths };
        self.position += 1;
        let started = Instant::now();
        self.git.status_since(&self.location, &journal).expect("our status");
        (started.elapsed(), self.git.last_status_route().unwrap_or("?"))
    }

    fn full(&self) -> Duration {
        let started = Instant::now();
        self.git.status(&self.location).expect("our full status");
        started.elapsed()
    }
}

/// Stops Git's built-in daemon of the copy when the test ends.
struct Daemon(std::path::PathBuf);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = git_try(&self.0, &["fsmonitor--daemon", "stop"]);
    }
}

const CASES: [&str; 7] = [
    "no change",
    "1 file modified",
    "100 files modified in 10 folders",
    "a new folder of 1,000 untracked files",
    "a .gitignore edited",
    "5,000 files changed by another program's switch",
    "the first status after start",
];

/// The numbers of the tracked files that `case` modifies.
fn modified_files(case: usize, files: usize) -> Vec<usize> {
    match case {
        1 => vec![17],
        2 => (0..10).flat_map(|folder| (0..10).map(move |n| folder * (files / 170) * 17 + n)).collect(),
        _ => Vec::new(),
    }
}

/// Changes both copies (of `files` tracked files) for `case` in `turn`; the paths changed (relative, `/`).
fn change(case: usize, turn: usize, files: usize, copies: [&Path; 2]) -> Vec<String> {
    let mut paths = Vec::new();
    match case {
        1 | 2 => paths.extend(modified_files(case, files).into_iter().map(path_of)),
        3 => paths.extend((0..1_000).map(|n| format!("fresh{turn}/g{}/u{n:04}.txt", n / 100))),
        4 => paths.push(format!("{}/.gitignore", folder_of(1_700))),
        5 => {
            for copy in copies {
                git_ok(copy, &["switch", "-q", "switched"]);
            }
            return (0..files.min(5_000)).map(path_of).collect();
        }
        _ => return paths,
    }
    for copy in copies {
        for path in &paths {
            let text = match case {
                4 if turn.is_multiple_of(2) => "*.bak\n".to_string(),
                4 => "# nothing hidden\n".to_string(),
                3 => format!("untracked {turn}\n"),
                _ => text_of(0, turn + 2),
            };
            write(copy, path, &text);
        }
    }
    paths
}

/// Puts both copies back after `case` (not timed); the paths that changed.
fn undo(case: usize, turn: usize, files: usize, copies: [&Path; 2]) -> Vec<String> {
    match case {
        1 | 2 => {
            // as committed again: the other branch's switch would refuse to overwrite a modified file
            let numbers = modified_files(case, files);
            for copy in copies {
                for file in &numbers {
                    write(copy, &path_of(*file), &text_of(*file, 0));
                }
            }
            numbers.into_iter().map(path_of).collect()
        }
        3 => {
            for copy in copies {
                std::fs::remove_dir_all(copy.join(format!("fresh{turn}"))).unwrap();
            }
            (0..1_000).map(|n| format!("fresh{turn}/g{}/u{n:04}.txt", n / 100)).collect()
        }
        5 => {
            for copy in copies {
                git_ok(copy, &["switch", "-q", "main"]);
            }
            (0..files.min(5_000)).map(path_of).collect()
        }
        _ => Vec::new(),
    }
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn status_since_is_not_slower_than_git_with_its_speed_ups() {
    let files = env_usize("SGD_STATUS_FILES", 100_000);
    let reps = env_usize("SGD_SPEED_REPS", 9);
    let limit: f64 = std::env::var("SGD_SPEED_MAX").ok().and_then(|v| v.parse().ok()).unwrap_or(1.0);
    let free = free_bytes(&std::env::temp_dir());
    assert!(free >= 40 << 30, "{} GB free in the temporary folder's drive: at least 40 are needed", free >> 30);
    let sb = Sandbox::new("simplegit-speed-status");
    let (theirs, ours_dir) = build(&sb, files, 5_000.min(files));
    let _daemon = Daemon(theirs.clone());
    let probe = git_try(&theirs, &["fsmonitor--daemon", "status"]);
    let monitor = !probe.stderr.contains("not supported") && !probe.stderr.contains("not a git command");
    if monitor {
        git_ok(&theirs, &["config", "core.fsmonitor", "true"]);
    }
    git_ok(&theirs, &["config", "core.untrackedCache", "true"]);
    for _ in 0..3 {
        git_status(&theirs);
    }
    let before = private_bytes();
    let mut ours = Ours { git: native(), location: location(&ours_dir), position: 0 };
    let first = Instant::now();
    ours.read(None);
    let first = first.elapsed();
    let after = private_bytes();
    println!(
        "EVIDENCE|speed status|memory: private bytes {} MB before the first scan of {files} files, {} MB after \
         ({:.0} ms); Git's file monitor {}",
        before >> 20,
        after >> 20,
        first.as_secs_f64() * 1000.0,
        if monitor { "on, daemon warmed" } else { "not available here (untracked cache only)" }
    );
    let copies = [theirs.as_path(), ours_dir.as_path()];
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    let mut worst: f64 = 0.0;
    for (case, name) in CASES.iter().enumerate() {
        let (mut git_ms, mut our_ms, mut full_ms, mut routes) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for turn in 0..reps {
            let paths = change(case, turn, files, copies);
            let ours_first = turn % 2 == 1;
            let ours_turn = |ours: &mut Ours| {
                if case == 6 {
                    // a new start: a new engine with no status kept, the checkout opened again
                    let started = Instant::now();
                    let git = native();
                    let location = git.open(&ours_dir).expect("open");
                    let mut fresh = Ours { git, location, position: 0 };
                    let (_, route) = fresh.read(None);
                    (started.elapsed(), route)
                } else {
                    ours.read(Some(paths.clone()))
                }
            };
            let (git_time, (our_time, route)) = if ours_first {
                let mine = ours_turn(&mut ours);
                (git_status(&theirs), mine)
            } else {
                let theirs_time = git_status(&theirs);
                (theirs_time, ours_turn(&mut ours))
            };
            git_ms.push(ms(git_time));
            our_ms.push(ms(our_time));
            routes.push(route);
            full_ms.push(ms(ours.full()));
            let undone = undo(case, turn, files, copies);
            if !undone.is_empty() {
                git_status(&theirs);
                ours.read(Some(undone));
            }
        }
        let (git_median, our_median, full_median) =
            (median(&mut git_ms.clone()), median(&mut our_ms.clone()), median(&mut full_ms));
        let mut pair_ratios: Vec<f64> = our_ms.iter().zip(&git_ms).map(|(o, g)| o / g).collect();
        let ratio = our_median / git_median;
        worst = worst.max(ratio);
        let incremental = routes.iter().filter(|route| **route == "incremental").count();
        println!(
            "EVIDENCE|speed status|{name}: pairs={reps} git {git_median:.1} ms; ours {our_median:.1} ms \
             ({incremental} of {reps} incremental); ratio {ratio:.2}; median pair ratio {:.2}; \
             our full scan {full_median:.1} ms; in turns; {files} files{}",
            median(&mut pair_ratios),
            if reps < 9 { " (functional run, not a measurement)" } else { "" }
        );
    }
    // the two copies answer alike at the end
    assert_eq!(
        git_ok(&theirs, &["status", "--porcelain", "--untracked-files=all"]),
        git_ok(&ours_dir, &["status", "--porcelain", "--untracked-files=all"]),
        "the copies differ"
    );
    assert!(worst <= limit, "the slowest case is {worst:.2} times Git's (at most {limit:.2})");
}

// ---------------------------------------------------------------------------------------------------------------------
// (Probe, not for joining.)

/// The median of each step over the turns: what the step itself took.
fn steps_of(all: &[Vec<(String, f64)>]) -> String {
    let mut names: Vec<String> = Vec::new();
    for turn in all {
        for (name, _) in turn {
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
    }
    let mut told = String::new();
    for name in names {
        let mut took: Vec<f64> = Vec::new();
        for turn in all {
            let mut before = 0.0;
            for (step, at) in turn {
                if step == &name {
                    took.push(at - before);
                }
                // (a step in brackets runs beside the others)
                if !step.starts_with('(') {
                    before = *at;
                }
            }
        }
        told += &format!("{name}: {:.1}; ", median(&mut took));
    }
    told
}

/// The first status after start in its steps, by turns with Git and with other ways of a step (`SGD_WAYS`, parted by `;`).
#[test]
#[ignore = "a probe, not a check"]
fn the_first_status_in_steps() {
    use sgd_core::first_marks;
    let files = env_usize("SGD_STATUS_FILES", 100_000);
    let reps = env_usize("SGD_SPEED_REPS", 9);
    let ways = std::env::var("SGD_WAYS").unwrap_or_default();
    let ways: Vec<&str> = ways.split(';').collect();
    let sb = Sandbox::new("simplegit-first-status");
    let (theirs, ours_dir) = build(&sb, files, 5_000.min(files));
    let small = sb.path("small");
    import(&small, 1_000, &path_of);
    git_ok(&small, &["config", "core.untrackedCache", "true"]);
    let _daemon = Daemon(theirs.clone());
    let probe = git_try(&theirs, &["fsmonitor--daemon", "status"]);
    let monitor = !probe.stderr.contains("not supported") && !probe.stderr.contains("not a git command");
    if monitor {
        git_ok(&theirs, &["config", "core.fsmonitor", "true"]);
    }
    git_ok(&theirs, &["config", "core.untrackedCache", "true"]);
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    let processors = std::thread::available_parallelism().map_or(0, |n| n.get());
    println!("PROBE|{files} files, {processors} processors, Git's file monitor {monitor}");
    let with = |dir: &Path, words: &[&str], locks: &str| {
        let started = Instant::now();
        git_timed_ok(dir, &[("GIT_OPTIONAL_LOCKS".to_string(), locks.to_string())], words);
        ms(started.elapsed())
    };
    let status = ["status", "--porcelain=v2", "--branch", "--untracked-files=all"];
    for state in ["right after a switch of 5,000 files", "settled", "small, settled"] {
        let (their_dir, our_dir) = match state {
            "small, settled" => (small.as_path(), small.as_path()),
            _ => (theirs.as_path(), ours_dir.as_path()),
        };
        if state.starts_with("right") {
            for copy in [their_dir, our_dir] {
                git_ok(copy, &["switch", "-q", "switched"]);
                git_ok(copy, &["switch", "-q", "main"]);
            }
        } else {
            std::thread::sleep(Duration::from_millis(2_500));
            git_ok(our_dir, &["update-index", "-q", "--refresh"]);
            // (every entry is older than the file of the index)
            git_ok(our_dir, &["update-index", "--force-write-index"]);
        }
        for _ in 0..3 {
            git_status(their_dir);
        }
        let mut git_ms = vec![Vec::new(); 6];
        let mut our_ms = vec![Vec::new(); ways.len()];
        let mut again_ms = vec![Vec::new(); ways.len()];
        let mut steps = vec![Vec::new(); ways.len()];
        let mut clocks = vec![String::new(); ways.len()];
        for turn in 0..reps {
            git_ms[0].push(ms(git_status(their_dir)));
            let off = ["-c", "core.fsmonitor=false"];
            let none = ["-c", "core.fsmonitor=false", "-c", "core.untrackedCache=false"];
            // (without its locks: nothing of it is written)
            git_ms[1].push(with(their_dir, &status, "0"));
            git_ms[2].push(with(their_dir, &[&off[..], &status].concat(), "0"));
            git_ms[3].push(with(our_dir, &[&none[..], &status].concat(), "0"));
            git_ms[4].push(with(their_dir, &["rev-parse", "HEAD"], "0"));
            git_ms[5].push(with(their_dir, &[&status[..], &["--ignore-submodules=all"]].concat(), "0"));
            for at in 0..ways.len() {
                let way = (at + turn) % ways.len();
                first_marks::try_other(ways[way]);
                first_marks::clocks();
                first_marks::start();
                let started = Instant::now();
                let git = native();
                first_marks::mark("engine made");
                let location = git.open(our_dir).expect("open");
                first_marks::mark("opened");
                let mut fresh = Ours { git, location, position: 0 };
                fresh.read(None);
                first_marks::mark("answered");
                our_ms[way].push(ms(started.elapsed()));
                steps[way].push(first_marks::take());
                clocks[way] = first_marks::clocks();
                let again = Instant::now();
                fresh.read(None);
                again_ms[way].push(ms(again.elapsed()));
            }
        }
        let told: Vec<String> = git_ms.iter_mut().map(|times| format!("{:.1}", median(times))).collect();
        println!(
            "PROBE|{state}|Git {} ms; without its locks {}; without the monitor {}; without both speed-ups {}; its start and end alone {}; without its locks and the submodules {}",
            told[0], told[1], told[2], told[3], told[4], told[5]
        );
        for (way, name) in ways.iter().enumerate() {
            let name = if name.is_empty() { "as it is" } else { name };
            let (ours, git) = (median(&mut our_ms[way]), median(&mut git_ms[0]));
            println!(
                "PROBE|{state}|{name}|ours {ours:.1} ms, ratio {:.2}; the next full one of the same engine {:.1}",
                ours / git,
                median(&mut again_ms[way])
            );
            println!("STEPS|{state}|{name}|{}", steps_of(&steps[way]));
            println!("CLOCKS|{state}|{name}|{}", clocks[way]);
        }
    }
}

/// Every folder of the checkout that a status lists, from the top.
fn folders_of(top: &Path) -> Vec<std::path::PathBuf> {
    let mut all = vec![top.to_path_buf()];
    let mut at = 0;
    while at < all.len() {
        for entry in std::fs::read_dir(&all[at]).unwrap().map(Result::unwrap) {
            let is_left_out = ["target", ".git", "subs"].iter().any(|name| entry.file_name() == *name);
            if entry.file_type().unwrap().is_dir() && !is_left_out {
                all.push(entry.path());
            }
        }
        at += 1;
    }
    all
}

/// `work` for each of the things, shared among so many threads.
fn shared<T: Sync>(threads: usize, all: &[T], work: impl Fn(&T) + Sync) -> f64 {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let started = Instant::now();
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some(one) = all.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    work(one);
                }
            });
        }
    });
    started.elapsed().as_secs_f64() * 1000.0
}

fn listed_by_std(folder: &std::path::PathBuf) {
    let mut bytes = 0;
    for entry in std::fs::read_dir(folder).unwrap() {
        let entry = entry.unwrap();
        bytes += entry.file_name().len();
        #[cfg(windows)]
        {
            bytes += entry.metadata().unwrap().len() as usize;
        }
    }
    std::hint::black_box(bytes);
}

/// One opening of the folder, and each question answers for as many entries as 64 KB hold.
#[cfg(windows)]
fn listed_by_handle(folder: &std::path::PathBuf, info: i32) {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandleEx(file: *mut std::ffi::c_void, class: i32, buffer: *mut u64, size: u32) -> i32;
    }
    thread_local! { static BUFFER: std::cell::RefCell<Vec<u64>> = std::cell::RefCell::new(vec![0; 8192]); }
    // FILE_LIST_DIRECTORY; FILE_FLAG_BACKUP_SEMANTICS
    let file = std::fs::OpenOptions::new().access_mode(1).custom_flags(0x0200_0000).open(folder).unwrap();
    BUFFER.with_borrow_mut(|buffer| {
        let mut bytes = 0usize;
        // SAFETY: the buffer is aligned for the entries and as long as said.
        while unsafe { GetFileInformationByHandleEx(file.as_raw_handle().cast(), info, buffer.as_mut_ptr(), 65_536) }
            != 0
        {
            let mut at = 0usize;
            loop {
                let next = buffer[at / 8] as u32 as usize;
                bytes += next;
                if next == 0 {
                    break;
                }
                at += next;
            }
        }
        std::hint::black_box(bytes);
    });
}

/// What the single steps of a listing cost, on so many threads.
#[test]
#[ignore = "a probe, not a check"]
fn the_parts_of_a_listing() {
    let files = env_usize("SGD_STATUS_FILES", 100_000);
    let sb = Sandbox::new("simplegit-listing");
    let top = sb.path("one");
    import(&top, files, &path_of);
    let folders = folders_of(&top);
    let small: Vec<_> = (0..files.min(4_000)).map(|n| top.join(path_of(n * (files / files.min(4_000))))).collect();
    println!("LISTING|{} folders, {} files to open", folders.len(), small.len());
    type Way<'a> = (&'a str, Box<dyn Fn(usize) -> f64 + 'a>);
    let mut ways: Vec<Way<'_>> = vec![
        ("folders listed as now", Box::new(|threads| shared(threads, &folders, listed_by_std))),
        (
            "a .gitignore asked for that is not there",
            Box::new(|threads| {
                shared(threads, &folders, |folder| {
                    drop(std::hint::black_box(std::fs::File::open(folder.join(".gitignore"))))
                })
            }),
        ),
        (
            "files looked at by name",
            Box::new(|threads| {
                shared(threads, &small, |file| drop(std::hint::black_box(std::fs::symlink_metadata(file))))
            }),
        ),
        (
            "files opened and closed",
            Box::new(|threads| shared(threads, &small, |file| drop(std::hint::black_box(std::fs::File::open(file))))),
        ),
        (
            "files read",
            Box::new(|threads| shared(threads, &small, |file| drop(std::hint::black_box(std::fs::read(file))))),
        ),
    ];
    #[cfg(windows)]
    {
        // FileFullDirectoryInfo, FileIdBothDirectoryInfo
        ways.push((
            "folders listed by handle",
            Box::new(|threads| shared(threads, &folders, |f| listed_by_handle(f, 14))),
        ));
        ways.push((
            "the same with the files' numbers",
            Box::new(|threads| shared(threads, &folders, |f| listed_by_handle(f, 10))),
        ));
    }
    ways.push(("(nothing: the threads alone)", Box::new(|threads| shared(threads, &folders, |_| {}))));
    let counts = [1, 2, 3, 4, 6, 8, 12, 16];
    let mut took = vec![vec![Vec::new(); counts.len()]; ways.len()];
    for _ in 0..env_usize("SGD_SPEED_REPS", 9) {
        for (way, (_, run)) in ways.iter().enumerate() {
            for (at, threads) in counts.iter().enumerate() {
                took[way][at].push(run(*threads));
            }
        }
    }
    println!("LISTING|threads|{}", counts.map(|count| count.to_string()).join(" | "));
    for (way, (name, _)) in ways.iter().enumerate() {
        let told: Vec<String> = took[way].iter_mut().map(|times| format!("{:.1}", median(times))).collect();
        println!("LISTING|{name}|{}", told.join(" | "));
    }
}
