//! How long a switch takes next to `git switch`, by the two calls that the app makes: `Git::bring_large_files_for_switch`,
//! which looks for files of Git LFS that would have to be downloaded, and `Git::switch_noticing`. In a repository of 10,000
//! files where 10, 1,000
//! and 10,000 of them differ between the branches, and where 10 differ and one folder has 20,000 other files beside its
//! tracked ones. The two are measured in turns (Git, ours, Git, ours, ...), in two
//! copies of one repository, going to the branch and back, so that a busy machine slows both alike.
//!
//! Run with `cargo test --test native_switch_speed -- --ignored --nocapture`. `SGD_SPEED_REPS` sets the number of
//! turns (3; each turn is two pairs, to the branch and back), `SGD_SPEED_FILES` the size of the repository (10,000),
//! `SGD_WRITERS` the numbers of writers to measure, in turn (`1,2,4,8`; `default` or nothing: the machine's own rule)
//! and `SGD_SPEED_MAX` the largest ratio of ours to Git's that passes (1.5). Each result is an
//! `EVIDENCE|speed switch ...` line: the medians of the pairs, their ratio, and the ratio of the means.

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use cells::{has_crlf, row_name, set_line_ends};
use sgd_core::{Cancel, Git, RepositoryLocation};
use std::io::Write;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};
use support::*;

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

fn text_of(file: usize, version: usize) -> String {
    let mut text = String::new();
    for line in 0..8 {
        text.push_str(&format!(
            "file {file} version {version} line {line}: the quick brown fox jumps over the lazy dog\n"
        ));
    }
    text
}

fn path_of(file: usize) -> String {
    format!("dir{:03}/sub{}/file{:05}.txt", file / 100, file % 3, file)
}

fn build(dir: &Path, files: usize, sizes: &[usize]) {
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
    stream.extend_from_slice(b"done\n");
    let mut command = common::command();
    command.current_dir(dir).args(["fast-import", "--quiet", "--done"]).stdin(Stdio::piped());
    for (name, value) in base_variables() {
        command.env(name, value);
    }
    let mut child = command.spawn().unwrap();
    child.stdin.take().unwrap().write_all(&stream).unwrap();
    assert!(child.wait().unwrap().success());
    git_ok(dir, &["checkout", "-q", "-f", "main"]);
}

fn time_git(dir: &Path, branch: &str) -> Duration {
    let started = Instant::now();
    git_timed_ok(dir, &[], &["switch", "-q", branch]);
    started.elapsed()
}

/// The switch as the app does it where nothing is changed.
fn switch_branch(git: &Git, location: &RepositoryLocation, branch: &str) {
    let cancel = Cancel::new();
    assert!(!git.bring_large_files_for_switch(location, branch, None, &cancel).expect("the look"));
    assert!(git.switch_noticing(location, branch, None, &cancel).expect("the switch").is_empty());
}

fn time_ours(dir: &Path, branch: &str) -> Duration {
    let (git, location) = (native(), location(dir));
    let started = Instant::now();
    switch_branch(&git, &location, branch);
    started.elapsed()
}

/// The writer counts `SGD_WRITERS` names (`None`: the machine's own rule).
fn writer_counts() -> Vec<Option<usize>> {
    let text = std::env::var("SGD_WRITERS").unwrap_or_default();
    let counts: Vec<Option<usize>> =
        text.split(',').map(str::trim).filter(|t| !t.is_empty()).map(|t| t.parse().ok()).collect();
    if counts.is_empty() { vec![None] } else { counts }
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    if values.len().is_multiple_of(2) { (values[mid - 1] + values[mid]) / 2.0 } else { values[mid] }
}

/// So many files that nobody tracks are in a folder that no switch here changes.
const OTHERS: usize = 20_000;

/// Puts `others` ignored files into the folder of a tracked one, or (0) takes them away again.
fn crowd(dir: &Path, file: usize, others: usize) {
    std::fs::write(dir.join(".git/info/exclude"), "*.other\n").unwrap();
    let folder = dir.join(path_of(file)).parent().unwrap().to_path_buf();
    if others == 0 {
        for number in 0..OTHERS {
            std::fs::remove_file(folder.join(format!("{number:05}.other"))).unwrap();
        }
    }
    for number in 0..others {
        std::fs::write(folder.join(format!("{number:05}.other")), "x").unwrap();
    }
    git_ok(dir, &["status", "--porcelain"]);
}

