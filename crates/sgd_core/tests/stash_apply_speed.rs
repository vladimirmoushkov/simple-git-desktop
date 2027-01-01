//! How long applying, popping and dropping a stash take, in repositories of 1,000 and 10,000 files. (Pushing is
//! measured in `native_stash_push_speed.rs`.) The stash holds changed tracked files, half of them staged, or new files in
//! new folders (`git stash push -u`).
//!
//! - apply: `git stash apply -q --index` against `Git::apply_stash` without drop;
//! - pop: `git stash pop -q --index` against `Git::apply_stash` with drop;
//! - drop: `git stash drop -q stash@{1}` (the middle of three) against `Git::drop_stash`.
//!
//! Timed: the one Git process against the one engine call. Not timed: making the stashes (by Git, in both copies),
//! reading the engine's stash list, cleaning the checkout afterwards and the comparison (index, status, files, refs,
//! reflogs and the stash list of both copies). See `cells_speed/mod.rs` for the pairs and the variables.
//!
//! Run with `cargo test --test stash_apply_speed -- --ignored --nocapture`. Result lines:
//! `EVIDENCE|speed stash-apply|...`, `stash-pop` and `stash-drop`.

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use cells::*;
use sgd_core::{Cancel, Git, RepositoryLocation, StashEntry};
use std::path::Path;
use support::*;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Apply,
    Pop,
    Drop,
}

struct Stash {
    twins: Twins,
    kind: Kind,
    changed: usize,
    /// New files, in place of changed ones.
    new: usize,
    engine: Option<(Git, RepositoryLocation, StashEntry)>,
}

fn time(pair: usize) -> i64 {
    T0 + 10_000 + 10 * pair as i64
}

fn push(dir: &Path, changed: usize, new: usize, version: usize, at: i64) {
    write_new(dir, new, version);
    change(dir, 0..changed, version);
    let staged = changed.div_ceil(2);
    let mut args = vec!["add".to_string(), "--".to_string()];
    // (in slices: a command line has a length limit)
    for slice in (0..staged).collect::<Vec<_>>().chunks(200) {
        args.truncate(2);
        args.extend(slice.iter().map(|&file| path_of(file)));
        git_ok(dir, &args.iter().map(String::as_str).collect::<Vec<_>>());
    }
    let what = if new > 0 { "-uq" } else { "-q" };
    git_dated_ok(dir, at, &["stash", "push", what, "-m", &format!("stash {version}")]);
}

impl Case for Stash {
    fn prepare(&mut self, pair: usize) {
        let stashes = if self.kind == Kind::Drop { 3 } else { 1 };
        self.twins.both(|dir| {
            for n in 0..stashes {
                push(dir, self.changed, self.new, pair * 3 + n + 1, time(pair) + n as i64);
            }
        });
        let git = native_dated(time(pair) + 5);
        let location = location(&self.twins.ours);
        let list = git.stashes(&location).expect("the stashes");
        assert_eq!(list.len(), stashes);
        let entry = list[stashes / 2].clone();
        self.engine = Some((git, location, entry));
    }

    fn git(&mut self, pair: usize) {
        let args: &[&str] = match self.kind {
            Kind::Apply => &["stash", "apply", "-q", "--index"],
            Kind::Pop => &["stash", "pop", "-q", "--index"],
            Kind::Drop => &["stash", "drop", "-q", "stash@{1}"],
        };
        git_op(&self.twins.git, time(pair) + 5, args, None);
    }

    fn ours(&mut self, _pair: usize) {
        let (git, location, entry) = self.engine.as_ref().expect("prepared");
        match self.kind {
            Kind::Apply | Kind::Pop => {
                let result =
                    git.apply_stash(location, entry, self.kind == Kind::Pop, &Cancel::new()).expect("the apply");
                assert!(result.conflicts.is_empty() && result.index_restored);
            }
            Kind::Drop => git.drop_stash(location, entry, &Cancel::new()).expect("the drop"),
        }
    }

    fn check(&mut self, _pair: usize) {
        self.twins.assert_same("stash");
        let list = |dir: &Path| git_ok(dir, &["stash", "list", "--format=%H %gs"]);
        assert_eq!(list(&self.twins.git), list(&self.twins.ours), "the stash list");
        let left = match self.kind {
            Kind::Apply => 1,
            Kind::Pop => 0,
            Kind::Drop => 2,
        };
        assert_eq!(list(&self.twins.ours).lines().count(), left);
        let dirty = !git_ok(&self.twins.ours, &["status", "--porcelain"]).trim().is_empty();
        assert_eq!(dirty, self.kind != Kind::Drop);
        self.twins.both(|dir| {
            git_ok(dir, &["reset", "-q", "--hard"]);
            git_ok(dir, &["clean", "-q", "-d", "-f"]);
            git_ok(dir, &["stash", "clear"]);
        });
    }

    fn finish(&mut self) {
        self.twins.fsck();
    }
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn applying_popping_and_dropping_a_stash_against_git() {
    let mut ratios = Vec::new();
    for (files, changed) in sizes(&[(1_000, 10), (10_000, 10), (10_000, 1_000)]) {
        for (name, kind) in [("stash-apply", Kind::Apply), ("stash-pop", Kind::Pop), ("stash-drop", Kind::Drop)] {
            // dropping does not depend on the number of changed files much, and it reads and writes none in the checkout: one
            // size is enough for the largest
            if kind == Kind::Drop && (changed > 10 || has_crlf()) {
                continue;
            }
            let twins = Twins::repository("cell_stash", files, 50);
            let mut case = Stash { twins, kind, changed, new: 0, engine: None };
            ratios.push(measure(name, &format!("files={files} changed={changed}"), &mut case));
        }
    }
    verdict(&ratios);
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn applying_and_popping_a_stash_of_new_files_against_git() {
    let mut ratios = Vec::new();
    for (files, new) in sizes(&[(1_000, 10), (10_000, 1_000)]) {
        for (name, kind) in [("stash-apply", Kind::Apply), ("stash-pop", Kind::Pop)] {
            let twins = Twins::repository("cell_stash_new", files, 50);
            let mut case = Stash { twins, kind, changed: 0, new, engine: None };
            ratios.push(measure(name, &format!("files={files} new={new}"), &mut case));
        }
    }
    verdict(&ratios);
}
