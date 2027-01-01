//! How long `Git::cherry_pick` takes next to `git cherry-pick -x`, for one commit and for ten, each changing 5 files, and
//! for one that changes 1,000, onto a branch that moved on meanwhile (so every pick is a three-way merge that succeeds),
//! in repositories of 1,000 and 10,000 files.
//!
//! Timed: the one Git process against the one engine call. Not timed: resetting `main` to where it was (by Git, in
//! both copies) and the comparison (the same commit ids, index, status, files and reflogs). See `cells_speed/mod.rs`
//! for the pairs and the variables.
//!
//! Run with `cargo test --test cherry_pick_speed -- --ignored --nocapture`. Result lines:
//! `EVIDENCE|speed cherry-pick|...`.

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use cells::*;
use sgd_core::{Cancel, CherryPickOptions, Git, RepositoryLocation};
use std::path::Path;
use support::*;

const PER_COMMIT: usize = 5;

struct Pick {
    twins: Twins,
    /// `main` before the pick, and the commits to pick, oldest first.
    base: String,
    commits: Vec<String>,
    engine: Option<(Git, RepositoryLocation)>,
}

fn time(pair: usize) -> i64 {
    T0 + 10_000 + pair as i64
}

/// `topic`: `commits` commits of `per_commit` files each; `main`: one commit of other files on the same base.
fn build(dir: &Path, files: usize, commits: usize, per_commit: usize) {
    build_repository(dir, files, 100);
    git_ok(dir, &["switch", "-q", "-c", "topic"]);
    for n in 0..commits {
        change(dir, n * per_commit..(n + 1) * per_commit, 1_000);
        git_ok(dir, &["add", "-A"]);
        git_dated_ok(dir, T0 + 500 + n as i64, &["commit", "-q", "-m", &format!("topic {n}")]);
    }
    git_ok(dir, &["switch", "-q", "main"]);
    change(dir, files - PER_COMMIT..files, 2_000);
    git_ok(dir, &["add", "-A"]);
    git_dated_ok(dir, T0 + 900, &["commit", "-q", "-m", "main moved on"]);
    settle(dir);
}

impl Case for Pick {
    fn prepare(&mut self, pair: usize) {
        self.twins.both(|dir| {
            git_dated_ok(dir, time(pair), &["reset", "-q", "--hard", &self.base]);
        });
        self.engine = Some((native_dated(time(pair)), location(&self.twins.ours)));
    }

    fn git(&mut self, pair: usize) {
        let mut args = vec!["cherry-pick", "-x"];
        args.extend(self.commits.iter().map(String::as_str));
        git_op(&self.twins.git, time(pair), &args, None);
    }

    fn ours(&mut self, _pair: usize) {
        let (git, location) = self.engine.as_ref().expect("prepared");
        let result = git
            .cherry_pick(location, &self.commits, &CherryPickOptions::default(), None, &Cancel::new())
            .expect("the cherry-pick");
        assert!(result.stop.is_none(), "the pick stopped");
    }

    fn check(&mut self, _pair: usize) {
        self.twins.assert_same("cherry-pick");
        let picked = git_ok(&self.twins.ours, &["rev-list", "--count", &format!("{}..HEAD", self.base)]);
        assert_eq!(picked.trim(), self.commits.len().to_string());
    }

    fn finish(&mut self) {
        self.twins.fsck();
    }
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn cherry_picking_against_git() {
    let mut ratios = Vec::new();
    // (the second number: the files of all commits)
    for (files, changed) in sizes(&[(1_000, 5), (10_000, 5), (10_000, 50), (10_000, 1_000)]) {
        let is_large = changed >= 1_000;
        let (commits, per_commit) =
            if is_large { (1, changed.min(files - PER_COMMIT)) } else { (changed.div_ceil(PER_COMMIT), PER_COMMIT) };
        let twins = Twins::new("cell_pick", |dir| build(dir, files, commits, per_commit));
        let base = head_id(&twins.ours);
        let list = git_ok(&twins.ours, &["rev-list", "--reverse", "main..topic"]);
        let commits: Vec<String> = list.lines().map(str::to_string).collect();
        let size = if is_large { format!(" changed={changed}") } else { String::new() };
        let detail = format!("files={files}{size} commits={}", commits.len());
        let mut case = Pick { twins, base, commits, engine: None };
        ratios.push(measure("cherry-pick", &detail, &mut case));
    }
    verdict(&ratios);
}
