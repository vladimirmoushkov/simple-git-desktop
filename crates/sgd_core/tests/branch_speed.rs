//! How long creating, deleting and renaming a branch take, in a repository of 1,000 files with 200 packed branches.
//!
//! - create: `git switch -q --create <name>` against `Git::create_branch` (a branch at HEAD and HEAD on it);
//! - delete: `git branch -q --delete -- <name>` of a merged branch against `Git::delete_branch`;
//! - rename: `git branch -m <old> <new>` against `native_write::rename_branch` (the app has no rename today).
//!
//! Timed: the one Git process against the one engine call. Not timed: making the branch that is deleted or renamed,
//! going back to `main`, and the comparison (HEAD, refs, index, configuration, files and reflogs of both copies). See
//! `cells_speed/mod.rs` for the pairs and the variables.
//!
//! Run with `cargo test --test branch_speed -- --ignored --nocapture`. Result lines: `EVIDENCE|speed branch-...`.

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use cells::*;
use sgd_core::{Cancel, Git, RepositoryLocation};
use std::path::Path;
use support::*;

const BRANCHES: usize = 200;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Create,
    Delete,
    Rename,
}

struct Branch {
    twins: Twins,
    kind: Kind,
    engine: Option<(Git, RepositoryLocation)>,
}

fn time(pair: usize) -> i64 {
    T0 + 10_000 + pair as i64
}

fn build(dir: &Path, files: usize) {
    build_repository(dir, files, 100);
    // One `update-ref` for all of them: a Git process per branch takes minutes on a busy machine.
    let history: Vec<String> =
        git_ok(dir, &["rev-list", "--first-parent", "--max-count=50", "HEAD"]).lines().map(str::to_string).collect();
    let input: String = (0..BRANCHES).map(|n| format!("create refs/heads/kept/{n:03} {}\n", history[n % 50])).collect();
    git_op(dir, T0 + 1_000, &["update-ref", "--stdin"], Some(input.as_bytes()));
    git_ok(dir, &["pack-refs", "--all"]);
}

impl Case for Branch {
    fn prepare(&mut self, pair: usize) {
        let kind = self.kind;
        self.twins.both(|dir| match kind {
            Kind::Create => {
                git_dated_ok(dir, time(pair), &["switch", "-q", "main"]);
            }
            Kind::Delete => {
                git_dated_ok(dir, time(pair), &["branch", &format!("del/{pair}")]);
            }
            Kind::Rename => {
                git_dated_ok(dir, time(pair), &["branch", &format!("ren/{pair}")]);
            }
        });
        self.engine = Some((native_dated(time(pair)), location(&self.twins.ours)));
    }

    fn git(&mut self, pair: usize) {
        let dir = &self.twins.git;
        match self.kind {
            Kind::Create => git_op(dir, time(pair), &["switch", "-q", "--create", &format!("new/{pair}")], None),
            Kind::Delete => git_op(dir, time(pair), &["branch", "-q", "--delete", "--", &format!("del/{pair}")], None),
            Kind::Rename => {
                git_op(dir, time(pair), &["branch", "-m", &format!("ren/{pair}"), &format!("renamed/{pair}")], None)
            }
        }
    }

    fn ours(&mut self, pair: usize) {
        let (git, location) = self.engine.as_ref().expect("prepared");
        match self.kind {
            Kind::Create => git.create_branch(location, &format!("new/{pair}")).expect("the branch"),
            Kind::Delete => git.delete_branch(location, &format!("del/{pair}")).expect("the deletion"),
            Kind::Rename => sgd_core::native_write::rename_branch(
                git,
                location,
                &format!("ren/{pair}"),
                &format!("renamed/{pair}"),
                &Cancel::new(),
            )
            .expect("the rename"),
        }
    }

    fn check(&mut self, pair: usize) {
        self.twins.assert_same("branch");
        let expected = match self.kind {
            Kind::Create => (format!("new/{pair}"), true),
            Kind::Delete => (format!("del/{pair}"), false),
            Kind::Rename => (format!("renamed/{pair}"), true),
        };
        assert_eq!(branch_id(&self.twins.ours, &expected.0).is_some(), expected.1, "{}", expected.0);
    }

    fn finish(&mut self) {
        self.twins.fsck();
    }
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn branches_against_git() {
    let mut ratios = Vec::new();
    for (files, _) in sizes(&[(1_000, 0)]) {
        for (name, kind) in
            [("branch-create", Kind::Create), ("branch-delete", Kind::Delete), ("branch-rename", Kind::Rename)]
        {
            let twins = Twins::new("cell_branch", |dir| build(dir, files));
            let mut case = Branch { twins, kind, engine: None };
            ratios.push(measure(name, &format!("files={files} branches={BRANCHES}"), &mut case));
        }
    }
    verdict(&ratios);
}
