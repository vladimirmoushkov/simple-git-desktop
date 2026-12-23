//! Measurements for the night runner (never run by the functional test commands: every test here is ignored).
//!
//! 1. `reads_after_a_count_are_not_slower_than_git`: after the whole-history count (which hands its repository
//!    handle back, M1 step 1), how long the next reads take: History's first page, the pending tip, a refresh (the
//!    status). Ours (a fresh `Git::native` per turn) and Git's own commands (what BUILD004 started for the same
//!    reads) alternate. `SGD_M1_REPO` is the large fixture (read only); `SGD_M1_SMALL=1` makes a 1,000-commit
//!    repository of its own instead.
//! 2. `large_text_file_diffs_are_not_slower_than_git`: the display patch and the export of a text file of
//!    `SGD_LARGE_MB` (7,64) MiB changed in the working copy, ours against `git diff`.
//!
//! `SGD_GIT_EXE` is the Git program of the baseline (default: `git`), `SGD_SPEED_REPS` the turns (9). Results are
//! `EVIDENCE|reopen ...` and `EVIDENCE|largefile ...` lines with medians in milliseconds.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::{Cancel, DiffKind, DiffRequest, Git};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use support::*;

fn reps() -> usize {
    std::env::var("SGD_SPEED_REPS").ok().and_then(|v| v.parse().ok()).unwrap_or(9)
}

/// What a line of fewer than 9 pairs ends with: `release.ps1 -RecordBenchmarks` takes no record from it.
fn short(pairs: usize) -> &'static str {
    if pairs < 9 { " (functional run, not a measurement)" } else { "" }
}

fn baseline_git(dir: &Path, args: &[&str]) -> Duration {
    let exe = std::env::var("SGD_GIT_EXE").unwrap_or_else(|_| "git".into());
    let started = Instant::now();
    let out = Command::new(exe)
        .arg("-C")
        .arg(dir)
        .args(["-c", "core.quotepath=false"])
        .args(args)
        .env("LC_ALL", "C")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .expect("git started");
    let elapsed = started.elapsed();
    assert!(out.status.success() || out.status.code() == Some(1), "git {args:?}");
    elapsed
}

fn median(mut times: Vec<Duration>) -> f64 {
    times.sort();
    times[times.len() / 2].as_secs_f64() * 1000.0
}

fn timed<R>(f: impl FnOnce() -> R) -> (R, Duration) {
    let started = Instant::now();
    let r = f();
    (r, started.elapsed())
}

