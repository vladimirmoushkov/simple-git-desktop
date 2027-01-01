//! PROBE, never joined: what does one new file of a switch cost where a virus scanner is on, and is it more than the same calls cost by
//! themselves? Ways: `git`; `tig-copy`, the same Git in a folder of its own under another name; `file` and `held`, the app as it was before B (each
//! old file is read) and with B (the handle of the first look stays open until the deletion); and `calls`, only what the app calls for
//! a new file, made by this program: made new, one write, asked for size and times, closed, by as many threads as the app has.
//!
//! Three parts, 10,000 of 10,000 files: there and back (each way wrote the old files itself); the old files are those of Git, which wrote them
//! just before; into an empty folder. Before each timed switch the scanner comes to rest. Each way has a copy of its own, and each
//! turn begins with another one. The app is timed as it switches, by its two calls.
//!
//! SGD_SPEED_KIND: `loose` or `whole`. SGD_SPEED_BYTES (4096). SGD_SPEED_FILES (10000). SGD_SPEED_REPS (3): turns that count, after one
//! that does not.

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use cells::set_line_ends;
use sgd_core::Cancel;
use sgd_core::native_write::marks;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use support::*;

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// `bytes` bytes less one (`git fast-import` adds an LF), different in each file. `code`: lines like those of a source, as 37i had them;
/// `fox`: the lines of 36y's files.
fn text_of(file: usize, version: usize, kind: &str, bytes: usize) -> String {
    let mut text = String::with_capacity(bytes + 100);
    let mut word = (file as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mut line = 0;
    while text.len() < bytes {
        if kind == "fox" {
            let words = "the quick brown fox jumps over the lazy dog";
            text.push_str(&format!("file {file} version {version} line {line}: {words}\n"));
        } else {
            word = word.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(line + 1);
            // (each tenth line changes with the version)
            let version = if line % 10 == 0 { version } else { 0 };
            let (first, second) = (word >> 40, (word >> 16) & 0xff_ffff);
            text.push_str(&format!("    let value_{line} = call_{first:x}(name_{second:x}, {version});\n"));
        }
        line += 1;
    }
    text.truncate(bytes - 1);
    text
}

fn path_of(file: usize) -> String {
    format!("dir{:03}/sub{}/file{:05}.txt", file / 100, file % 3, file)
}

fn build(dir: &Path, files: usize, bytes: usize, kind: &str) {
    std::fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(dir, &["config", "user.name", COMMITTER.0]);
    git_ok(dir, &["config", "user.email", COMMITTER.1]);
    set_line_ends(dir);
    let mut stream: Vec<u8> = Vec::new();
    let mut mark = 0usize;
    let mut blob = |stream: &mut Vec<u8>, text: &str| -> usize {
        mark += 1;
        stream.extend_from_slice(format!("blob\nmark :{mark}\ndata {}\n{text}\n", text.len()).as_bytes());
        mark
    };
    let base: Vec<usize> = (0..files).map(|f| blob(&mut stream, &text_of(f, 0, "code", bytes))).collect();
    let commit = |stream: &mut Vec<u8>, reference: &str, number: usize, parent: Option<usize>, ids: &[usize]| {
        stream.extend_from_slice(
            format!(
                "commit {reference}\nmark :{number}\ncommitter Fixture Committer <committer@example.com> {} +0000\ndata 1\nc\n",
                T0 + number as i64
            )
            .as_bytes(),
        );
        if let Some(parent) = parent {
            stream.extend_from_slice(format!("from :{parent}\n").as_bytes());
        }
        stream.extend_from_slice(b"deleteall\n");
        for (file, id) in ids.iter().enumerate() {
            stream.extend_from_slice(format!("M 100644 :{id} {}\n", path_of(file)).as_bytes());
        }
        stream.push(b'\n');
    };
    let base_commit = 1_000_000;
    commit(&mut stream, "refs/heads/main", base_commit, None, &base);
    let other: Vec<usize> = (0..files).map(|file| blob(&mut stream, &text_of(file, 1, "code", bytes))).collect();
    commit(&mut stream, "refs/heads/other", base_commit + 1, Some(base_commit), &other);
    commit(&mut stream, "refs/heads/nothing", base_commit + 100, Some(base_commit), &[]);
    stream.extend_from_slice(b"done\n");
    let mut command = common::command();
    command.current_dir(dir).args(["fast-import", "--quiet", "--done"]).stdin(Stdio::piped());
    for (name, value) in base_variables() {
        command.env(name, value);
    }
    let mut child = command.spawn().unwrap();
    child.stdin.take().unwrap().write_all(&stream).unwrap();
    assert!(child.wait().unwrap().success());
    store_as(dir, kind);
    git_ok(dir, &["checkout", "-q", "-f", "main"]);
}

/// How the objects are stored. `loose`: each as a file; `whole`: in one pack, each by itself; `deltas`: in one pack, as `git gc`
/// leaves it.
fn store_as(dir: &Path, kind: &str) {
    match kind {
        "loose" => {
            let packs = dir.join(".git/objects/pack");
            let aside = dir.join("aside");
            std::fs::rename(&packs, &aside).unwrap();
            std::fs::create_dir(&packs).unwrap();
            for entry in std::fs::read_dir(&aside).unwrap() {
                let file = entry.unwrap().path();
                if file.extension().is_some_and(|end| end == "pack") {
                    let mut command = common::command();
                    command.current_dir(dir).args(["unpack-objects", "-q"]).stdin(std::fs::File::open(&file).unwrap());
                    assert!(command.status().unwrap().success());
                }
            }
            std::fs::remove_dir_all(&aside).unwrap();
        }
        "whole" => drop(git_ok(dir, &["repack", "-adfq", "--window=0", "--depth=0"])),
        "deltas" => drop(git_ok(dir, &["repack", "-adfq"])),
        _ => panic!("{kind}"),
    }
}

/// The scanner's own processor time in ms, where the system tells it.
#[cfg(windows)]
fn scanner_time() -> Option<f64> {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
    use windows_sys::Win32::System::Threading::{GetProcessTimes, OpenProcess};
    static NUMBER: AtomicUsize = AtomicUsize::new(0);
    let of = |number: usize| {
        let mut times = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
        let [made, ended, kernel, user] = &mut times;
        // SAFETY: a process that may only be asked for its times, and room for the four.
        let told = unsafe {
            let process = OpenProcess(0x1000, 0, number as u32);
            if process.is_null() {
                return None;
            }
            let told = GetProcessTimes(process, made, ended, kernel, user);
            CloseHandle(process);
            told
        };
        let ms =
            |time: &FILETIME| (u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime)) as f64 / 10_000.0;
        (told != 0 && ms(&times[1]) == 0.0).then(|| ms(&times[2]) + ms(&times[3]))
    };
    // (it may have become another process: the scanner renews itself)
    of(NUMBER.load(Ordering::Relaxed)).or_else(|| {
        let listed =
            Command::new("tasklist").args(["/FI", "IMAGENAME eq MsMpEng.exe", "/FO", "CSV", "/NH"]).output().ok()?;
        let listed = String::from_utf8_lossy(&listed.stdout).into_owned();
        let number = listed.lines().find(|line| line.contains("MsMpEng"))?.split("\",\"").nth(1)?.parse().ok()?;
        NUMBER.store(number, Ordering::Relaxed);
        of(number)
    })
}

