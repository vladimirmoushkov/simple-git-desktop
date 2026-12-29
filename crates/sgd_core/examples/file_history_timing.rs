//! Times the history of one file against the Git command that answers the same, interleaved: ours cold (a new engine for
//! every sample) and warm (one engine, after its first read), Git with the start of the program. Prints one line per
//! series with the sample count, the median, the 95th percentile (nearest rank) and the minimum, in milliseconds.
//!
//! `file_history_timing <checkout> <path> [--no-follow] [--all] [--samples N] [--once]`: the first page of 200 commits
//! from HEAD, or with `--all` every page. `--once` reads once and prints that time alone, what a program that has read
//! nothing yet waits. Read-only. The Git program is the one `SIMPLE_GIT_DESKTOP_TEST_GIT` names, else `git` on `PATH`.
//! Run it with `GIT_CONFIG_GLOBAL` and `GIT_CONFIG_NOSYSTEM=1` set, and `HOME` away from a real profile.

use sgd_core::{Cancel, FileHistoryFrom, FileHistoryRequest, Git, RepositoryLocation};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

const PAGE: usize = 200;

fn percentile(sorted: &[f64], fraction: f64) -> f64 {
    let rank = ((fraction * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len());
    sorted[rank - 1]
}

fn report(label: &str, mut samples: Vec<f64>) {
    samples.sort_by(|a, b| a.total_cmp(b));
    println!(
        "{label}: n={} median={:.2} p95={:.2} min={:.2} max={:.2} ms",
        samples.len(),
        percentile(&samples, 0.5),
        percentile(&samples, 0.95),
        samples[0],
        samples[samples.len() - 1]
    );
}

struct Question {
    path: String,
    follow: bool,
    all: bool,
}

/// One read of ours; the number of commits it answered with.
fn ours(git: &Git, location: &RepositoryLocation, question: &Question) -> usize {
    let mut from = FileHistoryFrom::Page(0);
    let mut found = 0;
    loop {
        let request = FileHistoryRequest {
            tip: "HEAD".to_string(),
            path: question.path.as_bytes().to_vec(),
            follow: question.follow,
            search: String::new(),
            from,
            page_size: PAGE,
        };
        let page = git.file_history(location, &request, &Cancel::new()).expect("history");
        found += page.entries.len();
        match page.next {
            Some(place) if question.all => from = FileHistoryFrom::Place(place),
            _ => return found,
        }
    }
}

fn command(program: &Path, checkout: &Path, question: &Question) {
    let follow = if question.follow { "--follow" } else { "--no-follow" };
    let mut command = Command::new(program);
    command.arg("-C").arg(checkout).args(["--literal-pathspecs", "log", follow, "--name-status", "-z"]);
    command.arg("--format=%H%x00%P%x00%an%x00%aI%x00%s");
    if !question.all {
        // (one more than the page, as ours reads to know whether there is a next one)
        command.arg(format!("--max-count={}", PAGE + 1));
    }
    let output = command.args(["HEAD", "--", &question.path]).stdout(Stdio::piped()).output();
    assert!(output.expect("start Git").status.success(), "Git failed");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!("usage: file_history_timing <checkout> <path> [--no-follow] [--all] [--samples N] [--once]");
        std::process::exit(2);
    }
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let given = |name: &str| args.iter().any(|a| a == name);
    let samples: usize = value("--samples").and_then(|v| v.parse().ok()).unwrap_or(20).max(1);
    let checkout = PathBuf::from(&args[0]);
    let question = Question { path: args[1].clone(), follow: !given("--no-follow"), all: given("--all") };
    let program = std::env::var_os("SIMPLE_GIT_DESKTOP_TEST_GIT").map_or_else(|| PathBuf::from("git"), PathBuf::from);

    let engine = || {
        let git = Git::native(Vec::new());
        let location = git.open(&checkout).expect("open");
        (git, location)
    };
    if given("--once") {
        let started = Instant::now();
        let (git, location) = engine();
        let found = ours(&git, &location, &question);
        println!("{:.2} {found}", started.elapsed().as_secs_f64() * 1000.0);
        return;
    }
    let (warm, warm_location) = engine();
    println!("commits: {}", ours(&warm, &warm_location, &question));
    command(&program, &checkout, &question);

    let (mut cold, mut after, mut theirs) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..samples {
        let started = Instant::now();
        let (git, location) = engine();
        ours(&git, &location, &question);
        cold.push(started.elapsed().as_secs_f64() * 1000.0);
        assert!(git.cli_attempts().is_empty());

        let started = Instant::now();
        command(&program, &checkout, &question);
        theirs.push(started.elapsed().as_secs_f64() * 1000.0);

        let started = Instant::now();
        ours(&warm, &warm_location, &question);
        after.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    report("ours cold (open and read)", cold);
    report("ours warm", after);
    report("Git command", theirs);
}
