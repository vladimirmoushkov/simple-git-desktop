//! How long `Git::remove_worktree_with` takes next to `git worktree remove`, for a worktree of 1,000 tracked files
//! (and with `--force`, 1,000 more untracked ones; the app itself never forces it: it refuses a worktree with changes).
//! Measured in turns (Git, ours, ...) in two copies of one repository,
//! so that a busy machine slows both alike.
//!
//! Run with `cargo test --test native_worktree_remove_speed -- --ignored --nocapture`. `SGD_SPEED_FILES` sets the
//! number of files (1,000), `SGD_SPEED_IGNORED` the ignored files in each worktree (a tenth of the files),
//! `SGD_SPEED_REPS` the turns (3), `SGD_WRITERS` the numbers of workers to measure, in turn (`1,2,4`; `default` or
//! nothing: the machine's own rule), `SGD_SPEED_MAX` the largest ratio of ours to Git's that passes (1.5). Each result
//! is an `EVIDENCE|speed worktree-remove ...` line with the medians of the turns. With `SGD_SPEED_SETTLED=1` the files are
//! older than the index, so that nobody has to read them; with `SGD_SPEED_PACKED=1` the objects are in one pack, as after a
//! clone; `SGD_SPEED_ONLY` is `clean` or `forced` for one of the two; `SGD_SPEED_MARKS` is how many more removals print their steps
//! (`MARKS|...`, each with the milliseconds from the start to its end).

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use cells::{in_checkout, row_name, set_line_ends};
use sgd_core::native_write::marks;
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
    write(dir, ".gitignore", "ign/\n");
    git_ok(dir, &["add", "."]);
    git_dated_ok(dir, T0, &["commit", "-q", "-m", "first"]);
    if env_usize("SGD_SPEED_PACKED", 0) > 0 {
        git_ok(dir, &["repack", "-a", "-d", "-q"]);
    }
}

