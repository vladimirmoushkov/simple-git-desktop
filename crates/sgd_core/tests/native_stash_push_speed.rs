//! How long `Git::stash` (push) takes next to `git stash push`, with 1,000 changed tracked files (and with
//! `--include-untracked`, 200 new files besides). Measured in turns (Git, ours, ...) in two copies of one repository,
//! so that a busy machine slows both alike.
//!
//! Run with `cargo test --test native_stash_push_speed -- --ignored --nocapture`. `SGD_SPEED_FILES` sets the number of
//! changed files (1,000), `SGD_SPEED_REPS` the turns (3), `SGD_SPEED_MAX` the largest ratio of ours to Git's that
//! passes (1.5). Each result is an `EVIDENCE|speed stash-push ...` line.

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use cells::{in_checkout, row_name, set_line_ends};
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
    set_line_ends(dir);
    for file in 0..files {
        write(dir, &path_of(file), &in_checkout(format!("file {file}\nthe quick brown fox jumps over the lazy dog\n")));
    }
    git_ok(dir, &["add", "."]);
    git_dated_ok(dir, T0, &["commit", "-q", "-m", "first"]);
}

fn change(dir: &Path, files: usize, turn: usize, fresh: usize) {
    for file in 0..files {
        write(
            dir,
            &path_of(file),
            &in_checkout(format!("file {file} turn {turn}\nthe quick brown fox jumps over the lazy dog\n")),
        );
    }
    for file in 0..fresh {
        write(dir, &format!("fresh{turn}/d{}/n{file}.txt", file % 5), &in_checkout("fresh\n".to_string()));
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
            git_timed_ok(&git_repo, &dated(T0 + 100 + turn as i64), &args);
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
            "EVIDENCE|speed {} {label} files={files} pairs={reps} git_ms={} ours_ms={} ratio={ratio:.2}{}",
            row_name("stash-push"),
            g.as_millis(),
            o.as_millis(),
            if reps < 9 { " (functional run, not a measurement)" } else { "" }
        );
    }
    assert!(worst <= limit, "ours is {worst:.2} times Git's, the limit is {limit}");
}

/// A large ignored folder next to a push with `--include-untracked`: Git does not walk into a folder that is ignored as a
/// whole, and the cleanup of the empty untracked folders after the push must not either. `SGD_SPEED_IGNORED` sets the
/// number of ignored files (50,000, ten in each folder), `SGD_SPEED_REPS` the turns (3). The files are written into the
/// test's temporary folder only (a few bytes each: the size is printed).
#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn pushing_with_untracked_files_does_not_walk_a_large_ignored_folder() {
    let ignored = env_usize("SGD_SPEED_IGNORED", 50_000);
    let reps = env_usize("SGD_SPEED_REPS", 3);
    let limit: f64 = std::env::var("SGD_SPEED_MAX").ok().and_then(|v| v.parse().ok()).unwrap_or(1.5);
    let sb = Sandbox::new("sp_ignored");
    let (git_repo, our_repo) = (sb.path("git/repo"), sb.path("ours/repo"));
    for dir in [&git_repo, &our_repo] {
        build(dir, 200);
        write(dir, ".gitignore", "node_modules/\n");
        git_ok(dir, &["add", ".gitignore"]);
        git_dated_ok(dir, T0 + 10, &["commit", "-q", "-m", "ignore"]);
        for file in 0..ignored {
            write(dir, &format!("node_modules/pkg{:05}/f{}.js", file / 10, file % 10), "x\n");
        }
    }
    let size: u64 = {
        fn walk(at: &Path) -> u64 {
            std::fs::read_dir(at)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| match e.metadata() {
                    Ok(m) if m.is_dir() => walk(&e.path()),
                    Ok(m) => m.len(),
                    Err(_) => 0,
                })
                .sum()
        }
        walk(&our_repo.join("node_modules"))
    };
    let mut git_times: Vec<Duration> = Vec::new();
    let mut our_times: Vec<Duration> = Vec::new();
    for turn in 0..reps {
        for dir in [&git_repo, &our_repo] {
            write(dir, &format!("fresh{turn}/new.txt"), "fresh\n");
            std::fs::create_dir_all(dir.join(format!("empty{turn}/inner"))).unwrap();
        }
        let started = Instant::now();
        git_timed_ok(&git_repo, &dated(T0 + 100 + turn as i64), &["stash", "push", "-q", "--include-untracked"]);
        git_times.push(started.elapsed());
        let git = native_dated(T0 + 100 + turn as i64);
        let location = location(&our_repo);
        let started = Instant::now();
        let result = git.stash(&location, None, true, &Cancel::new()).expect("the push");
        our_times.push(started.elapsed());
        assert!(result.created);
        assert!(git_ok(&our_repo, &["status", "--porcelain"]).trim().is_empty());
    }
    git_times.sort();
    our_times.sort();
    let (g, o) = (git_times[reps / 2], our_times[reps / 2]);
    let ratio = o.as_secs_f64() / g.as_secs_f64();
    println!(
        "EVIDENCE|speed stash-push-u-ignored ignored_files={ignored} ignored_bytes={size} pairs={reps} git_ms={} ours_ms={} ratio={ratio:.2}{}",
        g.as_millis(),
        o.as_millis(),
        if reps < 9 { " (functional run, not a measurement)" } else { "" }
    );
    assert!(ratio <= limit, "ours is {ratio:.2} times Git's, the limit is {limit}");
}