/// 1,000 linear commits, written with `fast-import` (a fixture of its own).
fn small_repository(sb: &Sandbox) -> std::path::PathBuf {
    let dir = sb.path("small/repo");
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
    let mut stream = String::new();
    for n in 1..=1000 {
        let text = format!("file {n}\n");
        stream.push_str(&format!(
            "commit refs/heads/main\ncommitter Fixture Committer <committer@example.com> {} +0000\ndata 2\nc\n",
            T0 + n
        ));
        stream.push_str(&format!("M 100644 inline f{}.txt\ndata {}\n{text}\n", n % 50, text.len()));
    }
    use std::io::Write;
    let mut child = Command::new(std::env::var("SGD_GIT_EXE").unwrap_or_else(|_| "git".into()))
        .arg("-C")
        .arg(&dir)
        .args(["fast-import", "--quiet"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stream.as_bytes()).unwrap();
    assert!(child.wait().unwrap().success());
    git_ok(&dir, &["reset", "-q", "--hard", "main"]);
    dir
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn reads_after_a_count_are_not_slower_than_git() {
    let sb = Sandbox::new("reopen");
    let dir = match (std::env::var("SGD_M1_SMALL").ok(), std::env::var("SGD_M1_REPO").ok()) {
        (Some(_), _) => small_repository(&sb),
        (None, Some(repo)) => repo.into(),
        _ => {
            println!("skipped: set SGD_M1_REPO (a large fixture, read only) or SGD_M1_SMALL=1");
            return;
        }
    };
    let label = if std::env::var("SGD_M1_SMALL").is_ok() { "1k" } else { "large" };
    let n = reps();
    let head = git_ok(&dir, &["rev-parse", "HEAD"]).trim().to_string();
    let names = ["count", "page", "pending", "refresh"];
    let mut ours: Vec<Vec<Duration>> = vec![Vec::new(); 4];
    let mut theirs: Vec<Vec<Duration>> = vec![Vec::new(); 4];
    let run_ours = |ours: &mut Vec<Vec<Duration>>| {
        let git: Git = native();
        let location = git.open(&dir).expect("open");
        let (_, t) = timed(|| git.count_commits(&location, &head).expect("count"));
        ours[0].push(t);
        let (_, t) = timed(|| git.history_page(&location, &head, 0, 50).expect("page"));
        ours[1].push(t);
        let (_, t) = timed(|| git.read_pending_tip(&location, &head, true, &Cancel::new()).expect("pending"));
        ours[2].push(t);
        let (_, t) = timed(|| git.status(&location).expect("status"));
        ours[3].push(t);
    };
    let run_git = |theirs: &mut Vec<Vec<Duration>>| {
        theirs[0].push(baseline_git(&dir, &["rev-list", "--count", &head, "--"]));
        theirs[1].push(baseline_git(
            &dir,
            &["log", "--max-count=51", "-z", "--format=%H%x00%P%x00%an%x00%aI%x00%s", &head, "--"],
        ));
        theirs[2].push(baseline_git(
            &dir,
            &["log", "--max-count=1", "-z", "--format=%H%x00%P%x00%an%x00%aI%x00%s", &head, "--not", "--remotes", "--"],
        ));
        theirs[3].push(baseline_git(&dir, &["status", "--porcelain=v2", "-z", "--branch", "--untracked-files=all"]));
    };
    // One warm-up of each, then turns in alternating order.
    run_ours(&mut Vec::from([vec![], vec![], vec![], vec![]]));
    run_git(&mut Vec::from([vec![], vec![], vec![], vec![]]));
    for turn in 0..n {
        if turn % 2 == 0 {
            run_git(&mut theirs);
            run_ours(&mut ours);
        } else {
            run_ours(&mut ours);
            run_git(&mut theirs);
        }
    }
    for (i, name) in names.iter().enumerate() {
        let (o, g) = (median(ours[i].clone()), median(theirs[i].clone()));
        println!(
            "EVIDENCE|reopen {label} {name} pairs={n} git_ms={g:.1} ours_ms={o:.1} ratio={:.2}{}",
            o / g,
            short(n)
        );
    }
}

fn big_text(megabytes: usize, version: usize) -> String {
    let line = format!("line of text, version {version}, the quick brown fox jumps over the lazy dog\n");
    let mut text = String::with_capacity(megabytes << 20);
    let mut n = 0usize;
    while text.len() < megabytes << 20 {
        if n.is_multiple_of(97) {
            text.push_str(&format!("changed line {n} of version {version}\n"));
        } else {
            text.push_str(&line);
        }
        n += 1;
    }
    text
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn large_text_file_diffs_are_not_slower_than_git() {
    let sizes: Vec<usize> = std::env::var("SGD_LARGE_MB")
        .unwrap_or_else(|_| "7,64".into())
        .split(',')
        .filter_map(|s| s.trim().parse().ok())
        .collect();
    let n = reps();
    for mb in sizes {
        let sb = Sandbox::new("largefile");
        let dir = sb.path("repo");
        std::fs::create_dir_all(&dir).unwrap();
        git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
        git_ok(&dir, &["config", "user.name", COMMITTER.0]);
        git_ok(&dir, &["config", "user.email", COMMITTER.1]);
        git_ok(&dir, &["config", "core.autocrlf", "false"]);
        write(&dir, "big.txt", &big_text(mb, 0));
        git_ok(&dir, &["add", "."]);
        git_dated_ok(&dir, T0, &["commit", "-q", "-m", "first"]);
        write(&dir, "big.txt", &big_text(mb, 1));
        let git = native();
        let location = git.open(&dir).expect("open");
        let request = DiffRequest {
            directory: dir.clone(),
            path: "big.txt".into(),
            old_path: None,
            kind: DiffKind::Worktree,
            commit: None,
            parent: None,
            ignore_whitespace: false,
            full_context: false,
        };
        let diff_args = ["diff", "--no-ext-diff", "--no-color", "--", "big.txt"];
        let (mut go, mut gg, mut eo, mut eg) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for turn in 0..=n {
            let ours_turn = || {
                let (r, t) = timed(|| git.patch(&location, &request));
                r.expect("display patch");
                let mut sink = std::io::sink();
                let (r, t2) = timed(|| git.export_patch(&location, &request, &mut sink, None));
                r.expect("export");
                (t, t2)
            };
            let git_turn = || {
                let t = baseline_git(&dir, &diff_args);
                let t2 = baseline_git(&dir, &diff_args);
                (t, t2)
            };
            let ((a, b), (c, d)) = if turn % 2 == 0 {
                let g = git_turn();
                (ours_turn(), g)
            } else {
                let o = ours_turn();
                (o, git_turn())
            };
            if turn == 0 {
                continue; // warm-up
            }
            go.push(a);
            eo.push(b);
            gg.push(c);
            eg.push(d);
        }
        let (mo, mg) = (median(go), median(gg));
        println!(
            "EVIDENCE|largefile {mb}MiB display pairs={n} git_ms={mg:.1} ours_ms={mo:.1} ratio={:.2}{}",
            mo / mg,
            short(n)
        );
        let (mo, mg) = (median(eo), median(eg));
        println!(
            "EVIDENCE|largefile {mb}MiB export pairs={n} git_ms={mg:.1} ours_ms={mo:.1} ratio={:.2}{}",
            mo / mg,
            short(n)
        );
    }
}
