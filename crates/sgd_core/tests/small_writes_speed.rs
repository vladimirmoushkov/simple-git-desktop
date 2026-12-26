//! What the small steps of a day take next to Git's: a status, staging and unstaging one file, a commit of one file, and a
//! switch between branches that differ in 1 and in 2,000 files, in a repository of 2,000 and in one of 20,000 files. The
//! stage and the commit are measured once more right after the switch of 2,000 files, when the files are as new as the index.
//!
//! Each side does the steps in its own copy, one after the other; who begins alternates. The commits are measured with the
//! settings as they come and with `core.fsync=all` and `core.fsyncMethod=fsync`: with those, Git and the engine flush the same
//! kinds of files. What each of them flushes in one commit is printed beside (`EVIDENCE|flushes ...`).
//!
//! `SGD_SPEED_REPS` sets the counted rounds (11, made odd; one more comes first and isn't counted), `SGD_GIT_EXE` the Git
//! that is timed (the start of its process included; `git --version` is measured for that). Alone on the machine:
//! `cargo test --test small_writes_speed -- --ignored --nocapture --test-threads=1`.

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use cells::*;
use sgd_core::{Cancel, Change, native_write::flush};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};
use support::*;

/// The file that each round changes, stages and commits.
const ONE: &str = "one.txt";
const MANY: usize = 2_000;

fn rounds() -> usize {
    env_usize("SGD_SPEED_REPS", 11) | 1
}

