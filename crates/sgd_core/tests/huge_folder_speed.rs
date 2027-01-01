//! How long the writes take that change 1,000 files in one folder of 100,000: a switch, a merge, and a stash that is applied
//! with changed files, with new ones that were staged and with untracked ones.
//!
//! Timed: the one Git process against the one engine call; see `cells_speed/mod.rs` for the pairs and the variables. After each
//! cell one more call of the engine prints the steps of the write, each with the milliseconds from the start to its end
//! (`MARKS|...`; `SGD_SPEED_MARKS` is how many such calls, 1 by default). `SGD_SPEED_ONLY` names the cells,
//! `SGD_SPEED_CHANGED` the number of changed files. `SGD_SPEED_KEPT` names a folder (in the one for temporary files) where the
//! two repositories stay for the next run, which then does not compare what the two sides did: for trying out a change.
//!
//! Run with `cargo test --test huge_folder_speed -- --ignored --nocapture`. Result lines: `EVIDENCE|speed huge-folder-...`.

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use cells::*;
use sgd_core::native_write::marks;
use sgd_core::{Cancel, Git, RepositoryLocation};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use support::*;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Switch,
    Merge,
    ApplyChanged,
    ApplyStagedNew,
    ApplyUntracked,
}

struct Huge<'a> {
    twins: &'a Twins,
    kind: Kind,
    files: usize,
    changed: usize,
    engine: Option<(Git, RepositoryLocation)>,
    with_marks: bool,
}

/// All in one folder.
fn name(file: usize) -> String {
    format!("one/file{file:06}.txt")
}

/// The changed ones lie everywhere in it.
fn some(files: usize, changed: usize) -> impl Iterator<Item = usize> {
    (0..changed).map(move |n| n * (files / changed))
}

/// `main` has another change of its own, so that a merge of `side` is a true one.
fn build(dir: &Path, files: usize, changed: usize) {
    std::fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(dir, &["config", "user.name", COMMITTER.0]);
    git_ok(dir, &["config", "user.email", COMMITTER.1]);
    git_ok(dir, &["config", "core.autocrlf", "false"]);
    let commit = |time: i64, files: &mut dyn Iterator<Item = usize>, version: usize| {
        files.for_each(|file| write(dir, &name(file), &text_of(file, version)));
        git_ok(dir, &["add", "-A"]);
        git_dated_ok(dir, time, &["commit", "-q", "-m", "c"]);
    };
    commit(T0, &mut (0..files), 0);
    git_ok(dir, &["switch", "-q", "-c", "side"]);
    commit(T0 + 1, &mut some(files, changed), 1);
    git_ok(dir, &["switch", "-q", "main"]);
    commit(T0 + 2, &mut (1..2), 1);
    git_ok(dir, &["gc", "-q"]);
}

fn time(pair: usize) -> i64 {
    T0 + 10_000 + 10 * pair as i64
}