/// Changed Git LFS files, next to Git with git-lfs: many small ones, a large one (`SGD_SPEED_LARGE` MB, 500), and the large
/// one again when its content is in the store already.
#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn pushing_changed_lfs_files_next_to_git_with_git_lfs() {
    large_files_next_to_git_with_git_lfs(false);
}

/// The same files staged.
#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn staging_changed_lfs_files_next_to_git_with_git_lfs() {
    large_files_next_to_git_with_git_lfs(true);
}

fn large_files_next_to_git_with_git_lfs(stages: bool) {
    let what = if stages { "stage-lfs" } else { "stash-push-lfs" };
    let reps = env_usize("SGD_SPEED_REPS", 3);
    let large = env_usize("SGD_SPEED_LARGE", 500) * 1_000_000;
    let limit: f64 = std::env::var("SGD_SPEED_MAX").ok().and_then(|v| v.parse().ok()).unwrap_or(1.5);
    let content = |size: usize, turn: usize, file: usize| -> Vec<u8> {
        let mut bytes: Vec<u8> = (0..size).map(|i| (i / 251 + i * 7) as u8).collect();
        bytes[..16].copy_from_slice(&[(turn as u64).to_le_bytes(), (file as u64).to_le_bytes()].concat());
        bytes
    };
    let mut worst: f64 = 0.0;
    for (label, files, size, is_stored) in
        [("1000x4KB", 1_000, 4_096, false), ("large", 1, large, false), ("large-stored", 1, large, true)]
    {
        let sb = Sandbox::new(&format!("sp_{what}_{label}"));
        let (git_repo, our_repo) = (sb.path("git/repo"), sb.path("ours/repo"));
        let change = |dir: &Path, turn: usize| {
            for file in 0..files {
                std::fs::write(dir.join(format!("f{file}.bin")), content(size, turn, file)).unwrap();
            }
        };
        for dir in [&git_repo, &our_repo] {
            build(dir, 10);
            for (key, value) in [
                ("filter.lfs.clean", "git-lfs clean -- %f"),
                ("filter.lfs.smudge", "git-lfs smudge -- %f"),
                ("filter.lfs.process", "git-lfs filter-process"),
                ("core.hooksPath", ".git/HEAD"),
            ] {
                git_ok(dir, &["config", key, value]);
            }
            write(dir, ".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n");
            change(dir, 1_000_000);
            git_ok(dir, &["add", "."]);
            git_dated_ok(dir, T0 + 10, &["commit", "-q", "-m", "large"]);
        }
        let (mut git_times, mut our_times) = (Vec::new(), Vec::new());
        // (the first turn is not counted: where the content is to be there already, it brings it)
        for turn in 0..=reps {
            let number = if is_stored { 0 } else { turn };
            change(&git_repo, number);
            change(&our_repo, number);
            let started = Instant::now();
            let gits: &[&str] = if stages { &["add", "-A"] } else { &["stash", "push", "-q"] };
            git_timed_ok(&git_repo, &dated(T0 + 100 + turn as i64), gits);
            let theirs = started.elapsed();
            let git = native_dated(T0 + 100 + turn as i64);
            let location = location(&our_repo);
            let changes = if stages { git.status(&location).unwrap().changes } else { Vec::new() };
            let started = Instant::now();
            if stages {
                git.stage(&location, &changes).expect("the stage");
            } else {
                assert!(git.stash(&location, None, false, &Cancel::new()).expect("the push").created);
            }
            let ours = started.elapsed();
            if stages {
                let staged = |dir: &Path| git_ok(dir, &["ls-files", "--stage"]);
                assert_eq!(staged(&our_repo), staged(&git_repo));
                for dir in [&git_repo, &our_repo] {
                    git_ok(dir, &["reset", "-q", "--hard"]);
                }
            }
            assert!(git_ok(&our_repo, &["status", "--porcelain"]).trim().is_empty());
            if turn > 0 {
                git_times.push(theirs);
                our_times.push(ours);
            }
        }
        git_times.sort();
        our_times.sort();
        let ratio = our_times[reps / 2].as_secs_f64() / git_times[reps / 2].as_secs_f64();
        worst = worst.max(ratio);
        let spread = |times: &[Duration]| {
            format!("{}({}-{})", times[reps / 2].as_millis(), times[0].as_millis(), times[reps - 1].as_millis())
        };
        println!(
            "EVIDENCE|speed {what} {label} pairs={reps} git_ms={} ours_ms={} ratio={ratio:.2}",
            spread(&git_times),
            spread(&our_times)
        );
    }
    assert!(worst <= limit, "ours is {worst:.2} times Git's, the limit is {limit}");
}