fn add_worktree(repo: &Path, root: &Path, name: &str, files: usize, extra: bool) -> std::path::PathBuf {
    let path = root.join(name);
    git_ok(repo, &["worktree", "add", "-q", "--detach", "--", &path.display().to_string()]);
    // the ignored files: a tenth of the tracked ones, or `SGD_SPEED_IGNORED` of them (a large ignored folder)
    for file in 0..env_usize("SGD_SPEED_IGNORED", files / 10) {
        write(&path, &format!("ign/i{file}.txt"), "ignored\n");
    }
    if extra {
        for file in 0..files {
            write(&path, &format!("extra/e{file:05}.txt"), "untracked\n");
        }
    }
    path
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn removing_a_worktree_is_not_much_slower_than_git() {
    let files = env_usize("SGD_SPEED_FILES", 1_000);
    let reps = env_usize("SGD_SPEED_REPS", 3);
    let limit: f64 = std::env::var("SGD_SPEED_MAX").ok().and_then(|v| v.parse().ok()).unwrap_or(1.5);
    let sb = Sandbox::new("rm_speed");
    let (git_root, our_root) = (sb.path("git"), sb.path("ours"));
    let (git_repo, our_repo) = (git_root.join("repo"), our_root.join("repo"));
    build(&git_repo, files);
    build(&our_repo, files);
    let mut worst: f64 = 0.0;
    let text = std::env::var("SGD_WRITERS").unwrap_or_default();
    let mut counts: Vec<Option<usize>> =
        text.split(',').map(str::trim).filter(|t| !t.is_empty()).map(|t| t.parse().ok()).collect();
    if counts.is_empty() {
        counts.push(None);
    }
    let only = std::env::var("SGD_SPEED_ONLY").unwrap_or_default();
    for (label, force, extra, workers) in
        counts.iter().flat_map(|&workers| [("clean", 0u8, false, workers), ("forced", 1u8, true, workers)])
    {
        if !only.is_empty() && only != label {
            continue;
        }
        sgd_core::native_write::worktree_writer::set_workers(workers);
        let mut git_times: Vec<Duration> = Vec::new();
        let mut our_times: Vec<Duration> = Vec::new();
        for turn in 0..reps + env_usize("SGD_SPEED_MARKS", 0) {
            let with_marks = turn >= reps;
            let name = format!("wt{label}{turn}");
            let git_path = add_worktree(&git_repo, &git_root, &name, files, extra);
            let our_path = add_worktree(&our_repo, &our_root, &name, files, extra);
            if env_usize("SGD_SPEED_SETTLED", 0) > 0 {
                std::thread::sleep(Duration::from_millis(1100));
                for path in [&git_path, &our_path] {
                    git_ok(path, &["update-index", "-q", "--refresh", "--force-write-index"]);
                }
            }
            let started = Instant::now();
            let mut args = vec!["worktree", "remove"];
            if force > 0 {
                args.push("--force");
            }
            let shown = git_path.display().to_string();
            args.push("--");
            args.push(&shown);
            git_timed_ok(&git_repo, &[], &args);
            if !with_marks {
                git_times.push(started.elapsed());
            }
            let git = native();
            let location = location(&our_repo);
            let tree = git
                .worktrees(&location)
                .unwrap()
                .into_iter()
                .find(|w| w.path.file_name() == our_path.file_name())
                .expect("the worktree");
            if with_marks {
                marks::start();
            }
            let started = Instant::now();
            git.remove_worktree_with(&location, &tree, force).expect("the removal");
            let took = started.elapsed();
            if with_marks {
                println!("MARKS|worktree-remove {label}|{:.1} ms|{}", took.as_secs_f64() * 1000.0, marks::take());
            } else {
                our_times.push(took);
            }
            assert!(!our_path.exists() && !git_path.exists());
        }
        git_times.sort();
        our_times.sort();
        let (g, o) = (git_times[reps / 2], our_times[reps / 2]);
        let ratio = o.as_secs_f64() / g.as_secs_f64();
        worst = worst.max(ratio);
        println!(
            "EVIDENCE|speed {} {label}{}{} files={files} ignored={} workers={} pairs={reps} git_ms={} \
             ours_ms={} ratio={ratio:.2}{}",
            row_name("worktree-remove"),
            if env_usize("SGD_SPEED_SETTLED", 0) > 0 { " settled" } else { "" },
            if env_usize("SGD_SPEED_PACKED", 0) > 0 { " packed" } else { "" },
            env_usize("SGD_SPEED_IGNORED", files / 10),
            workers.map_or("default".to_string(), |n| n.to_string()),
            g.as_millis(),
            o.as_millis(),
            if reps < 9 { " (functional run, not a measurement)" } else { "" }
        );
    }
    sgd_core::native_write::worktree_writer::set_workers(None);
    // The limit holds for the optimised build only: a debug build reports its numbers and does not fail on them.
    if cfg!(debug_assertions) {
        println!("EVIDENCE|speed worktree-remove (debug build: worst ratio {worst:.2}, limit {limit} not applied)");
    } else {
        assert!(worst <= limit, "ours is {worst:.2} times Git's, the limit is {limit}");
    }
}

/// Where a clean removal spends its time: the failpoints of the removal are the marks, so the product has no timing
/// code. Prints one `EVIDENCE|phase ...` line per phase (median of the turns).
#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn where_a_clean_removal_spends_its_time() {
    let files = env_usize("SGD_SPEED_FILES", 1_000);
    let reps = env_usize("SGD_SPEED_REPS", 3);
    let sb = Sandbox::new("rm_phases");
    let repo = sb.path("ours/repo");
    let root = sb.path("ours");
    build(&repo, files);
    const MARKS: [&str; 10] = [
        "start",
        "worktree-remove:checked",
        "worktree-remove:guarded",
        "worktree-remove:proved",
        "worktree-remove:ignored-gone",
        "worktree:removals",
        "worktree-remove:files-gone",
        "worktree-remove:leftovers-gone",
        "worktree-remove:folder-gone",
        "end",
    ];
    let mut spans: Vec<Vec<f64>> = vec![Vec::new(); MARKS.len() - 1];
    // the first count `SGD_WRITERS` names, for the moves the removal makes (the walk of the ignored files is serial here:
    // a failpoint is set)
    let workers =
        std::env::var("SGD_WRITERS").ok().and_then(|t| t.split(',').next().and_then(|n| n.trim().parse().ok()));
    sgd_core::native_write::worktree_writer::set_workers(workers);
    for turn in 0..reps {
        let path = add_worktree(&repo, &root, &format!("wtp{turn}"), files, false);
        let git = native();
        let location = location(&repo);
        let tree = git
            .worktrees(&location)
            .unwrap()
            .into_iter()
            .find(|w| w.path.file_name() == path.file_name())
            .expect("the worktree");
        let marks = std::rc::Rc::new(std::cell::RefCell::new(vec![(MARKS[0], Instant::now())]));
        let hook = marks.clone();
        sgd_core::native_write::set_failpoint(Some(Box::new(move |at| {
            if let Some(mark) = MARKS.iter().find(|m| **m == at) {
                hook.borrow_mut().push((mark, Instant::now()));
            }
            None
        })));
        git.remove_worktree_with(&location, &tree, 0).expect("the removal");
        sgd_core::native_write::set_failpoint(None);
        marks.borrow_mut().push((MARKS[MARKS.len() - 1], Instant::now()));
        let marks = marks.borrow();
        for (n, pair) in marks.windows(2).enumerate() {
            let at = MARKS.iter().position(|m| *m == pair[1].0).unwrap();
            spans[at - 1].push((pair[1].1 - pair[0].1).as_secs_f64() * 1000.0);
            let _ = n;
        }
    }
    sgd_core::native_write::worktree_writer::set_workers(None);
    // Git's side of the same removal: trace2's regions and child processes, the path left out
    let path = add_worktree(&repo, &root, "wtgit", files, false);
    let trace = sb.path("trace2.txt");
    let shown = path.display().to_string();
    let out = common::command()
        .arg("-C")
        .arg(&repo)
        .args(["worktree", "remove", "--", &shown])
        .env("GIT_TRACE2_PERF", &trace)
        .envs(common::as_installed::variables().iter().cloned())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    for line in std::fs::read_to_string(&trace).unwrap_or_default().lines() {
        if ["region_leave", "child_exit", "| exit "].iter().any(|k| line.contains(k)) {
            let fields: Vec<&str> = line.split('|').map(str::trim).collect();
            let joined = fields[1..].join(" ");
            let words: Vec<&str> =
                joined.split_whitespace().filter(|w| !w.contains(":/") && !w.contains('\\')).collect();
            println!("EVIDENCE|git-trace2|{}", words.join(" "));
        }
    }
    for (n, span) in spans.iter_mut().enumerate() {
        span.sort_by(|a, b| a.partial_cmp(b).unwrap());
        if let Some(middle) = span.get(span.len() / 2) {
            println!("EVIDENCE|phase files={files} to={} ms={middle:.0}", MARKS[n + 1]);
        }
    }
}
