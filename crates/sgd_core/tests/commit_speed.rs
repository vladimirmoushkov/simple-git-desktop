//! How long `Git::commit` takes next to `git commit -m`, with files already staged: 10 staged of 1,000 tracked files,
//! 10 of 10,000 and 1,000 of 10,000. There is no hook and no signing.
//!
//! The app has no amend (`native_write::commit` says so), so there is no amend cell.
//!
//! Timed: `git commit -q -m <message>` (one process; the automatic maintenance Git starts after a commit is part of
//! it, as it was for the app) against `Git::commit`. Not timed: writing and staging the files (by Git, in both copies)
//! and the comparison, which holds the same commit ids, index, status, files and reflogs in both copies. See
//! `cells_speed/mod.rs` for the pairs and the variables.
//!
//! Run with `cargo test --test commit_speed -- --ignored --nocapture`. Result lines: `EVIDENCE|speed commit|...`.

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use cells::*;
use sgd_core::{Cancel, Git, RepositoryLocation};
use support::*;

struct Commit {
    twins: Twins,
    staged: usize,
    engine: Option<(Git, RepositoryLocation)>,
}

fn time(pair: usize) -> i64 {
    T0 + 10_000 + pair as i64
}

impl Case for Commit {
    fn prepare(&mut self, pair: usize) {
        self.twins.both(|dir| {
            change(dir, 0..self.staged, pair + 1);
            git_ok(dir, &["add", "-A"]);
        });
        self.engine = Some((native_dated(time(pair)), location(&self.twins.ours)));
    }

    fn git(&mut self, pair: usize) {
        git_op(&self.twins.git, time(pair), &["commit", "-q", "-m", &format!("change {pair}")], None);
    }

    fn ours(&mut self, pair: usize) {
        let (git, location) = self.engine.as_ref().expect("prepared");
        git.commit(location, &format!("change {pair}"), None, None, &Cancel::new()).expect("the commit");
    }

    fn check(&mut self, _pair: usize) {
        self.twins.assert_same("commit");
        assert!(git_ok(&self.twins.ours, &["status", "--porcelain"]).trim().is_empty());
    }

    fn finish(&mut self) {
        self.twins.fsck();
    }
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn committing_against_git() {
    let mut ratios = Vec::new();
    for (files, staged) in sizes(&[(1_000, 10), (10_000, 10), (10_000, 1_000)]) {
        let mut case = Commit { twins: Twins::repository("cell_commit", files, 100), staged, engine: None };
        ratios.push(measure("commit", &format!("files={files} staged={staged}"), &mut case));
    }
    verdict(&ratios);
}
