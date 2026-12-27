//! Times what the page "Compare branches" asks the engine against the Git command that answers the same, interleaved:
//! ours cold (a new engine and new caches for every sample) and warm (one engine, after its first read), Git with the
//! start of the program. Prints one line per series with the sample count, the median, the 95th percentile (nearest
//! rank) and the minimum, in milliseconds.
//!
//! `compare_timing <checkout> <what> <one> <two> [--samples N]`, `one` and `two` full commit ids.
//! `what`: `counts` (`rev-list --left-right --count`), `page` (the first 200 commits of `two..one`, `log
//! --max-count=201`), `files` (`diff --name-status -M one two`). Read-only. The Git program is the one
//! `SIMPLE_GIT_DESKTOP_TEST_GIT` names, else `git` on `PATH`. Run it with `GIT_CONFIG_GLOBAL` and
//! `GIT_CONFIG_NOSYSTEM=1` set, and `HOME` away from a real profile.

use sgd_core::{Cancel, Git, RepositoryLocation};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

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

/// One read of ours; the number of rows or commits it answered with.
fn ours(git: &Git, location: &RepositoryLocation, what: &str, one: &str, two: &str) -> usize {
    let cancel = Cancel::new();
    match what {
        "counts" => {
            let found = git.compare_commits(location, one, two, &cancel).expect("compare");
            found.ahead + found.behind
        }
        // (the total only says whether there is a next page)
        "page" => git.list_commits_without(location, one, two, 0, 200, 201, &cancel).expect("page").items.len(),
        "files" => git.list_changed_files(location, one, two, &cancel).expect("files").len(),
        other => panic!("unknown: {other}"),
    }
}

fn command(program: &Path, checkout: &Path, what: &str, one: &str, two: &str) {
    let (both, range) = (format!("{one}...{two}"), format!("{two}..{one}"));
    let arguments: Vec<&str> = match what {
        "counts" => vec!["rev-list", "--left-right", "--count", &both],
        "page" => vec!["log", "-z", "--format=%H%x00%P%x00%an%x00%aI%x00%s", "--max-count=201", &range],
        _ => vec!["diff", "--name-status", "-z", "-M", one, two],
    };
    let status = Command::new(program).arg("-C").arg(checkout).args(arguments).stdout(Stdio::piped()).output();
    assert!(status.expect("start Git").status.success(), "Git failed");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 4 {
        eprintln!("usage: compare_timing <checkout> <counts|page|files> <one> <two> [--samples N]");
        std::process::exit(2);
    }
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let samples: usize = value("--samples").and_then(|v| v.parse().ok()).unwrap_or(20).max(1);
    let checkout = PathBuf::from(&args[0]);
    let (what, one, two) = (args[1].as_str(), args[2].as_str(), args[3].as_str());
    let program = std::env::var_os("SIMPLE_GIT_DESKTOP_TEST_GIT").map_or_else(|| PathBuf::from("git"), PathBuf::from);

    let engine = || {
        let git = Git::native(Vec::new());
        let location = git.open(&checkout).expect("open");
        (git, location)
    };
    let (warm, warm_location) = engine();
    println!("rows: {}", ours(&warm, &warm_location, what, one, two));
    command(&program, &checkout, what, one, two);

    let (mut cold, mut after, mut theirs) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..samples {
        let started = Instant::now();
        let (git, location) = engine();
        ours(&git, &location, what, one, two);
        cold.push(started.elapsed().as_secs_f64() * 1000.0);
        assert!(git.cli_attempts().is_empty());

        let started = Instant::now();
        command(&program, &checkout, what, one, two);
        theirs.push(started.elapsed().as_secs_f64() * 1000.0);

        let started = Instant::now();
        ours(&warm, &warm_location, what, one, two);
        after.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    report("ours cold (open and read)", cold);
    report("ours warm", after);
    report("Git command", theirs);
}
