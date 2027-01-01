//! How long undoing the last commit (of 10 and of 1,000 changed files) and squashing the last three commits (of 10 files
//! each) take, in repositories of 1,000 and 10,000 files.
//!
//! - undo: `git reset -q --mixed HEAD^` against `Git::undo_commit_with_placement` (which also reads the message it
//!   returns and writes ORIG_HEAD). Nothing is staged, so both leave the commit's changes unstaged; with something
//!   staged the app keeps the index, which this cell does not time;
//! - squash: `git reset -q --soft HEAD~3` and `git commit -q -m <message>` (two processes, the least Git needs; the
//!   app's old route ran more) against `Git::squash_commits`.
//!
//! Timed: those processes against that one call. Not timed: making the commits (by Git, in both copies) and the
//! comparison: the same HEAD (for squash, the same commit id), refs, index, status and files, and for undo the same
//! ORIG_HEAD. The reflogs are not compared, because the plain Git commands word them otherwise than the app does; the
//! twins of `native_local_writes/t5d_rewrite.rs` compare them. See `cells_speed/mod.rs` for the pairs and the
//! variables.
//!
//! Run with `cargo test --test undo_squash_speed -- --ignored --nocapture`. Result lines: `EVIDENCE|speed undo|...`
//! and `EVIDENCE|speed squash|...`.

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use cells::*;
use sgd_core::{Git, RepositoryLocation};
use support::*;

const CHANGED: usize = 10;
const SQUASHED: usize = 3;

fn time(pair: usize) -> i64 {
    T0 + 10_000 + 10 * pair as i64
}

/// Commits a change of `changed` files in both copies.
fn commit(twins: &Twins, changed: usize, version: usize, at: i64) {
    twins.both(|dir| {
        change(dir, 0..changed, version);
        git_ok(dir, &["add", "-A"]);
        git_dated_ok(dir, at, &["commit", "-q", "-m", &format!("version {version}")]);
    });
}

struct Undo {
    twins: Twins,
    changed: usize,
    engine: Option<(Git, RepositoryLocation, String)>,
}

impl Case for Undo {
    fn prepare(&mut self, pair: usize) {
        commit(&self.twins, self.changed, pair + 1, time(pair));
        let head = head_id(&self.twins.ours);
        assert_eq!(head, head_id(&self.twins.git));
        self.engine = Some((native_dated(time(pair) + 1), location(&self.twins.ours), head));
    }

    fn git(&mut self, pair: usize) {
        // nothing is staged here, and the app's undo then leaves the commit's changes unstaged: a mixed reset
        git_op(&self.twins.git, time(pair) + 1, &["reset", "-q", "--mixed", "HEAD^"], None);
    }

    fn ours(&mut self, _pair: usize) {
        let (git, location, head) = self.engine.as_ref().expect("prepared");
        git.undo_commit_with_placement(location, "main", head).expect("the undo");
    }

    fn check(&mut self, _pair: usize) {
        self.twins.assert_same_without_reflogs("undo");
        let orig = |dir: &std::path::Path| git_ok(dir, &["rev-parse", "ORIG_HEAD"]);
        assert_eq!(orig(&self.twins.git), orig(&self.twins.ours), "ORIG_HEAD");
        assert_eq!(orig(&self.twins.ours).trim(), self.engine.as_ref().expect("prepared").2);
    }

    fn finish(&mut self) {
        self.twins.fsck();
    }
}

struct Squash {
    twins: Twins,
    engine: Option<(Git, RepositoryLocation, String, Vec<String>)>,
}

// Ends with a newline, as `git commit -m` writes a message: the two commit objects are then identical.
const MESSAGE: &str = "squashed\n";

impl Case for Squash {
    fn prepare(&mut self, pair: usize) {
        for n in 0..SQUASHED {
            commit(&self.twins, CHANGED, pair * SQUASHED + n + 1, time(pair) + n as i64);
        }
        let head = head_id(&self.twins.ours);
        assert_eq!(head, head_id(&self.twins.git));
        let ids = git_ok(&self.twins.ours, &["rev-list", &format!("--max-count={SQUASHED}"), "HEAD"])
            .lines()
            .map(str::to_string)
            .collect();
        self.engine = Some((native_dated(time(pair) + 5), location(&self.twins.ours), head, ids));
    }

    fn git(&mut self, pair: usize) {
        let dir = &self.twins.git;
        git_op(dir, time(pair) + 5, &["reset", "-q", "--soft", &format!("HEAD~{SQUASHED}")], None);
        git_op(dir, time(pair) + 5, &["commit", "-q", "-m", MESSAGE], None);
    }

    fn ours(&mut self, _pair: usize) {
        let (git, location, head, ids) = self.engine.as_ref().expect("prepared");
        git.squash_commits(location, "main", head, ids, MESSAGE, None).expect("the squash");
    }

    fn check(&mut self, _pair: usize) {
        assert_eq!(head_id(&self.twins.git), head_id(&self.twins.ours), "the squashed commit");
        assert_ne!(head_id(&self.twins.ours), self.engine.as_ref().expect("prepared").2);
        self.twins.assert_same_without_reflogs("squash");
    }

    fn finish(&mut self) {
        self.twins.fsck();
    }
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn undoing_against_git() {
    let mut ratios = Vec::new();
    for (files, changed) in sizes(&[(1_000, CHANGED), (10_000, CHANGED), (10_000, 1_000)]) {
        let mut case = Undo { twins: Twins::repository("cell_undo", files, 100), changed, engine: None };
        ratios.push(measure("undo", &format!("files={files} changed={changed}"), &mut case));
    }
    verdict(&ratios);
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn squashing_against_git() {
    let mut ratios = Vec::new();
    for (files, _) in sizes(&[(1_000, CHANGED), (10_000, CHANGED)]) {
        let mut case = Squash { twins: Twins::repository("cell_squash", files, 100), engine: None };
        ratios.push(measure("squash", &format!("files={files} commits={SQUASHED}"), &mut case));
    }
    verdict(&ratios);
}
