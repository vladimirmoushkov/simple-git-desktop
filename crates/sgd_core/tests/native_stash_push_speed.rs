//! How long `Git::stash` (push) takes next to `git stash push`, with 1,000 changed tracked files (and with
//! `--include-untracked`, 200 new files besides). Measured in turns (Git, ours, ...) in two copies of one repository,
//! so that a busy machine slows both alike.
//!
//! Run with `cargo test --test native_stash_push_speed -- --ignored --nocapture`. `SGD_SPEED_FILES` sets the number of
//! changed files (1,000), `SGD_SPEED_REPS` the turns (3), `SGD_SPEED_MAX` the largest ratio of ours to Git's that
//! passes (1.5). Each result is an `EVIDENCE|speed stash-push ...` line.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use std::path::Path;
use std::time::{Duration, Instant};
use support::*;

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

fn path_of(file: usize) -> String {
    format!("dir{:03}/sub{}/file{:05}.txt", file / 100, file % 3, file)
}

fn build(dir: &Path, files: usize) {
    std::fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(dir, &["config", "user.name", COMMITTER.0]);
    git_ok(dir, &["config", "user.email", COMMITTER.1]);
    git_ok(dir, &["config", "core.autocrlf", "false"]);
    for file in 0..files {
        write(dir, &path_of(file), &format!("file {file}\nthe quick brown fox jumps over the lazy dog\n"));
    }
    git_ok(dir, &["add", "."]);
    git_dated_ok(dir, T0, &["commit", "-q", "-m", "first"]);
}

fn change(dir: &Path, files: usize, turn: usize, fresh: usize) {
    for file in 0..files {
        write(dir, &path_of(file), &format!("file {file} turn {turn}\nthe quick brown fox jumps over the lazy dog\n"));
    }
    for file in 0..fresh {
        write(dir, &format!("fresh{turn}/d{}/n{file}.txt", file % 5), "fresh\n");
    }
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn pushing_a_stash_is_not_much_slower_than_git() {
    let files = env_usize("SGD_SPEED_FILES", 1_000);
    let reps = env_usize("SGD_SPEED_REPS", 3);
    let limit: f64 = std::env::var("SGD_SPEED_MAX").ok().and_then(|v| v.parse().ok()).unwrap_or(1.5);
    let sb = Sandbox::new("sp_speed");
    let (git_repo, our_repo) = (sb.path("git/repo"), sb.path("ours/repo"));
    build(&git_repo, files);
    build(&our_repo, files);
    let mut worst: f64 = 0.0;
    for (label, untracked, fresh) in [("tracked", false, 0usize), ("with-untracked", true, 200usize)] {
        let mut git_times: Vec<Duration> = Vec::new();
        let mut our_times: Vec<Duration> = Vec::new();
        for turn in 0..reps {
            let turn = turn + if untracked { 100 } else { 0 };
            change(&git_repo, files, turn, fresh);
            change(&our_repo, files, turn, fresh);
            let started = Instant::now();
            let mut args = vec!["stash", "push", "-q"];
            if untracked {
                args.push("--include-untracked");
            }
            git_dated_ok(&git_repo, T0 + 100 + turn as i64, &args);
            git_times.push(started.elapsed());
            let git = native_dated(T0 + 100 + turn as i64);
            let location = location(&our_repo);
            let started = Instant::now();
            let result = git.stash(&location, None, untracked, &Cancel::new()).expect("the push");
            our_times.push(started.elapsed());
            assert!(result.created);
            assert!(git_ok(&our_repo, &["status", "--porcelain"]).trim().is_empty());
        }
        git_times.sort();
        our_times.sort();
        let (g, o) = (git_times[reps / 2], our_times[reps / 2]);
        let ratio = o.as_secs_f64() / g.as_secs_f64();
        worst = worst.max(ratio);
        println!(
            "EVIDENCE|speed stash-push {label} files={files} git_ms={} ours_ms={} ratio={ratio:.2}",
            g.as_millis(),
            o.as_millis()
        );
    }
    assert!(worst <= limit, "ours is {worst:.2} times Git's, the limit is {limit}");
}
