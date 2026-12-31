//! Pull speed: the engine's fast-forward (`pull_with_progress`) against `git pull --progress --ff-only --no-rebase`, in
//! interleaved rounds, at two sizes, with and without a conversion rule, for a small change (1 % of the files) and a big
//! one (30 %). Not a test of behaviour: `#[ignore]`, run by hand with
//! `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1 cargo test --test native_pull_bench -- --ignored --nocapture`.
//!
//! Each round the server (a bare repository on the local disk) gets one more commit and both clones pull it, the engine
//! first in the even rounds and Git first in the odd ones. `SGD_BENCH_ROUNDS` (default 3) and `SGD_BENCH_SIZES` (default
//! 6000,20000) change the run; the output has one `PULL-SUMMARY` line for each fixture with the medians and their ratio.
#![cfg(windows)]

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{Scratch, init, oracle_command, run_git, serial, timed_command};
use sgd_core::{Cancel, Git};
use std::io::Write;
use std::process::Stdio;
use std::time::Instant;

/// Every blob has LF line ends, as in a normalised repository: what a rule like `* text eol=crlf` writes comes back to the
/// blob when it is read again, so a pull's own check of a file's content has nothing to disagree about.
fn body(number: usize, version: usize) -> String {
    let ending = "\n";
    format!("file number {number} version {version}{ending}$Id$\n{}{ending}", "x".repeat(60 + number % 90))
}

fn path_of(number: usize) -> String {
    format!("d{:03}/s{:02}/f{number}.txt", number % 100, number % 7)
}

/// A commit on `main` of the bare repository `bare`: `files` of the first commit, or the changed ones of a later one.
fn commit(bare: &std::path::Path, numbers: &[usize], version: usize, attributes: Option<&str>) {
    let mut child =
        oracle_command(bare).args(["fast-import", "--quiet"]).stdin(Stdio::piped()).spawn().expect("start fast-import");
    let mut input = Vec::new();
    let message = format!("version {version}");
    write!(
        input,
        "commit refs/heads/main\ncommitter T <t@example.com> {} +0000\ndata {}\n{message}\n",
        1_700_000_000 + version,
        message.len()
    )
    .unwrap();
    if version > 0 {
        input.extend(b"from refs/heads/main^0\n");
    }
    if let (0, Some(text)) = (version, attributes) {
        write!(input, "M 100644 inline .gitattributes\ndata {}\n{text}\n", text.len()).unwrap();
    }
    for number in numbers {
        let text = body(*number, version);
        write!(input, "M 100644 inline {}\ndata {}\n{text}\n", path_of(*number), text.len()).unwrap();
    }
    child.stdin.take().unwrap().write_all(&input).unwrap();
    assert!(child.wait().unwrap().success());
}

fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    sorted[sorted.len() / 2]
}

#[test]
#[ignore]
fn pull_matrix() {
    if !harness::enabled() {
        return;
    }
    let _serial = serial();
    init();
    let scratch = Scratch::new("pull_matrix");
    let engine = Git::native(harness::engine_variables());
    let rounds: usize = std::env::var("SGD_BENCH_ROUNDS").ok().and_then(|text| text.parse().ok()).unwrap_or(3);
    let sizes: Vec<usize> = std::env::var("SGD_BENCH_SIZES")
        .ok()
        .map(|text| text.split(',').filter_map(|part| part.parse().ok()).collect())
        .unwrap_or_else(|| vec![6000, 20000]);
    let fixtures: [(&str, Option<&str>); 2] = [("none", None), ("convert", Some("* text eol=crlf\nd*/s00/* ident\n"))];
    for files in sizes {
        for (label, attributes) in fixtures {
            for (change, percent) in [("small", 1usize), ("big", 30)] {
                let name = format!("pull{files}-{label}-{change}");
                let bare = scratch.path(&format!("{name}.git"));
                std::fs::create_dir_all(&bare).unwrap();
                run_git(&bare, &["init", "--quiet", "--bare", "--initial-branch=main"]);
                let all: Vec<usize> = (0..files).collect();
                commit(&bare, &all, 0, attributes);
                let address = bare.to_string_lossy().replace('\\', "/");
                let (git_clone, our_clone) =
                    (scratch.path(&format!("{name}-git")), scratch.path(&format!("{name}-ours")));
                for clone in [&git_clone, &our_clone] {
                    let status = oracle_command(&scratch.path(""))
                        .args(["clone", "--quiet", &address, clone.to_str().unwrap()])
                        .status()
                        .unwrap();
                    assert!(status.success());
                }
                // the files of a clone are as old as the clone's index in the second they were written; the guard treats such an
                // entry as too new to trust and compares the content, which is not what a pull minutes later does
                std::thread::sleep(std::time::Duration::from_secs(2));
                let location = engine.open(&our_clone).unwrap();
                let (mut ours, mut theirs) = (Vec::new(), Vec::new());
                for round in 0..rounds {
                    let changed: Vec<usize> =
                        (0..files).filter(|number| (number * 7 + round * 13) % 100 < percent).collect();
                    commit(&bare, &changed, round + 1, attributes);
                    let time_git = || {
                        let started = Instant::now();
                        let output = timed_command(&git_clone)
                            .args(["pull", "--progress", "--ff-only", "--no-rebase"])
                            .output()
                            .unwrap();
                        assert!(
                            output.status.success(),
                            "git pull said {}",
                            String::from_utf8_lossy(&output.stderr).chars().take(600).collect::<String>()
                        );
                        started.elapsed().as_secs_f64()
                    };
                    let time_ours = || {
                        let started = Instant::now();
                        engine.pull_with_progress(&location, None, &Cancel::new(), None).expect("the engine's pull");
                        started.elapsed().as_secs_f64()
                    };
                    let (a, b) = if round % 2 == 0 {
                        let a = time_ours();
                        (a, time_git())
                    } else {
                        let b = time_git();
                        (time_ours(), b)
                    };
                    ours.push(a);
                    theirs.push(b);
                    println!(
                        "PULL files={files} attrs={label} change={change} ({} files) round {round}: engine {a:.2}s, git {b:.2}s, ratio {:.2}",
                        changed.len(),
                        a / b
                    );
                }
                // the two clones must end alike
                let (x, y) =
                    (run_git(&git_clone, &["ls-files", "--stage"]), run_git(&our_clone, &["ls-files", "--stage"]));
                assert_eq!(x, y, "the clones differ after the pulls");
                println!(
                    "PULL-SUMMARY files={files} attrs={label} change={change}: median engine {:.2}s, git {:.2}s, pairs={rounds} ratio {:.2}{}",
                    median(&ours),
                    median(&theirs),
                    median(&ours) / median(&theirs),
                    if rounds < 9 { " (functional run, not a measurement)" } else { "" }
                );
            }
        }
    }
}
