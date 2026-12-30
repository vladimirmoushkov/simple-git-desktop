//! How long "Discard changes…" takes, in repositories of 1,000 and 10,000 files: one changed file and 1,000 changed files.
//! The app keeps a copy in the stash list.
//!
//! `git stash push --pathspec-from-file=-` against `Git::discard_preview` (the question) and `Git::discard`.
//!
//! Timed: the one Git process against the two engine calls. Not timed: changing the files, reading the engine's status,
//! comparing the copies and the trees of the two stashes, and clearing the stash list. See `cells_speed/mod.rs` for the
//! pairs and the variables.
//!
//! Run with `cargo test --test discard_speed -- --ignored --nocapture`. Result lines: `EVIDENCE|speed discard|...`.

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use cells::*;
use sgd_core::{Cancel, Change, DiscardList, Git, Keep, RepositoryLocation};
use support::*;

const MESSAGE: &str = "Discarded: files";

fn time(pair: usize) -> i64 {
    T0 + 10_000 + 10 * pair as i64
}

struct Discard {
    twins: Twins,
    changed: usize,
    /// The changed files, a line each.
    names: String,
    engine: Option<(Git, RepositoryLocation, Vec<Change>)>,
}

impl Case for Discard {
    fn prepare(&mut self, pair: usize) {
        self.twins.both(|dir| {
            change(dir, 0..self.changed, pair + 1_000);
            git_ok(dir, &["status", "--porcelain"]);
        });
        self.names = (0..self.changed).map(|file| format!("{}\n", path_of(file))).collect::<String>();
        let git = native_dated(time(pair));
        let location = location(&self.twins.ours);
        let files = git.status(&location).expect("status").changes;
        assert_eq!(files.len(), self.changed);
        self.engine = Some((git, location, files));
    }

    fn git(&mut self, pair: usize) {
        let args = ["stash", "push", "-q", "-m", MESSAGE, "--pathspec-from-file=-"];
        git_op(&self.twins.git, time(pair), &args, Some(self.names.as_bytes()));
    }

    fn ours(&mut self, _pair: usize) {
        let (git, location, files) = self.engine.as_ref().expect("an engine");
        let seen = git.discard_preview(location, files, DiscardList::Unstaged).expect("the question");
        let done =
            git.discard(location, &seen, &Keep::AsStash(MESSAGE.to_string()), None, &Cancel::new()).expect("discard");
        assert!(done.left.is_empty() && done.notices.is_empty(), "{done:?}");
    }

    fn check(&mut self, _pair: usize) {
        let (git, ours) = (&self.twins.git, &self.twins.ours);
        for args in [["status", "--porcelain"], ["rev-parse", "stash@{0}^{tree}"], ["ls-files", "--stage"]] {
            assert!(git_ok(git, &args) == git_ok(ours, &args), "git {args:?} differs between the copies");
        }
        assert!(git_ok(ours, &["status", "--porcelain"]).is_empty());
        self.twins.both(|dir| {
            git_ok(dir, &["stash", "clear"]);
        });
    }

    fn finish(&mut self) {
        self.twins.fsck();
    }
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn discarding_changes_against_git() {
    let mut ratios = Vec::new();
    for (files, changed) in sizes(&[(1_000, 1), (1_000, 1_000), (10_000, 1), (10_000, 1_000)]) {
        let mut discard = Discard {
            twins: Twins::repository("cell_discard", files, 50),
            changed,
            names: String::new(),
            engine: None,
        };
        ratios.push(measure("discard", &format!("files={files} changed={changed}"), &mut discard));
    }
    verdict(&ratios);
}