#[cfg(not(windows))]
fn scanner_time() -> Option<f64> {
    None
}

/// Waits until the scanner has nothing to do, two minutes at most.
fn rest() {
    let begun = Instant::now();
    while let (Some(before), true) = (scanner_time(), begun.elapsed() < Duration::from_secs(120)) {
        std::thread::sleep(Duration::from_millis(500));
        if scanner_time().is_some_and(|now| now - before < 30.0) {
            return;
        }
    }
    if begun.elapsed() >= Duration::from_secs(120) {
        println!("(the scanner didn't come to rest in two minutes)");
    }
}

/// Git itself, not the small program in `cmd` that only starts it.
fn the_git() -> PathBuf {
    let said = common::command().arg("--exec-path").output().unwrap();
    let place = PathBuf::from(String::from_utf8_lossy(&said.stdout).trim());
    let program =
        place.parent().unwrap().parent().unwrap().join("bin").join(format!("git{}", std::env::consts::EXE_SUFFIX));
    assert!(program.is_file(), "{}", program.display());
    program
}

/// The same bytes with the same libraries, in a folder of its own, as `tig-copy`.
fn under_another_name(git: &Path, place: &Path) -> PathBuf {
    let folder = place.join("other-name/mingw64/bin");
    std::fs::create_dir_all(&folder).unwrap();
    for entry in std::fs::read_dir(git.parent().unwrap()).unwrap().flatten() {
        if entry.path().extension().is_some_and(|end| end == "dll") {
            std::fs::copy(entry.path(), folder.join(entry.file_name())).unwrap();
        }
    }
    let program = folder.join(format!("tig-copy{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(git, &program).unwrap();
    program
}

/// A Git as a person has it: with what its installer sets.
fn run_git(program: &Path, dir: &Path, args: &[&str]) -> String {
    let mut command = Command::new(program);
    command
        .current_dir(dir)
        .args(args)
        .env("LC_ALL", "C")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0");
    command.envs(base_variables()).envs(common::as_installed::variables().iter().cloned());
    let out = command.stdin(Stdio::null()).output().expect("start git");
    assert!(out.status.success(), "{} {args:?}: {}", program.display(), String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The index is younger than every file, as it is a while after a switch: else the contents of files of the same second are compared.
fn settle(git: &Path, dir: &Path) {
    std::thread::sleep(Duration::from_millis(1100));
    run_git(git, dir, &["update-index", "-q", "--refresh", "--force-write-index"]);
}

/// Only the calls: what the app does for a new file, nothing before it and nothing after it.
fn only_the_calls(folder: &Path, contents: &[String]) {
    let next = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).min(8);
    for file in 0..contents.len() {
        // (the folders come first: each has 33 or 34 files)
        if file < 3 || file % 100 < 3 {
            std::fs::create_dir_all(folder.join(path_of(file)).parent().unwrap()).unwrap();
        }
    }
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some((file, text)) =
                    Some(next.fetch_add(1, Ordering::Relaxed)).and_then(|at| Some((at, contents.get(at)?)))
                {
                    let path = folder.join(path_of(file));
                    let mut new = std::fs::OpenOptions::new().write(true).create_new(true).open(&path).unwrap();
                    new.write_all(text.as_bytes()).unwrap();
                    assert_eq!(new.metadata().unwrap().len(), text.len() as u64);
                    drop(new);
                }
            });
        }
    });
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    if values.len().is_multiple_of(2) { (values[mid - 1] + values[mid]) / 2.0 } else { values[mid] }
}