/// The turns between `main` and `b<size>`: the ratio of the medians.
fn measure(git_copy: &Path, our_copy: &Path, reps: usize, size: usize, what: &str) -> f64 {
    let branch = format!("b{size}");
    let (mut git_ms, mut our_ms) = (Vec::new(), Vec::new());
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    for _ in 0..reps {
        for target in [branch.as_str(), "main"] {
            git_ms.push(ms(time_git(git_copy, target)));
            our_ms.push(ms(time_ours(our_copy, target)));
        }
    }
    // one last look: the same result
    git_ok(git_copy, &["switch", "-q", &branch]);
    switch_branch(&native(), &location(our_copy), &branch);
    assert_eq!(git_ok(git_copy, &["status", "--porcelain"]), git_ok(our_copy, &["status", "--porcelain"]));
    assert_eq!(git_ok(git_copy, &["diff", "--stat"]), git_ok(our_copy, &["diff", "--stat"]), "the files are the same");
    git_ok(git_copy, &["switch", "-q", "main"]);
    switch_branch(&native(), &location(our_copy), "main");
    let pairs = git_ms.len();
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
    let mean_ratio = mean(&our_ms) / mean(&git_ms);
    let mut pair_ratios: Vec<f64> = our_ms.iter().zip(&git_ms).map(|(o, g)| o / g).collect();
    let pair_ratio = median(&mut pair_ratios);
    let (git_median, our_median) = (median(&mut git_ms.clone()), median(&mut our_ms.clone()));
    let ratio = our_median / git_median;
    evidence(
        &format!("speed {} {what}", row_name("switch")),
        format!(
            "pairs={pairs} git {git_median:.0} ms; ours {our_median:.0} ms; ratio {ratio:.2}; \
             mean ratio {mean_ratio:.2}; median pair ratio {pair_ratio:.2}; in turns{}",
            if pairs < 9 { " (functional run, not a measurement)" } else { "" }
        ),
    );
    ratio
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn switching_is_not_much_slower_than_git() {
    let files = env_usize("SGD_SPEED_FILES", 10_000);
    let reps = env_usize("SGD_SPEED_REPS", 3);
    let limit: f64 = std::env::var("SGD_SPEED_MAX").ok().and_then(|v| v.parse().ok()).unwrap_or(1.5);
    let sizes: Vec<usize> = [10usize, 1_000, 10_000].into_iter().map(|n| n.min(files)).collect();
    let sb = Sandbox::new("speed");
    let (git_copy, our_copy) = (sb.path("git"), sb.path("ours"));
    build(&git_copy, files, &sizes);
    build(&our_copy, files, &sizes);
    // warm both once, so the first turn does not pay for a cold cache
    for dir in [&git_copy, &our_copy] {
        git_ok(dir, &["status", "--porcelain"]);
    }
    let mut worst: f64 = 0.0;
    for writers in writer_counts() {
        sgd_core::native_write::worktree_writer::set_workers(writers);
        let shown = writers.map_or("default".to_string(), |n| n.to_string());
        for &size in &sizes {
            let ratio = measure(
                &git_copy,
                &our_copy,
                reps,
                size,
                &format!("{size} changed files in {files} writers={shown} as-in-app"),
            );
            worst = worst.max(ratio);
        }
        if has_crlf() {
            continue; // (the files beside the switched ones are not read)
        }
        for dir in [&git_copy, &our_copy] {
            crowd(dir, files / 2, OTHERS);
        }
        let size = sizes[0];
        let what = format!("{size} changed files in {files} beside {OTHERS} others writers={shown} as-in-app");
        worst = worst.max(measure(&git_copy, &our_copy, reps, size, &what));
        for dir in [&git_copy, &our_copy] {
            crowd(dir, files / 2, 0);
        }
    }
    sgd_core::native_write::worktree_writer::set_workers(None);
    assert!(worst <= limit, "the slowest ratio to Git was {worst:.2}, the limit is {limit}");
}
