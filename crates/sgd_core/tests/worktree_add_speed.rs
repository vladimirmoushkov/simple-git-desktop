//! How long adding and moving a linked worktree take, in repositories of 1,000 and 10,000 files.
//!
//! - add: `git worktree add -q -b <name> -- <path> main` against `Git::add_worktree` with a new branch from `main`;
//! - move: `git worktree move -- <from> <to>` against `Git::move_worktree`.
//!
//! Timed: the one Git process against the one engine call. Not timed: adding the worktree that is moved (by Git, in
//! both copies), reading the worktree list, removing the worktrees afterwards and the comparison: both repositories
//! (refs, configuration, reflogs), the list of worktrees, and the index, status, HEAD and files of the new or moved
//! worktree, with each copy's own folder written as `<side>`. See `cells_speed/mod.rs` for the pairs and the variables.
//!
//! Run with `cargo test --test worktree_add_speed -- --ignored --nocapture`. Result lines:
//! `EVIDENCE|speed worktree-add|...` and `EVIDENCE|speed worktree-move|...`.

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use cells::*;
use sgd_core::{Cancel, Git, RepositoryLocation, Worktree};
use std::path::{Path, PathBuf};
use support::*;

struct Trees {
    twins: Twins,
    moving: bool,
    engine: Option<(Git, RepositoryLocation, Option<Worktree>)>,
}

fn time(pair: usize) -> i64 {
    T0 + 10_000 + pair as i64
}

fn beside(repository: &Path, name: &str) -> PathBuf {
    repository.parent().expect("a copy has a parent").join(name)
}

fn text(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

impl Trees {
    /// Where the worktree of this pair is once the operation is done.
    fn result_name(&self, pair: usize) -> String {
        if self.moving { format!("moved{pair}") } else { format!("wt{pair}") }
    }

    fn state_of(&self, repository: &Path, pair: usize) -> String {
        let tree = beside(repository, &self.result_name(pair));
        let admin = repository.join(".git").join("worktrees").join(format!("wt{pair}"));
        format!(
            "-- list\n{}-- admin\n{}{}-- index\n{}-- status\n{}-- files\n{}",
            git_ok(repository, &["worktree", "list", "--porcelain"]),
            read(&admin, "HEAD"),
            read(&admin, "gitdir"),
            git_ok(&tree, &["ls-files", "-s", "-v"]),
            git_ok(&tree, &["status", "--porcelain=v1", "--untracked-files=all"]),
            worktree_files(&tree),
        )
    }
}

impl Case for Trees {
    fn prepare(&mut self, pair: usize) {
        let mut tree = None;
        if self.moving {
            self.twins.both(|dir| {
                let path = text(&beside(dir, &format!("wt{pair}")));
                git_dated_ok(dir, time(pair), &["worktree", "add", "-q", "-b", &format!("b{pair}"), "--", &path]);
            });
        }
        let git = native_dated(time(pair));
        let location = location(&self.twins.ours);
        if self.moving {
            let name = std::ffi::OsString::from(format!("wt{pair}"));
            tree = git
                .worktrees(&location)
                .expect("the worktrees")
                .into_iter()
                .find(|w| w.path.file_name() == Some(name.as_os_str()));
            assert!(tree.is_some());
        }
        self.engine = Some((git, location, tree));
    }

    fn git(&mut self, pair: usize) {
        let dir = &self.twins.git;
        let path = text(&beside(dir, &format!("wt{pair}")));
        if self.moving {
            let to = text(&beside(dir, &format!("moved{pair}")));
            git_op(dir, time(pair), &["worktree", "move", "--", &path, &to], None);
        } else {
            let branch = format!("b{pair}");
            git_op(dir, time(pair), &["worktree", "add", "-q", "-b", &branch, "--", &path, "main"], None);
        }
    }

    fn ours(&mut self, pair: usize) {
        let (git, location, tree) = self.engine.as_ref().expect("prepared");
        let dir = &self.twins.ours;
        if self.moving {
            let to = beside(dir, &format!("moved{pair}"));
            git.move_worktree(location, tree.as_ref().expect("the worktree"), &to).expect("the move");
        } else {
            let path = beside(dir, &format!("wt{pair}"));
            git.add_worktree(location, &path, &format!("b{pair}"), Some("main"), None, &Cancel::new())
                .expect("the worktree");
        }
    }

    fn check(&mut self, pair: usize) {
        let (git, ours) = (self.state_of(&self.twins.git, pair), self.state_of(&self.twins.ours, pair));
        self.twins.assert_texts("the worktree", &git, &ours);
        self.twins.assert_same("the repository");
        assert!(beside(&self.twins.ours, &self.result_name(pair)).join(path_of(0)).is_file());
        // the next pair starts with the main checkout alone, and the disk does not fill
        let name = self.result_name(pair);
        self.twins.both(|dir| {
            git_ok(dir, &["worktree", "remove", "--force", "--", &text(&beside(dir, &name))]);
        });
    }

    fn finish(&mut self) {
        self.twins.fsck();
    }
}

fn run(name: &str, moving: bool) {
    let mut ratios = Vec::new();
    // (each file of the new worktree is written)
    for (files, _) in sizes(&[(1_000, 1_000), (10_000, 10_000)]) {
        let twins = Twins::repository("cell_worktree", files, 50);
        let mut case = Trees { twins, moving, engine: None };
        ratios.push(measure(name, &format!("files={files}"), &mut case));
    }
    verdict(&ratios);
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn adding_a_worktree_against_git() {
    run("worktree-add", false);
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn moving_a_worktree_against_git() {
    run("worktree-move", true);
}
