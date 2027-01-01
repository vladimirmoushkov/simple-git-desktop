//! PROBE, never joined: how a switch learns whether an unchanged file is the only copy of a content of Git LFS. `file`: each file is
//! read (the way until now); `ask`: the repository is asked first, for every file; `held`: that, and the handle of the proof's look
//! stays open until the file is deleted through it (Windows). Beside them Git. Each has a copy of the repository of its own; all
//! of them go to the branch and back in turns, and each turn begins with another one. Files are older than the index. Ours is timed
//! as the app makes it, by its two calls (the large files first, then the switch), and the first of them by itself beside it.
//!
//! SGD_SPEED_BYTES: of each file (2048). SGD_SPEED_KINDS: `loose whole deltas`. SGD_SPEED_SIZES: how many of SGD_SPEED_FILES (10000)
//! change: `1000 10000`. SGD_SPEED_REPS (5): turns there and back, and one before that isn't counted. SGD_SPEED_WAYS: `file ask held`.
//! SGD_SPEED_REST_MS: before each timed operation. SGD_SPEED_REFUSED=1: also a switch that is refused after its look.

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
use std::process::Stdio;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use support::*;

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// `SGD_SPEED_BYTES` bytes, in lines like those of a source: compressed as one is, and different in each file.
fn text_of(file: usize, version: usize) -> String {
    let bytes = env_usize("SGD_SPEED_BYTES", 2048);
    let mut text = String::with_capacity(bytes + 64);
    let mut word = (file as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mut line = 0;
    while text.len() < bytes {
        word = word.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(line + 1);
        // (each tenth line changes with the version)
        let version = if line % 10 == 0 { version } else { 0 };
        let (first, second) = (word >> 40, (word >> 16) & 0xff_ffff);
        text.push_str(&format!("    let value_{line} = call_{first:x}(name_{second:x}, {version});\n"));
        line += 1;
    }
    text.truncate(bytes - 1); // (`git fast-import` gets one LF more)
    text
}

fn path_of(file: usize) -> String {
    format!("dir{:03}/sub{}/file{:05}.txt", file / 100, file % 3, file)
}

fn build(dir: &Path, files: usize, sizes: &[usize], kind: &str) {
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
    let base: Vec<usize> = (0..files).map(|f| blob(&mut stream, &text_of(f, 0))).collect();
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
    for (at, &size) in sizes.iter().enumerate() {
        let mut ids = base.clone();
        for (file, id) in ids.iter_mut().enumerate().take(size.min(files)) {
            *id = blob(&mut stream, &text_of(file, 1));
        }
        commit(&mut stream, &format!("refs/heads/b{size}"), base_commit + 1 + at, Some(base_commit), &ids);
    }
    let mut ids: Vec<usize> = (0..files).map(|file| blob(&mut stream, &text_of(file, 2))).collect();
    ids.push(ids[0]);
    commit(&mut stream, "refs/heads/refused", base_commit + 100, Some(base_commit), &ids);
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

/// The index is younger than every file, as it is a while after a switch: else each turn finds files of the same second, whose
/// content has to be compared.
fn settle(copies: &[(&str, PathBuf)]) {
    std::thread::sleep(Duration::from_millis(1100));
    for (_, dir) in copies {
        git_ok(dir, &["update-index", "-q", "--refresh", "--force-write-index"]);
    }
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    if values.len().is_multiple_of(2) { (values[mid - 1] + values[mid]) / 2.0 } else { values[mid] }
}

/// One switch of a copy.
#[derive(Clone)]
struct Turn {
    /// The two calls that the app makes, or Git, in ms.
    both: f64,
    /// The first of them, which looks for large files that have to be downloaded.
    first: f64,
    steps: String,
    /// The old files that were kept open, and those that were looked at again and deleted through that handle.
    kept: usize,
    used: usize,
    /// The old files that were read.
    read: usize,
}

/// One switch of the copy to `target`. `is_refused`: it has to end with a refusal (of the second call: the first says nothing).
fn one(way: &str, dir: &Path, target: &str, is_refused: bool) -> Turn {
    std::thread::sleep(Duration::from_millis(env_usize("SGD_SPEED_REST_MS", 0) as u64));
    let ms = |started: Instant| started.elapsed().as_secs_f64() * 1000.0;
    if way == "git" {
        // (on Windows with what its installer sets)
        let settings = common::as_installed::variables();
        let started = Instant::now();
        let out = git_try_env(dir, settings, &["switch", "-q", target]);
        let took = ms(started);
        assert_eq!(out.ok(), !is_refused, "Git, {target}: {}", out.text());
        return Turn { both: took, first: 0.0, steps: String::new(), kept: 0, used: 0, read: 0 };
    }
    unsafe { std::env::set_var("SGD_OLD_BLOBS", way) };
    let (git, location) = (native(), location(dir));
    let handles = || [&marks::KEPT, &marks::USED, &marks::READ].map(|count| count.swap(0, Ordering::Relaxed));
    handles();
    marks::start();
    let started = Instant::now();
    let looked = git.bring_large_files_for_switch(&location, target, None, &Cancel::new());
    let first = ms(started);
    let done = git.switch_noticing(&location, target, None, &Cancel::new());
    let both = ms(started);
    let steps = marks::take();
    let [kept, used, read] = handles();
    assert!(!looked.expect("the first call"), "nothing is downloaded here");
    assert_eq!(done.is_ok(), !is_refused, "{way}, {target}: {:?}", done.err());
    Turn { both, first, steps, kept, used, read }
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

/// All copies to each of `targets` in turns.
fn measure(copies: &[(&str, PathBuf)], targets: &[&str], changed: Option<usize>, what: &str) {
    // (None: it is refused)
    let is_refused = changed.is_none();
    let mut times = vec![Vec::new(); copies.len()];
    let mut firsts = vec![Vec::new(); copies.len()];
    let mut steps = vec![Vec::new(); copies.len()];
    let mut handles = vec![Vec::new(); copies.len()];
    for turn in 0..=env_usize("SGD_SPEED_REPS", 5) {
        for target in targets {
            settle(copies);
            for at in (0..copies.len()).map(|at| (at + turn) % copies.len()) {
                let (way, dir) = &copies[at];
                let done = one(way, dir, target, is_refused);
                if turn > 0 {
                    times[at].push(done.both);
                    firsts[at].push(done.first);
                    steps[at].push(done.steps);
                    handles[at].push((done.kept, done.used, done.read));
                }
            }
            if turn > 0 {
                let all = copies.iter().zip(times.iter().zip(&handles)).map(|((way, _), (ms, handles))| {
                    let (kept, used, _) = handles[handles.len() - 1];
                    let handles =
                        if *way == "held" { format!(" ({kept} kept open, {used} used)") } else { String::new() };
                    format!("{way} {:.0}{handles}", ms[ms.len() - 1])
                });
                let all: Vec<String> = all.collect();
                println!("TURN|{what}|{turn} to {target}|{}", all.join(", "));
            }
        }
    }
    let said = git_ok(&copies[0].1, &["status", "--porcelain"]);
    for (way, dir) in copies {
        assert_eq!(git_ok(dir, &["status", "--porcelain"]), said, "{way}");
    }
    let git = times[0].clone();
    let all = copies.iter().zip(&times).zip(firsts.iter_mut().zip(steps.iter().zip(&handles)));
    for (((way, _), times), (firsts, (steps, handles))) in all {
        let mut beside: Vec<f64> = times.iter().zip(&git).map(|(ours, git)| ours / git).collect();
        let (least, most) = (times.iter().copied().fold(f64::MAX, f64::min), times.iter().copied().fold(0.0, f64::max));
        let (middle, of_git, first) = (median(&mut times.clone()), median(&mut git.clone()), median(firsts));
        println!(
            "EVIDENCE|{what}|{way}|{middle:.0} ms ({least:.0} to {most:.0})|to Git {:.2}, by turn {:.2}|the first call {first:.1} ms|{} turns",
            middle / of_git,
            median(&mut beside),
            times.len()
        );
        if *way != "git" {
            println!("STEPS|{what}|{way}|{}", own_times(steps));
            let range = |count: fn(&(usize, usize, usize)) -> usize| {
                let counts: Vec<usize> = handles.iter().map(count).collect();
                (counts.iter().min().copied().unwrap(), counts.iter().max().copied().unwrap())
            };
            let (kept, used, read) = (range(|counts| counts.0), range(|counts| counts.1), range(|counts| counts.2));
            println!(
                "HANDLES|{what}|{way}|old files, least and most: kept open {kept:?}|looked at again and deleted through it {used:?}|read {read:?}"
            );
            // The three ways are one program. What tells them apart has to be seen, or the figures say nothing.
            if let Some(changed) = changed {
                if *way == "file" {
                    assert!(read.0 >= changed, "`file` has to read every old file: {read:?}");
                } else if !what.starts_with("loose") && env_usize("SGD_SPEED_BYTES", 2048) > 1024 {
                    // (a small object in a file of its own may be a pointer by its length: then the file is read)
                    assert_eq!(read.1, 0, "`{way}` has to read none");
                }
                if *way == "held" && cfg!(windows) {
                    assert!(
                        kept.0 > 0 && used.0 > 0,
                        "`held` has to keep files open and to use them: {kept:?}, {used:?}"
                    );
                } else {
                    assert_eq!(kept.1, 0, "only `held` keeps files open, and only on Windows");
                }
            }
        }
    }
}

#[test]
#[ignore = "a measurement"]
fn old_blobs() {
    let words = |name: &str, default: &str| -> Vec<String> {
        std::env::var(name).unwrap_or(default.into()).split_whitespace().map(str::to_string).collect()
    };
    let (files, bytes) = (env_usize("SGD_SPEED_FILES", 10_000), env_usize("SGD_SPEED_BYTES", 2048));
    let sizes: Vec<usize> = words("SGD_SPEED_SIZES", "1000 10000").iter().map(|size| size.parse().unwrap()).collect();
    let ways = words("SGD_SPEED_WAYS", "file ask held");
    for kind in words("SGD_SPEED_KINDS", "loose whole deltas") {
        let sb = Sandbox::new("old_blobs");
        let names = std::iter::once("git").chain(ways.iter().map(String::as_str));
        let copies: Vec<(&str, PathBuf)> = names.map(|way| (way, sb.path(way))).collect();
        for (_, dir) in &copies {
            build(dir, files, &sizes, &kind);
        }
        for size in &sizes {
            let what = format!("{kind}, {bytes} bytes, {size} of {files}");
            measure(&copies, &[&format!("b{size}"), "main"], Some(*size), &what);
        }
        if env_usize("SGD_SPEED_REFUSED", 0) > 0 {
            for (_, dir) in &copies {
                let theirs = dir.join(path_of(files));
                std::fs::create_dir_all(theirs.parent().unwrap()).unwrap();
                std::fs::write(theirs, "somebody's\n").unwrap();
            }
            measure(&copies, &["refused"], None, &format!("{kind}, {bytes} bytes, refused {files} of {files}"));
        }
    }
}