/// One timed switch.
#[derive(Clone, Default)]
struct Turn {
    /// The two calls that the app makes, or Git, in ms.
    both: f64,
    /// The first of them.
    first: f64,
    /// The scanner's own processor time meanwhile, in ms.
    scanner: f64,
    steps: String,
    /// The old files that were kept open, those that were deleted through that handle, and those that were read.
    handles: [usize; 3],
}

/// Who makes the files of a turn.
enum Way {
    Git(PathBuf),
    /// (the word for SGD_OLD_BLOBS)
    App(&'static str),
    /// The contents.
    Calls(Vec<String>),
}

/// One switch of the copy to `target`.
fn one(way: &Way, dir: &Path, target: &str) -> Turn {
    rest();
    let scanner = scanner_time();
    let started = Instant::now();
    let ms = || started.elapsed().as_secs_f64() * 1000.0;
    let mut turn = match way {
        Way::Git(program) => {
            run_git(program, dir, &["switch", "-q", target]);
            Turn { both: ms(), ..Turn::default() }
        }
        Way::Calls(contents) => {
            only_the_calls(&dir.join("calls"), contents);
            Turn { both: ms(), ..Turn::default() }
        }
        Way::App(word) => {
            unsafe { std::env::set_var("SGD_OLD_BLOBS", word) };
            let (git, location) = (native(), location(dir));
            let handles = || [&marks::KEPT, &marks::USED, &marks::READ].map(|count| count.swap(0, Ordering::Relaxed));
            handles();
            marks::start();
            let looked = git.bring_large_files_for_switch(&location, target, None, &Cancel::new());
            let first = ms();
            let done = git.switch_noticing(&location, target, None, &Cancel::new());
            let both = ms();
            let steps = marks::take();
            assert!(!looked.expect("the first call"), "nothing is downloaded here");
            assert_eq!(done.expect("the switch"), Vec::<String>::new());
            Turn { both, first, steps, handles: handles(), ..Turn::default() }
        }
    };
    turn.scanner = scanner.zip(scanner_time()).map_or(0.0, |(before, after)| after - before);
    turn
}

/// Each step's own time, the median of the turns.
fn own_times(turns: &[String]) -> String {
    let mut own: Vec<(String, Vec<f64>)> = Vec::new();
    for turn in turns {
        let mut before = 0.0;
        for mark in turn.split(", ") {
            let Some((step, end)) = mark.rsplit_once(' ') else { continue };
            // (the name of a step can hold a comma)
            let Ok(end) = end.parse::<f64>() else { continue };
            match own.iter_mut().find(|(known, _)| known == step) {
                Some((_, times)) => times.push(end - before),
                None => own.push((step.to_string(), vec![end - before])),
            }
            before = end;
        }
    }
    let own = own.iter_mut().map(|(step, times)| (median(times), step));
    own.filter(|(time, _)| *time >= 0.5).map(|(time, step)| format!("{step} {time:.1}")).collect::<Vec<_>>().join(", ")
}

/// What is done to a copy before each timed switch.
#[derive(Clone, Copy, PartialEq)]
enum Before {
    /// Nothing: the way itself wrote the old files when it went the other way.
    Nothing,
    /// Git takes all files away and writes them anew.
    FilesOfGit,
    /// Git takes all files away.
    Emptied,
}

/// All ways to each of `targets` in turns. `old`: how many old files are replaced.
fn measure(ways: &[(&str, Way, PathBuf)], targets: &[&str], before: Before, old: usize, what: &str) {
    let git = the_git();
    let mut turns = vec![Vec::<Turn>::new(); ways.len()];
    for turn in 0..=env_usize("SGD_SPEED_REPS", 3) {
        for target in targets {
            for at in (0..ways.len()).map(|at| (at + turn) % ways.len()) {
                let (_, way, dir) = &ways[at];
                if matches!(way, Way::Calls(_)) {
                    let _ = std::fs::remove_dir_all(dir.join("calls"));
                } else {
                    if before != Before::Nothing {
                        run_git(&git, dir, &["switch", "-q", "nothing"]);
                    }
                    if before == Before::FilesOfGit {
                        run_git(&git, dir, &["switch", "-q", "main"]);
                    }
                    settle(&git, dir);
                }
                let done = one(way, dir, target);
                if turn > 0 {
                    turns[at].push(done);
                }
            }
            if turn > 0 {
                let all = ways.iter().zip(&turns).map(|((name, ..), turns)| {
                    let last = &turns[turns.len() - 1];
                    format!("{name} {:.0} (scanner {:.0})", last.both, last.scanner)
                });
                println!("TURN|{what}|{turn} to {target}|{}", all.collect::<Vec<_>>().join(", "));
            }
        }
    }
    let times = |turns: &[Turn], of: fn(&Turn) -> f64| turns.iter().map(of).collect::<Vec<f64>>();
    let theirs = median(&mut times(&turns[0], |turn| turn.both));
    for ((name, way, _), turns) in ways.iter().zip(&turns) {
        let both = times(turns, |turn| turn.both);
        let (least, most) = (both.iter().copied().fold(f64::MAX, f64::min), both.iter().copied().fold(0.0, f64::max));
        let middle = median(&mut both.clone());
        println!(
            "EVIDENCE|{what}|{name}|{middle:.0} ms ({least:.0} to {most:.0})|to Git {:.2}|the first call {:.1} ms|the scanner's processor time {:.0} ms|{} turns",
            middle / theirs,
            median(&mut times(turns, |turn| turn.first)),
            median(&mut times(turns, |turn| turn.scanner)),
            turns.len()
        );
        let Way::App(word) = way else { continue };
        println!("STEPS|{what}|{name}|{}", own_times(&turns.iter().map(|turn| turn.steps.clone()).collect::<Vec<_>>()));
        let least = |at: usize| turns.iter().map(|turn| turn.handles[at]).min().unwrap();
        let most = |at: usize| turns.iter().map(|turn| turn.handles[at]).max().unwrap();
        println!(
            "HANDLES|{what}|{name}|old files, least and most: kept open {:?}|deleted through it {:?}|read {:?}",
            (least(0), most(0)),
            (least(1), most(1)),
            (least(2), most(2))
        );
        // `file` and `held` are one program. What tells them apart has to be seen, or the figures say nothing.
        let kept = if *word == "held" && cfg!(windows) { old } else { 0 };
        assert_eq!([(least(0), most(0)), (least(1), most(1))], [(kept, kept); 2], "{name}: kept open and used");
        if *word == "file" {
            assert!(least(2) >= old, "`file` has to read every old file");
        } else {
            // (a small object in a file of its own may be a pointer by its length: then the file is read; a quarter of them in 37i)
            let most_read = if what.starts_with("loose") { old / 2 } else { 0 };
            assert!(most(2) <= most_read, "`{word}` has to read none: {}", most(2));
        }
    }
}

#[test]
#[ignore = "a measurement"]
fn new_files() {
    let (files, bytes) = (env_usize("SGD_SPEED_FILES", 10_000), env_usize("SGD_SPEED_BYTES", 4096));
    let kind = std::env::var("SGD_SPEED_KIND").unwrap_or("whole".into());
    let sb = Sandbox::new("new_files");
    let git = the_git();
    let copy = under_another_name(&git, &sb.path("programs"));
    let version = |program: &Path| run_git(program, &std::env::temp_dir(), &["--version"]);
    assert_eq!(version(&copy), version(&git));
    println!(
        "PROGRAMS|{}|{}|{}|the scanner's time: {:?}",
        git.display(),
        copy.display(),
        version(&git).trim(),
        scanner_time()
    );
    let ways = || {
        [
            ("git", Way::Git(git.clone())),
            ("tig-copy", Way::Git(copy.clone())),
            ("file", Way::App("file")),
            ("held", Way::App("held")),
        ]
    };
    for (name, _) in ways() {
        build(&sb.path(name), files, bytes, &kind);
    }
    let placed = |ways: Vec<(&'static str, Way)>| {
        ways.into_iter().map(|(name, way)| (name, way, sb.path(name))).collect::<Vec<_>>()
    };
    let what = |part: &str| format!("{kind}, {bytes} bytes, {files} files, {part}");
    measure(&placed(ways().into()), &["other", "main"], Before::Nothing, files, &what("there and back"));
    measure(&placed(ways().into()), &["other"], Before::FilesOfGit, files, &what("old files of Git"));
    let texts =
        |kind: &str, bytes: usize| (0..files).map(|file| text_of(file, 1, kind, bytes) + "\n").collect::<Vec<_>>();
    let mut ways: Vec<_> = placed(ways().into()).into_iter().filter(|(name, ..)| *name != "file").collect();
    // (36y's files have eight of those lines: 660 to 700 bytes)
    for (name, contents) in [
        ("calls", texts("code", bytes)),
        ("calls, 36y's text", texts("fox", bytes)),
        ("calls, 36y's text and size", texts("fox", 680)),
    ] {
        let dir = sb.path(name.replace([',', '\'', ' '], "_").as_str());
        std::fs::create_dir_all(&dir).unwrap();
        ways.push((name, Way::Calls(contents), dir));
    }
    measure(&ways, &["other"], Before::Emptied, 0, &what("into an empty folder"));
    for (_, way, dir) in &ways {
        if let Way::Calls(contents) = way {
            let wrong = (0..files).find(|&file| {
                std::fs::read(dir.join("calls").join(path_of(file))).unwrap() != contents[file].as_bytes()
            });
            assert_eq!(wrong, None);
        } else {
            assert_eq!(run_git(&git, dir, &["status", "--porcelain"]), "", "{}", dir.display());
        }
    }
}
