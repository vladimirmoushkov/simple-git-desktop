//! How long the steps of a merge take, in repositories of 1,000 and 10,000 files, where the merged branch changes 10 or
//! 1,000 of them:
//!
//! - merge-fast-forward, merge: `git merge --no-stat --ff --no-edit -- side` against `Git::merge_branch`, where the
//!   checked-out branch has nothing of its own, and where it changed 10 other files. (`--no-stat`: Git else counts the
//!   changed lines for its last words, which the app does not show.)
//! - merge-conflict: the same, where both sides changed 5 files on the same lines: the merge stops;
//! - merge-commit: the commit that ends it, with everything resolved and staged: `git commit -q -m <message>` against
//!   `Git::commit_as_seen`;
//! - merge-abort: `git merge --abort` against `Git::merge_to_abort` (the question) and `Git::abort_merge_as_seen`. The
//!   question's own time is printed besides.
//!
//! Timed: the one Git process against those engine calls. Not timed: resetting `main` to where it was and what comes
//! before the step (by Git, in both copies), and the comparison: the same commit ids, index, status, files, reflogs and
//! files of a merge in progress. See `cells_speed/mod.rs` for the pairs and the variables.
//!
//! Run with `cargo test --test merge_speed -- --ignored --nocapture`. Result lines: `EVIDENCE|speed merge|...` and those
//! of the other steps.

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use cells::*;
use sgd_core::{Cancel, Git, RepositoryLocation, RepositoryStatus};
use std::path::Path;
use std::time::{Duration, Instant};
use support::*;

/// Files that only `main` changed.
const OWN: usize = 10;
/// Files that both sides changed.
const IN_CONFLICT: usize = 5;
const MESSAGE: &str = "joined";
const MERGE: [&str; 6] = ["merge", "--no-stat", "--ff", "--no-edit", "--", "side"];
/// What Git keeps beside the index about a merge.
const STATE: [&str; 5] = ["MERGE_HEAD", "MERGE_MSG", "MERGE_MODE", "ORIG_HEAD", "AUTO_MERGE"];

#[derive(Clone, Copy, PartialEq)]
enum Step {
    FastForward,
    Merge,
    Conflict,
    Commit,
    Abort,
}

struct Merge {
    twins: Twins,
    step: Step,
    /// `main` before the merge.
    head: String,
    engine: Option<(Git, RepositoryLocation, RepositoryStatus)>,
    /// How long the question before an abort took, for every pair.
    questions: Vec<Duration>,
}

fn time(pair: usize) -> i64 {
    T0 + 10_000 + 10 * pair as i64
}

/// `side` changes the first `changed` files, and `main` what `step` needs.
fn build(dir: &Path, files: usize, changed: usize, step: Step) {
    build_repository(dir, files, 50);
    let commit = |at: i64, message: &str| {
        git_ok(dir, &["add", "-A"]);
        git_dated_ok(dir, at, &["commit", "-q", "-m", message]);
    };
    git_ok(dir, &["switch", "-q", "-c", "side"]);
    change(dir, 0..changed, 1_000);
    commit(T0 + 500, "side");
    git_ok(dir, &["switch", "-q", "main"]);
    if step != Step::FastForward {
        change(dir, files - OWN..files, 2_000);
        if step != Step::Merge {
            change(dir, 0..IN_CONFLICT, 2_000);
        }
        commit(T0 + 600, "main moved on");
    }
    settle(dir);
}

fn unmerged(dir: &Path) -> usize {
    git_ok(dir, &["diff", "--name-only", "--diff-filter=U"]).lines().count()
}

impl Case for Merge {
    fn prepare(&mut self, pair: usize) {
        self.twins.both(|dir| {
            git_dated_ok(dir, time(pair), &["reset", "-q", "--hard", &self.head]);
            if matches!(self.step, Step::Commit | Step::Abort) {
                assert!(!git_dated_try(dir, time(pair) + 1, &MERGE).ok());
                assert_eq!(unmerged(dir), IN_CONFLICT);
            }
            if self.step == Step::Commit {
                change(dir, 0..IN_CONFLICT, 3_000);
                git_ok(dir, &["add", "-A"]);
            }
        });
        let git = native_dated(time(pair) + 2);
        let location = location(&self.twins.ours);
        let seen = git.status(&location).expect("status");
        self.engine = Some((git, location, seen));
    }