impl Case for Huge<'_> {
    fn prepare(&mut self, pair: usize) {
        let is_new = matches!(self.kind, Kind::ApplyStagedNew | Kind::ApplyUntracked);
        self.twins.both(|dir| {
            if matches!(self.kind, Kind::Switch | Kind::Merge) {
                return;
            }
            for file in some(self.files, self.changed) {
                let path = if is_new { format!("one/file{file:06} new.txt") } else { name(file) };
                write(dir, &path, &text_of(file, pair + 2));
            }
            if self.kind == Kind::ApplyStagedNew {
                // (Git takes a minute to put away files that are staged as new in such a folder)
                git_ok(dir, &["add", "-A"]);
                let git = native_dated(time(pair));
                git.stash(&location(dir), Some("x"), true, &Cancel::new()).expect("the stash");
                return;
            }
            git_dated_ok(dir, time(pair), &["stash", "push", "-q", "--include-untracked", "-m", "x"]);
        });
        // (no file is as new as the index)
        std::thread::sleep(Duration::from_millis(1100));
        self.twins.both(|dir| drop(git_ok(dir, &["update-index", "-q", "--refresh", "--force-write-index"])));
        self.engine = Some((native_dated(time(pair) + 5), location(&self.twins.ours)));
    }

    fn git(&mut self, pair: usize) {
        let args: &[&str] = match self.kind {
            Kind::Switch => &["switch", "-q", "side"],
            Kind::Merge => &["merge", "-q", "--no-edit", "side"],
            _ => &["stash", "apply", "-q", "--index"],
        };
        git_op(&self.twins.git, time(pair) + 5, args, None);
    }

    fn ours(&mut self, _pair: usize) {
        let (git, at) = self.engine.as_ref().expect("prepared");
        let cancel = Cancel::new();
        if self.with_marks {
            marks::start();
        }
        let started = Instant::now();
        match self.kind {
            Kind::Switch => drop(git.switch_noticing(at, "side", None, &cancel).expect("the switch")),
            Kind::Merge => {
                let head = git2::Repository::open(&self.twins.ours).unwrap().refname_to_id("HEAD").unwrap().to_string();
                git.merge_branch_noticing(at, "main", &head, "side", None, &cancel).expect("the merge");
            }
            _ => {
                let entry = git.stashes(at).expect("the stashes").remove(0);
                let done = git.apply_stash(at, &entry, false, &cancel).expect("the apply");
                assert!(done.conflicts.is_empty() && done.index_restored);
            }
        }
        if self.with_marks {
            let took = started.elapsed().as_secs_f64() * 1000.0;
            println!("MARKS|{:?}|{took:.1} ms|{}", self.kind, marks::take());
        }
    }

    fn check(&mut self, pair: usize) {
        if pair == 0 && kept().is_none() {
            self.twins.assert_same_without_reflogs("the first pair");
        }
        self.twins.both(|dir| match self.kind {
            Kind::Switch => drop(git_ok(dir, &["switch", "-q", "main"])),
            Kind::Merge => drop(git_ok(dir, &["reset", "-q", "--hard", "HEAD~1"])),
            _ => {
                if self.kind == Kind::ApplyStagedNew {
                    // (and half a minute to take them out again)
                    git_ok(dir, &["read-tree", "HEAD"]);
                    git_ok(dir, &["update-index", "-q", "--refresh"]);
                }
                git_ok(dir, &["reset", "-q", "--hard"]);
                git_ok(dir, &["clean", "-q", "-f", "-d"]);
                git_ok(dir, &["stash", "clear"]);
            }
        });
    }
}

fn kept() -> Option<PathBuf> {
    std::env::var_os("SGD_SPEED_KEPT").map(PathBuf::from)
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn a_thousand_files_of_a_huge_folder_against_git() {
    let (files, changed) = (env_usize("SGD_SPEED_FILES", 100_000), env_usize("SGD_SPEED_CHANGED", 1_000));
    let only = std::env::var("SGD_SPEED_ONLY").unwrap_or_default();
    let twins = match kept() {
        None => Twins::new("cell_huge", |dir| build(dir, files, changed)),
        Some(folder) => {
            let twins = Twins {
                sandbox: Sandbox::new("cell_huge"),
                git: folder.join("git").join("repo"),
                ours: folder.join("ours").join("repo"),
            };
            if !folder.exists() {
                twins.both(|dir| build(dir, files, changed));
            }
            twins
        }
    };
    let mut ratios = Vec::new();
    for (cell, kind) in [
        ("switch", Kind::Switch),
        ("merge", Kind::Merge),
        ("apply-changed", Kind::ApplyChanged),
        ("apply-staged-new", Kind::ApplyStagedNew),
        ("apply-untracked", Kind::ApplyUntracked),
    ] {
        if !only.is_empty() && !only.split(',').any(|only| only == cell) {
            continue;
        }
        let mut case = Huge { twins: &twins, kind, files, changed, engine: None, with_marks: false };
        ratios.push(measure(&format!("huge-folder-{cell}"), &format!("files={files} changed={changed}"), &mut case));
        case.with_marks = true;
        for pair in 0..env_usize("SGD_SPEED_MARKS", 1) {
            case.prepare(100 + pair);
            case.ours(100 + pair);
            case.git(100 + pair);
            case.check(100 + pair);
        }
    }
    if kept().is_none() {
        twins.fsck();
    }
    verdict(&ratios);
}