/// `main`, and two branches beside it that differ from it in one file and in 2,000. Every file is older than the index.
fn build(dir: &Path, files: usize) {
    std::fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "-q", "--initial-branch=main"]);
    for (name, value) in [("user.name", COMMITTER.0), ("user.email", COMMITTER.1), ("core.autocrlf", "false")] {
        git_ok(dir, &["config", name, value]);
    }
    let mut stream = Vec::new();
    let mut commit = |branch: &str, from: &str, changed: usize, version: usize| {
        let head = format!(
            "commit refs/heads/{branch}\ncommitter Fixture Committer <committer@example.com> {T0} +0000\ndata 1\nc\n{from}"
        );
        stream.extend_from_slice(head.as_bytes());
        let texts = (0..changed).map(|file| (path_of(file), text_of(file, version)));
        for (name, text) in texts.chain((version == 0).then(|| (ONE.to_string(), "0\n".to_string()))) {
            stream.extend_from_slice(format!("M 100644 inline {name}\ndata {}\n{text}\n", text.len()).as_bytes());
        }
    };
    commit("main", "", files, 0);
    commit("few", "from refs/heads/main\n", 1, 1);
    commit("many", "from refs/heads/main\n", MANY, 2);
    stream.extend_from_slice(b"done\n");
    fast_import(dir, &stream);
    git_ok(dir, &["checkout", "-q", "-f", "main"]);
    settle(dir);
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Step {
    Switch(&'static str),
    Stage,
    Unstage,
    /// not measured: staged once more after the unstaging
    StageAgain,
    Status,
    Commit,
}

impl Step {
    fn name(self) -> String {
        match self {
            Step::Switch("few") => "switch, 1 file differs".into(),
            Step::Switch(_) => "switch, 2000 files differ".into(),
            Step::Stage => "stage one file".into(),
            Step::Unstage => "unstage one file".into(),
            Step::StageAgain => String::new(),
            Step::Status => "status, one file staged".into(),
            Step::Commit => "commit one file".into(),
        }
    }
}

/// The branch a switch of `round` goes to: there and back in turns.
fn target(branch: &'static str, round: usize) -> &'static str {
    if round.is_multiple_of(2) { branch } else { "main" }
}

fn by_git(dir: &Path, step: Step, round: usize, time: i64) -> Duration {
    let paths = format!("{ONE}\0");
    let from_input = ["--pathspec-from-file=-", "--pathspec-file-nul"];
    let message = format!("round {round}");
    let (args, input): (Vec<&str>, _) = match step {
        Step::Switch(branch) => (vec!["switch", "-q", target(branch, round)], None),
        Step::Stage | Step::StageAgain => ([&["add", "-A"][..], &from_input].concat(), Some(paths.as_bytes())),
        Step::Unstage => ([&["restore", "--staged"][..], &from_input].concat(), Some(paths.as_bytes())),
        // (as the app asked for it)
        Step::Status => (vec!["status", "--porcelain=v2", "--branch", "--untracked-files=all", "-z"], None),
        Step::Commit => (vec!["commit", "-q", "-m", &message], None),
    };
    let begun = Instant::now();
    git_op(dir, time, &args, input);
    begun.elapsed()
}

fn by_the_engine(dir: &Path, step: Step, round: usize, time: i64) -> Duration {
    let (git, at, cancel) = (native_dated(time), location(dir), Cancel::new());
    let changes: Vec<Change> = match step {
        Step::Stage | Step::StageAgain | Step::Unstage => {
            git.status(&at).unwrap().changes.into_iter().filter(|change| change.path == ONE).collect()
        }
        _ => Vec::new(),
    };
    let message = format!("round {round}");
    sgd_core::native_write::probe::begin();
    let begun = Instant::now();
    match step {
        Step::Switch(branch) => git.switch(&at, target(branch, round), None, &cancel).unwrap(),
        Step::Stage | Step::StageAgain => git.stage_cancellable(&at, &changes, &cancel).unwrap(),
        Step::Unstage => git.unstage_cancellable(&at, &changes, &cancel).unwrap(),
        Step::Status => assert_eq!(git.status(&at).unwrap().changes.len(), 1),
        Step::Commit => git.commit(&at, &message, None, None, &cancel).unwrap(),
    }
    let took = begun.elapsed();
    sgd_core::native_write::probe::mark("(the rest)");
    took
}

fn milliseconds(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}

fn median(mut values: Vec<f64>) -> (f64, f64, f64) {
    values.sort_by(f64::total_cmp);
    (values[values.len() / 2], values[0], values[values.len() - 1])
}

/// Runs `steps` in both copies round by round and prints the medians.
fn measure_steps(twins: &Twins, what: &str, steps: &[Step], clock: &mut i64) {
    let mut times: BTreeMap<usize, [Vec<f64>; 2]> = BTreeMap::new();
    let mut inside: BTreeMap<usize, Vec<Vec<(String, f64)>>> = BTreeMap::new();
    let commits = steps.contains(&Step::Commit);
    for round in 0..=rounds() {
        *clock += 1;
        for side in if round.is_multiple_of(2) { [0, 1] } else { [1, 0] } {
            let dir = [&twins.git, &twins.ours][side];
            for (at, step) in steps.iter().enumerate() {
                if *step == Step::Stage {
                    write(dir, ONE, &format!("{clock}\n"));
                }
                let took = [by_git, by_the_engine][side](dir, *step, round, *clock);
                let its_steps = sgd_core::native_write::probe::take();
                if round > 0 && side == 1 {
                    inside.entry(at).or_default().push(its_steps);
                }
                if round > 0 {
                    times.entry(at).or_default()[side].push(milliseconds(took));
                }
            }
        }
        let state = |dir: &Path| [git_ok(dir, &["rev-parse", "HEAD"]), git_ok(dir, &["status", "--porcelain"])];
        let (git, ours) = (state(&twins.git), state(&twins.ours));
        assert_eq!(ours, git, "{what}, round {round}");
        assert!(!commits || ours[1].is_empty(), "{what}, round {round}: {ours:?}");
    }
    for (at, rounds) in &inside {
        if !matches!(steps[*at], Step::Commit | Step::Stage) {
            continue;
        }
        // (a step that comes twice is told apart by its number; a round without it counts as 0)
        let mut names: Vec<String> = Vec::new();
        let mut table: Vec<BTreeMap<String, f64>> = Vec::new();
        for round in rounds {
            let mut row = BTreeMap::new();
            for (name, time) in round {
                let number = (1..).find(|number| !row.contains_key(&format!("{name} #{number}"))).unwrap();
                let name = format!("{name} #{number}");
                if !names.contains(&name) {
                    names.push(name.clone());
                }
                row.insert(name, *time);
            }
            table.push(row);
        }
        for name in names {
            let times: Vec<f64> = table.iter().map(|row| row.get(&name).copied().unwrap_or(0.0)).collect();
            let (time, least, most) = median(times);
            evidence(
                &format!("inside {}", steps[*at].name()),
                format!("{what} {name} median={time:.2} range={least:.2}-{most:.2}"),
            );
        }
    }
    for (at, [git, ours]) in times {
        if steps[at] == Step::StageAgain {
            continue;
        }
        let ((git, git_least, git_most), (ours, least, most)) = (median(git), median(ours));
        evidence(
            &format!("speed {}", steps[at].name()),
            format!(
                "{what} rounds={} git_ms={git:.1} ours_ms={ours:.1} ratio={:.2} git_range={git_least:.1}-{git_most:.1} \
                 ours_range={least:.1}-{most:.1}",
                rounds(),
                ours / git
            ),
        );
    }
}

/// What Git (by its own trace) and the engine flush in one commit of one file.
fn flushes(twins: &Twins, what: &str, clock: &mut i64) {
    *clock += 1;
    for dir in [&twins.git, &twins.ours] {
        write(dir, ONE, &format!("{clock}\n"));
        by_git(dir, Step::Stage, 0, *clock);
    }
    let trace = twins.sandbox.path("trace");
    let mut command = std::process::Command::new(git_program());
    command.current_dir(&twins.git).args(["commit", "-q", "-m", "flushes"]).env("GIT_TRACE2_EVENT", &trace);
    command.envs(base_variables()).envs(dated(*clock));
    assert!(command.status().unwrap().success());
    let trace = std::fs::read_to_string(&trace).unwrap();
    // (`"category":"fsync","name":"hardware-flush","count":4`, at the end of the process)
    let field = |line: &str, name: &str| {
        let rest = line.split_once(&format!("\"{name}\":"))?.1.trim_start_matches('"');
        Some(rest.split(['"', ',', '}']).next()?.to_string())
    };
    let counts: Vec<String> = trace
        .lines()
        .filter(|line| line.contains("\"category\":\"fsync\""))
        .filter_map(|line| Some(format!("{} {}", field(line, "name")?, field(line, "count")?)))
        .collect();
    std::fs::remove_file(twins.sandbox.path("trace")).unwrap();
    flush::record_for_tests(true);
    by_the_engine(&twins.ours, Step::Commit, 0, *clock);
    let ours = flush::record_for_tests(false);
    evidence("flushes in a commit", format!("{what} git=[{}] ours=[{}]", counts.join(", "), ours.join(", ")));
    // (the same commit in both, for the rounds that follow)
    let amend = ["commit", "-q", "--amend", "--allow-empty", "-m", "the same"];
    git_op(&twins.git, *clock, &amend, None);
    git_op(&twins.ours, *clock, &amend, None);
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn the_small_steps_of_a_day_against_git() {
    let begun = Instant::now();
    let started: Vec<f64> = (0..=rounds())
        .map(|_| {
            let begun = Instant::now();
            let output = std::process::Command::new(git_program()).arg("--version").output().unwrap();
            assert!(output.status.success());
            milliseconds(begun.elapsed())
        })
        .collect();
    let version = std::process::Command::new(git_program()).arg("--version").output().unwrap();
    evidence(
        "small writes",
        format!(
            "{} at {}, its start alone {:.1} ms; processors {}; checks of a debug build: {}",
            String::from_utf8_lossy(&version.stdout).trim(),
            git_program().display(),
            median(started).0,
            std::thread::available_parallelism().map_or(0, |count| count.get()),
            cfg!(debug_assertions)
        ),
    );
    for files in [2_000, 20_000] {
        let twins = Twins::new("small_writes", |dir| build(dir, files));
        let mut clock = T0 + 100;
        measure_steps(&twins, &format!("files={files}"), &[Step::Switch("few")], &mut clock);
        // (both are on `main` again: the last round is an odd one)
        for flushed in ["as it comes", "all"] {
            if flushed == "all" {
                twins.both(|dir| {
                    git_ok(dir, &["config", "core.fsync", "all"]);
                    git_ok(dir, &["config", "core.fsyncMethod", "fsync"]);
                });
            }
            twins.both(settle);
            let what = format!("files={files} flushed={flushed:?}");
            flushes(&twins, &what, &mut clock);
            let steps = [Step::Stage, Step::Unstage, Step::StageAgain, Step::Status, Step::Commit];
            measure_steps(&twins, &what, &steps, &mut clock);
            let after = format!("{what} after a switch of 2000");
            measure_steps(&twins, &after, &[Step::Switch("many"), Step::Stage, Step::Commit], &mut clock);
        }
        twins.fsck();
        evidence("small writes", format!("files={files} done after {:.0} s", begun.elapsed().as_secs_f64()));
    }
}
