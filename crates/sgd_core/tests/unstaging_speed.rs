//! How long unstaging files takes: one file, 100, 1,000 and all of them, in repositories of 1,000 and 10,000 files, and
//! one file of 20,000. (Staging is measured in `staging_speed.rs`.)
//!
//! `git restore --staged --pathspec-from-file=-` against `Git::unstage_cancellable`. Where every file is unstaged, Git is
//! given `.` and not a list of all names: it compares each name with each entry, which nobody would let it do.
//!
//! Timed: the one Git process against the one engine call. Not timed: writing and staging the files (by Git, in both
//! copies), reading the engine's status, and the comparison (the entries of the index and the status). See
//! `cells_speed/mod.rs` for the pairs and the variables.
//!
//! Run with `cargo test --test unstaging_speed -- --ignored --nocapture`. Result lines:
//! `EVIDENCE|speed unstage-files|...`.

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use cells::*;
use sgd_core::{Cancel, Change, Git, RepositoryLocation};
use support::*;

struct Unstage {
    twins: Twins,
    count: usize,
    are_new: bool,
    /// What Git is told to unstage, a line each.
    names: String,
    engine: Option<(Git, RepositoryLocation, Vec<Change>)>,
}

impl Case for Unstage {
    fn prepare(&mut self, pair: usize) {
        self.twins.both(|dir| {
            // (they stay as they are: unstaging does not change a file)
            match (pair, self.are_new) {
                (0, false) => change(dir, 0..self.count, 1_000),
                (0, true) => write_new(dir, self.count, 0),
                _ => {}
            }
            git_ok(dir, &["add", "-A"]);
        });
        let git = native_dated(T0 + 10_000);
        let location = location(&self.twins.ours);
        let files = git.status(&location).expect("status").changes;
        assert!(files.len() == self.count && files.iter().all(Change::is_staged));
        self.engine = Some((git, location, files));
    }

    fn git(&mut self, _pair: usize) {
        let args = ["restore", "--staged", "--pathspec-from-file=-"];
        git_op(&self.twins.git, T0 + 10_000, &args, Some(self.names.as_bytes()));
    }

    fn ours(&mut self, _pair: usize) {
        let (git, location, files) = self.engine.as_ref().expect("prepared");
        git.unstage_cancellable(location, files, &Cancel::new()).expect("unstage");
    }

    fn check(&mut self, _pair: usize) {
        for args in [["ls-files", "--stage"], ["status", "--porcelain"]] {
            assert!(git_ok(&self.twins.git, &args) == git_ok(&self.twins.ours, &args), "git {args:?} differs");
        }
        assert!(git_ok(&self.twins.ours, &["diff", "--cached", "--name-only"]).is_empty());
    }

    fn finish(&mut self) {
        self.twins.fsck();
    }
}

fn unstaging(rows: &[(usize, usize)], are_new: bool) {
    let mut ratios = Vec::new();
    for (tracked, count) in sizes(rows) {
        let name = |file| if are_new { new_path_of(file, 0) } else { path_of(file) };
        let names =
            if count == tracked { ".\n".to_string() } else { (0..count).map(|file| name(file) + "\n").collect() };
        let twins = Twins::repository("cell_unstaging", tracked, 0);
        let mut case = Unstage { twins, count, are_new, names, engine: None };
        let what = if are_new { "new" } else { "changed" };
        ratios.push(measure("unstage-files", &format!("files={tracked} {what}={count}"), &mut case));
    }
    verdict(&ratios);
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn unstaging_changed_files_against_git() {
    let small = [(1_000, 1), (1_000, 100), (1_000, 1_000)];
    let large = [(10_000, 1), (10_000, 100), (10_000, 1_000), (10_000, 10_000), (20_000, 1)];
    unstaging(&[&small[..], &large[..]].concat(), false);
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn unstaging_new_files_against_git() {
    unstaging(&[(1_000, 100), (10_000, 1_000)], true);
}
