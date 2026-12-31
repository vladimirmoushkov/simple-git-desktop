//! How long the end of a cherry-pick that stopped takes, in repositories of 1,000 and 10,000 files. Two commits are picked;
//! the first changes 10 or 1,000 files, 5 of them in conflict, and the second 5 others.
//!
//! - pick-continue: everything is resolved and staged: `git cherry-pick --continue` (its editor is `:`, for which Git starts
//!   no program) against `Git::continue_cherry_pick_as_seen`. The second commit is picked, too;
//! - pick-skip: `git cherry-pick --skip` against `Git::lost_with_pick` (the question) and `Git::skip_cherry_pick_as_seen`,
//!   from the conflict. The second commit is picked, too;
//! - pick-abort: `git cherry-pick --abort` against the same question and `Git::abort_cherry_pick_as_seen`.
//!
//! Timed: the one Git process against those engine calls. Not timed: the pick that stops (by Git, in both copies), reading
//! its state, which the window shows already, and the comparison: the same commit ids, index, status, files and reflogs.
//! See `cells_speed/mod.rs` for the pairs and the variables.
//!
//! Run with `cargo test --test pick_end_speed -- --ignored --nocapture`. Result lines: `EVIDENCE|speed pick-continue|...`,
//! `pick-skip` and `pick-abort`.

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use cells::*;
use sgd_core::{Cancel, CherryPickState, Git, RepositoryLocation};
use std::path::Path;
use support::*;

const IN_CONFLICT: usize = 5;
/// Files of the second commit.
const SECOND: usize = 5;

#[derive(Clone, Copy, PartialEq)]
enum End {
    Continue,
    Skip,
    Abort,
}

struct Pick {
    twins: Twins,
    end: End,
    head: String,
    engine: Option<(Git, RepositoryLocation, CherryPickState)>,
}

fn time(pair: usize) -> i64 {
    T0 + 10_000 + 10 * pair as i64
}

fn build(dir: &Path, files: usize, changed: usize) {
    build_repository(dir, files, 50);
    let commit = |at: i64, message: &str| {
        git_ok(dir, &["add", "-A"]);
        git_dated_ok(dir, at, &["commit", "-q", "-m", message]);
    };
    git_ok(dir, &["switch", "-q", "-c", "topic"]);
    change(dir, 0..changed, 1_000);
    commit(T0 + 500, "first");
    change(dir, files - SECOND..files, 1_000);
    commit(T0 + 501, "second");
    git_ok(dir, &["switch", "-q", "main"]);
    change(dir, 0..IN_CONFLICT, 2_000);
    commit(T0 + 600, "main moved on");
    settle(dir);
}

impl Case for Pick {
    fn prepare(&mut self, pair: usize) {
        self.twins.both(|dir| {
            git_dated_ok(dir, time(pair), &["reset", "-q", "--hard", &self.head]);
            assert!(!git_dated_try(dir, time(pair) + 1, &["cherry-pick", "topic~1", "topic"]).ok());
            assert!(!git_ok(dir, &["ls-files", "--unmerged"]).is_empty());
            if self.end == End::Continue {
                change(dir, 0..IN_CONFLICT, 3_000);
                git_ok(dir, &["add", "-A"]);
            }
        });
        let git = native_dated(time(pair) + 2);
        let location = location(&self.twins.ours);
        let seen = git.read_cherry_pick_state(&location).expect("the state").expect("a cherry-pick");
        self.engine = Some((git, location, seen));
    }

    fn git(&mut self, pair: usize) {
        let args: &[&str] = match self.end {
            End::Continue => &["-c", "core.editor=:", "cherry-pick", "--continue"],
            End::Skip => &["cherry-pick", "--skip"],
            End::Abort => &["cherry-pick", "--abort"],
        };
        git_op(&self.twins.git, time(pair) + 2, args, None);
    }

    fn ours(&mut self, _pair: usize) {
        let (git, location, seen) = self.engine.as_ref().expect("prepared");
        let cancel = Cancel::new();
        let ask = || {
            let lost = git.lost_with_pick(location, seen).expect("the question");
            assert!(lost.staged.is_empty());
        };
        match self.end {
            End::Continue => {
                let done = git.continue_cherry_pick_as_seen(location, seen, None, &cancel).expect("the end");
                assert!(done.stop.is_none());
            }
            End::Skip => {
                ask();
                let done = git.skip_cherry_pick_as_seen(location, seen, None, &cancel).expect("the end");
                assert!(done.stop.is_none());
            }
            End::Abort => {
                ask();
                git.abort_cherry_pick_as_seen(location, seen, None, &cancel).expect("the abort");
            }
        }
    }

    fn check(&mut self, _pair: usize) {
        self.twins.assert_same("the end of the pick");
        let ours = &self.twins.ours;
        let made = git_ok(ours, &["rev-list", "--count", &format!("{}..HEAD", self.head)]);
        let expected = match self.end {
            End::Continue => "2",
            End::Skip => "1",
            End::Abort => "0",
        };
        assert_eq!(made.trim(), expected);
        assert!(git_ok(ours, &["status", "--porcelain"]).is_empty());
        assert!(!git_dir(ours).join("sequencer").exists() && !git_dir(ours).join("CHERRY_PICK_HEAD").exists());
    }

    fn finish(&mut self) {
        self.twins.fsck();
    }
}

fn run(name: &str, end: End) {
    let mut ratios = Vec::new();
    for (files, changed) in sizes(&[(1_000, 10), (10_000, 10), (10_000, 1_000)]) {
        let changed = changed.clamp(IN_CONFLICT, files - SECOND);
        let twins = Twins::new("cell_pick_end", |dir| build(dir, files, changed));
        let head = head_id(&twins.ours);
        let mut case = Pick { twins, end, head, engine: None };
        ratios.push(measure(name, &format!("files={files} changed={changed} conflicts={IN_CONFLICT}"), &mut case));
    }
    verdict(&ratios);
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn continuing_a_pick_against_git() {
    run("pick-continue", End::Continue);
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn skipping_a_commit_against_git() {
    run("pick-skip", End::Skip);
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn aborting_a_pick_against_git() {
    run("pick-abort", End::Abort);
}