/// What it costs a stash with new files to ask whether one of them is a tracked file under another spelling, which is
/// asked where `core.ignorecase` is on: few new files beside many tracked ones, in turns with Git, once with the setting
/// and once without. `SGD_SPEED_TRACKED` sets the number of tracked files (20,000, ten in each folder), `SGD_SPEED_REPS`
/// the turns (3).
#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn asking_for_other_spellings_costs_a_stash_little() {
    let tracked = env_usize("SGD_SPEED_TRACKED", 20_000);
    let reps = env_usize("SGD_SPEED_REPS", 3);
    let sb = Sandbox::new("sp_spelling");
    let places = [("git", "false"), ("git", "true"), ("ours", "false"), ("ours", "true")];
    let repos = places.map(|(who, folds)| sb.path(&format!("{who}-{folds}/repo")));
    for (dir, (_, folds)) in repos.iter().zip(places) {
        build(dir, 1);
        for file in 0..tracked {
            write(dir, &format!("d{:02}/s{:04}/file{file}.txt", file / 1000, file / 10), "one\n");
        }
        git_ok(dir, &["config", "core.ignorecase", folds]);
        git_ok(dir, &["add", "."]);
        git_dated_ok(dir, T0 + 10, &["commit", "-q", "-m", "files"]);
    }
    let mut times = places.map(|_| Vec::new());
    for turn in 0..reps {
        for (at, (dir, (who, _))) in repos.iter().zip(places).enumerate() {
            for file in 0..5 {
                write(dir, &format!("d{file:02}/s{:04}/fresh{turn}.txt", file * 100), "fresh\n");
            }
            let date = T0 + 100 + turn as i64;
            let (git, location) = (native_dated(date), location(dir));
            let started = Instant::now();
            match who {
                "git" => drop(git_timed_ok(dir, &dated(date), &["stash", "push", "-q", "--include-untracked"])),
                _ => assert!(git.stash(&location, None, true, &Cancel::new()).expect("the push").created),
            }
            times[at].push(started.elapsed());
        }
    }
    for ((who, folds), mut times) in places.into_iter().zip(times) {
        times.sort();
        println!(
            "EVIDENCE|speed stash-push-spelling {who} core.ignorecase={folds} tracked={tracked} reps={reps} median_us={} min_us={}{}",
            times[reps / 2].as_micros(),
            times[0].as_micros(),
            if reps < 9 { " (functional run, not a measurement)" } else { "" }
        );
    }
}

/// An ordinary stash without any rule for Git LFS. `SGD_SPEED_TRACKED` tracked files, of which `SGD_SPEED_FILES` are changed,
/// and as many new ones. With `SGD_SPEED_DIR` the repository stays there, so that two builds can take turns on it.
#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn an_ordinary_stash_by_itself() {
    let (tracked, files) = (env_usize("SGD_SPEED_TRACKED", 20_000), env_usize("SGD_SPEED_FILES", 1));
    let reps = env_usize("SGD_SPEED_REPS", 3);
    let sb = Sandbox::new("sp_ordinary");
    let dir = std::env::var_os("SGD_SPEED_DIR").map_or_else(|| sb.path("repo"), std::path::PathBuf::from);
    if !dir.join(".git").exists() {
        build(&dir, tracked);
        write(&dir, ".gitattributes", "*.png binary\n");
        git_ok(&dir, &["add", "."]);
        git_dated_ok(&dir, T0 + 10, &["commit", "-q", "-m", "rules"]);
    }
    let mut times = Vec::new();
    for turn in 0..reps {
        change(&dir, files, turn + 1, files);
        let git = native_dated(T0 + 100 + turn as i64);
        let location = location(&dir);
        let started = Instant::now();
        assert!(git.stash(&location, None, true, &Cancel::new()).expect("the push").created);
        times.push(started.elapsed().as_micros());
        git_ok(&dir, &["stash", "drop", "-q"]);
    }
    println!("EVIDENCE|speed stash-push-ordinary tracked={tracked} changed={files} new={files} us={times:?}");
}