    fn git(&mut self, pair: usize) {
        let (dir, time) = (&self.twins.git, time(pair) + 2);
        match self.step {
            Step::FastForward | Step::Merge => git_op(dir, time, &MERGE, None),
            Step::Conflict => git_stops(dir, time, &MERGE),
            Step::Commit => git_op(dir, time, &["commit", "-q", "-m", MESSAGE], None),
            Step::Abort => git_op(dir, time, &["merge", "--abort"], None),
        }
    }

    fn ours(&mut self, _pair: usize) {
        let (git, location, seen) = self.engine.as_ref().expect("prepared");
        let cancel = Cancel::new();
        let merge = || git.merge_branch(location, "main", &self.head, "side", None, &cancel);
        match self.step {
            Step::FastForward | Step::Merge => merge().expect("the merge"),
            Step::Conflict => drop(merge().expect_err("a conflict")),
            Step::Commit => {
                git.commit_as_seen(location, MESSAGE, None, seen, None, &cancel).expect("the commit");
            }
            Step::Abort => {
                let started = Instant::now();
                let seen = git.merge_to_abort(location).expect("the question");
                self.questions.push(started.elapsed());
                assert!(seen.lost.is_empty());
                git.abort_merge_as_seen(location, &seen, None, &cancel).expect("the abort");
            }
        }
    }

    fn check(&mut self, _pair: usize) {
        self.twins.assert_same("merge");
        let state = |dir: &Path| STATE.map(|name| format!("{name}: {}\n", read(&git_dir(dir), name))).concat();
        self.twins.assert_texts("the files of the merge", &state(&self.twins.git), &state(&self.twins.ours));
        let ours = &self.twins.ours;
        assert_eq!(unmerged(ours), if self.step == Step::Conflict { IN_CONFLICT } else { 0 });
        assert_eq!(head_id(ours) == self.head, matches!(self.step, Step::Conflict | Step::Abort));
        assert_eq!(git_ok(ours, &["status", "--porcelain"]).is_empty(), self.step != Step::Conflict);
    }

    fn finish(&mut self) {
        self.twins.fsck();
    }
}

fn run(name: &str, step: Step) {
    let mut ratios = Vec::new();
    for (files, changed) in sizes(&[(1_000, 10), (10_000, 10), (10_000, 1_000)]) {
        let changed = changed.clamp(IN_CONFLICT, files - OWN);
        let twins = Twins::new("cell_merge", |dir| build(dir, files, changed, step));
        let head = head_id(&twins.ours);
        let mut case = Merge { twins, step, head, engine: None, questions: Vec::new() };
        let conflicts = if matches!(step, Step::FastForward | Step::Merge) {
            String::new()
        } else {
            format!(" conflicts={IN_CONFLICT}")
        };
        let detail = format!("files={files} changed={changed}{conflicts}");
        ratios.push(measure(name, &detail, &mut case));
        if step == Step::Abort {
            // (the first pair is not counted)
            let mut questions = case.questions.split_off(1);
            questions.sort();
            let median = questions[questions.len() / 2].as_secs_f64() * 1000.0;
            evidence(&format!("speed {}", row_name(name)), format!("{detail}, of that the question: {median:.1} ms"));
        }
    }
    verdict(&ratios);
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn a_fast_forward_against_git() {
    run("merge-fast-forward", Step::FastForward);
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn a_merge_against_git() {
    run("merge", Step::Merge);
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn a_merge_that_stops_against_git() {
    run("merge-conflict", Step::Conflict);
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn the_commit_of_a_merge_against_git() {
    run("merge-commit", Step::Commit);
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn aborting_a_merge_against_git() {
    run("merge-abort", Step::Abort);
}
