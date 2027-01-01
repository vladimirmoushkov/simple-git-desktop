//! How long `Git::take_conflict_side` takes next to `git checkout --ours` and `git add`, in a repository of 1,000
//! tracked files where 20 paths conflict (each taken in turn). Git and ours alternate in two copies of one repository.
//!
//! Run with `cargo test --test native_conflict_side_speed -- --ignored --nocapture`. `SGD_SPEED_FILES` sets the number of
//! files (1,000), `SGD_SPEED_REPS` the turns (3), `SGD_SPEED_MAX` the largest ratio that passes (1.5). Each result is
//! an `EVIDENCE|speed conflict-side ...` line.

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use cells::{in_checkout, row_name, set_line_ends};
use sgd_core::{Cancel, ConflictSide};
use std::path::Path;
use std::time::{Duration, Instant};
use support::*;

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

fn path_of(file: usize) -> String {
    format!("dir{:03}/sub{}/file{:05}.txt", file / 100, file % 3, file)
}

const CONFLICTS: usize = 20;

fn build(dir: &Path, files: usize) {
    std::fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(dir, &["config", "user.name", COMMITTER.0]);
    git_ok(dir, &["config", "user.email", COMMITTER.1]);
    set_line_ends(dir);
    for file in 0..files {
        write(dir, &path_of(file), &in_checkout(format!("file {file}\nthe quick brown fox jumps over the lazy dog\n")));
    }
    git_ok(dir, &["add", "."]);
    git_dated_ok(dir, T0, &["commit", "-q", "-m", "first"]);
    git_ok(dir, &["switch", "-q", "-c", "theirs"]);
    for file in 0..CONFLICTS {
        write(dir, &path_of(file), &in_checkout(format!("theirs {file}\n")));
    }
    git_ok(dir, &["commit", "-q", "-am", "theirs"]);
    git_ok(dir, &["switch", "-q", "main"]);
    for file in 0..CONFLICTS {
        write(dir, &path_of(file), &in_checkout(format!("ours {file}\n")));
    }
    git_dated_ok(dir, T0 + 5, &["commit", "-q", "-am", "ours"]);
    let merged = git_dated_try(dir, T0 + 9, &["merge", "theirs"]);
    assert!(!merged.ok());
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn taking_a_side_is_not_much_slower_than_git() {
    let files = env_usize("SGD_SPEED_FILES", 1_000);
    let reps = env_usize("SGD_SPEED_REPS", 3);
    let limit: f64 = std::env::var("SGD_SPEED_MAX").ok().and_then(|v| v.parse().ok()).unwrap_or(1.5);
    let mut git_times: Vec<Duration> = Vec::new();
    let mut our_times: Vec<Duration> = Vec::new();
    for turn in 0..reps {
        let sb = Sandbox::new(&format!("cs_speed_{turn}"));
        let (git_repo, our_repo) = (sb.path("git/repo"), sb.path("ours/repo"));
        build(&git_repo, files);
        build(&our_repo, files);
        let started = Instant::now();
        for file in 0..CONFLICTS {
            let path = path_of(file);
            git_timed_ok(&git_repo, &[], &["checkout", "--theirs", "--", &path]);
            git_timed_ok(&git_repo, &[], &["add", "-A", "--", &path]);
        }
        git_times.push(started.elapsed());
        let git = native_dated(T0 + 100);
        let location = location(&our_repo);
        let started = Instant::now();
        for file in 0..CONFLICTS {
            git.take_conflict_side(&location, &path_of(file), ConflictSide::Theirs, &Cancel::new()).expect("the side");
        }
        our_times.push(started.elapsed());
        assert!(git_ok(&our_repo, &["ls-files", "--unmerged"]).trim().is_empty());
    }
    git_times.sort();
    our_times.sort();
    let (g, o) = (git_times[reps / 2], our_times[reps / 2]);
    let ratio = o.as_secs_f64() / g.as_secs_f64();
    println!(
        "EVIDENCE|speed {} files={files} conflicts={CONFLICTS} pairs={reps} git_ms={} ours_ms={} ratio={ratio:.2}{}",
        row_name("conflict-side"),
        g.as_millis(),
        o.as_millis(),
        if reps < 9 { " (functional run, not a measurement)" } else { "" }
    );
    assert!(ratio <= limit, "ours is {ratio:.2} times Git's, the limit is {limit}");
}
