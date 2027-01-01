//! How long `Git::commit_as_seen` takes next to `git commit -m`, with files already staged: 10 staged of 1,000 tracked files,
//! 10 of 10,000 and 1,000 of 10,000; with 1,000 and 10,000 new files in new folders; and the first commit of a repository.
//! There is no hook and no signing.
//!
//! The app has no amend (`native_write::commit` says so), so there is no amend cell.
//!
//! Timed: `git commit -q -m <message>` (one process; Git's automatic maintenance is off in the tests' settings) against
//! `Git::commit_as_seen` and `Git::resolve_tip`, by which the app selects the new commit. Not timed: writing and staging the
//! files (by Git, in both copies), the status that the window shows by then, and the comparison, which holds the
//! same commit ids, index, status, files and reflogs in both copies. See `cells_speed/mod.rs` for the pairs and the
//! variables.
//!
//! New files have other names in every pair: with the same names the trees of their folders would be in the repository
//! already, and the commit would have nothing to write.
//!
//! Run with `cargo test --test commit_speed -- --ignored --nocapture`. Result lines: `EVIDENCE|speed commit|...` and
//! `EVIDENCE|speed commit-first|...`.

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use cells::*;
use sgd_core::{Cancel, Git, RepositoryLocation, RepositoryStatus};
use support::*;

#[derive(Clone, Copy, PartialEq)]
enum What {
    /// Tracked files that were changed.
    Changed,
    /// New files on top of a repository.
    New,
    /// New files in a repository without a commit.
    First,
}

struct Commit {
    twins: Twins,
    what: What,
    staged: usize,
    engine: Option<(Git, RepositoryLocation, RepositoryStatus)>,
}

fn time(pair: usize) -> i64 {
    T0 + 10_000 + pair as i64
}

impl Case for Commit {
    fn prepare(&mut self, pair: usize) {
        self.twins.both(|dir| {
            match self.what {
                What::Changed => change(dir, 0..self.staged, pair + 1),
                What::New | What::First => write_new(dir, self.staged, pair),
            }
            git_ok(dir, &["add", "-A"]);
        });
        let (git, location) = (native_dated(time(pair)), location(&self.twins.ours));
        let seen = git.status(&location).expect("the status");
        self.engine = Some((git, location, seen));
    }

    fn git(&mut self, pair: usize) {
        git_op(&self.twins.git, time(pair), &["commit", "-q", "-m", &format!("change {pair}")], None);
    }

    fn ours(&mut self, pair: usize) {
        let (git, location, seen) = self.engine.as_ref().expect("prepared");
        git.commit_as_seen(location, &format!("change {pair}"), None, seen, None, &Cancel::new()).expect("the commit");
        assert!(git.resolve_tip(location).expect("the new commit").is_some());
    }

    fn check(&mut self, pair: usize) {
        self.twins.assert_same("commit");
        assert!(git_ok(&self.twins.ours, &["status", "--porcelain"]).trim().is_empty());
        self.twins.both(|dir| match self.what {
            What::Changed => {}
            What::New => {
                git_dated_ok(dir, time(pair), &["reset", "-q", "--hard", "HEAD^"]);
            }
            What::First => {
                git_dated_ok(dir, time(pair), &["update-ref", "-d", "refs/heads/main"]);
                std::fs::remove_file(git_dir(dir).join("index")).unwrap();
                remove_new(dir, self.staged);
            }
        });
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
        let twins = Twins::repository("cell_commit", files, 100);
        let mut case = Commit { twins, what: What::Changed, staged, engine: None };
        ratios.push(measure("commit", &format!("files={files} staged={staged} as-in-app"), &mut case));
    }
    verdict(&ratios);
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn committing_new_files_against_git() {
    let mut ratios = Vec::new();
    for (files, staged) in sizes(&[(1_000, 1_000), (10_000, 1_000), (10_000, 10_000)]) {
        let twins = Twins::repository("cell_commit_new", files, 100);
        let mut case = Commit { twins, what: What::New, staged, engine: None };
        ratios.push(measure("commit", &format!("files={files} new={staged} as-in-app"), &mut case));
    }
    for (files, _) in sizes(&[(1_000, 1_000), (10_000, 10_000)]) {
        let twins = Twins::new("cell_commit_first", empty_repository);
        let mut case = Commit { twins, what: What::First, staged: files, engine: None };
        ratios.push(measure("commit-first", &format!("files={files} as-in-app"), &mut case));
    }
    verdict(&ratios);
}
