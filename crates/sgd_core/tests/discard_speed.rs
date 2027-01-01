//! How long "Discard changes…" and "Delete file…" (of a new file) take, and Undo after them, in repositories of 1,000 and
//! 10,000 files: one file and 1,000 files. The app keeps a copy in the stash list, and a complete Undo drops it.
//!
//! - discard: `git stash push --pathspec-from-file=-` (with `-u` for new files) against `Git::discard`. What the app reads
//!   for its question (`Git::discard_preview`) is `question_ms`;
//! - discard-undo-beside-stash-pop: Git has no command for it. The nearest is `git stash pop --index`, against
//!   `Git::undo_discard`;
//! - discard-undo-after-a-pause-beside-stash-pop: the same with three seconds between the discard and the Undo (not
//!   timed), as a person takes them: files written that long ago are not read again only to be sure of them.
//!
//! Timed: the one Git process against the engine calls. Not timed: changing the files, reading the engine's status, the
//! discard before an Undo, comparing the copies and the trees of the two stashes, and clearing the stash list. See
//! `cells_speed/mod.rs` for the pairs and the variables.
//!
//! Run with `cargo test --test discard_speed -- --ignored --nocapture`. Result lines: `EVIDENCE|speed discard|...` and
//! `EVIDENCE|speed discard-undo-beside-stash-pop|...`.

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use cells::*;
use sgd_core::{Cancel, Change, DiscardList, DiscardPreview, Discarded, Git, Keep, RepositoryLocation};
use std::path::Path;
use support::*;

const MESSAGE: &str = "Discarded: files";

fn time(pair: usize) -> i64 {
    T0 + 10_000 + 10 * pair as i64
}

/// The files of a discard: tracked ones that were changed, or new ones.
#[derive(Clone, Copy)]
struct Files {
    count: usize,
    are_new: bool,
}

impl Files {
    fn write(self, dir: &Path, pair: usize) {
        if self.are_new {
            write_new(dir, self.count, 0);
        } else {
            change(dir, 0..self.count, pair + 1_000);
        }
        git_ok(dir, &["status", "--porcelain"]);
    }

    fn path(self, file: usize) -> String {
        if self.are_new { new_path_of(file, 0) } else { path_of(file) }
    }
}

/// The files, by their folders when they fill them (100 files each): Git hands the names to a second Git on
/// its command line, and 1,000 files are too long for one on Windows ("cannot spawn git: Filename too long").
fn pathspecs(files: Files) -> String {
    let folder = |file| files.path(file).split_once('/').expect("a folder").0.to_string();
    if files.count.is_multiple_of(100) {
        (0..files.count).step_by(100).map(|file| folder(file) + "\n").collect()
    } else {
        (0..files.count).map(|file| files.path(file) + "\n").collect()
    }
}

/// The discard by Git, of the files `names`.
fn stash(dir: &Path, pair: usize, files: Files, names: &str) {
    let quiet = if files.are_new { "-uq" } else { "-q" };
    let args = ["stash", "push", quiet, "-m", MESSAGE, "--pathspec-from-file=-"];
    git_op(dir, time(pair), &args, Some(names.as_bytes()));
}

/// What the person is asked before it.
fn preview(git: &Git, location: &RepositoryLocation, files: &[Change]) -> DiscardPreview {
    git.discard_preview(location, files, DiscardList::Unstaged).expect("the question")
}

/// The discard by the engine.
fn discard(git: &Git, location: &RepositoryLocation, seen: &DiscardPreview) -> Discarded {
    let done = git.discard(location, seen, &Keep::AsStash(MESSAGE.to_string()), None, &Cancel::new()).expect("discard");
    assert!(done.left.is_empty() && done.notices.is_empty(), "{done:?}");
    done
}

struct Discard {
    twins: Twins,
    files: Files,
    /// What Git is asked to stash, a line each: see [`pathspecs`].
    names: String,
    engine: Option<(Git, RepositoryLocation, Vec<Change>)>,
    asked: Option<DiscardPreview>,
}

impl Case for Discard {
    fn prepare(&mut self, pair: usize) {
        self.twins.both(|dir| self.files.write(dir, pair));
        let git = native_dated(time(pair));
        let location = location(&self.twins.ours);
        let files = git.status(&location).expect("status").changes;
        assert_eq!(files.len(), self.files.count);
        self.engine = Some((git, location, files));
    }

    fn git(&mut self, pair: usize) {
        stash(&self.twins.git, pair, self.files, &self.names);
    }

    fn question(&mut self, _pair: usize) -> bool {
        let (git, location, files) = self.engine.as_ref().expect("an engine");
        self.asked = Some(preview(git, location, files));
        true
    }

    fn ours(&mut self, _pair: usize) {
        let (git, location, _) = self.engine.as_ref().expect("an engine");
        discard(git, location, self.asked.as_ref().expect("the question"));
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

/// Longer than the age under which a file's times do not tell the next write (two seconds).
const PAUSE: std::time::Duration = std::time::Duration::from_secs(3);

struct Undo {
    twins: Twins,
    files: Files,
    names: String,
    /// Whether the files are older than that when the Undo begins.
    after_a_pause: bool,
    engine: Option<(Git, RepositoryLocation, Discarded)>,
}

impl Case for Undo {
    fn prepare(&mut self, pair: usize) {
        self.twins.both(|dir| self.files.write(dir, pair));
        stash(&self.twins.git, pair, self.files, &self.names);
        let git = native_dated(time(pair));
        let location = location(&self.twins.ours);
        let files = git.status(&location).expect("status").changes;
        assert_eq!(files.len(), self.files.count);
        let discarded = discard(&git, &location, &preview(&git, &location, &files));
        self.engine = Some((git, location, discarded));
        if self.after_a_pause {
            std::thread::sleep(PAUSE);
        }
    }

    fn git(&mut self, pair: usize) {
        git_op(&self.twins.git, time(pair), &["stash", "pop", "-q", "--index"], None);
    }

    fn ours(&mut self, _pair: usize) {
        let (git, location, discarded) = self.engine.as_ref().expect("a discard");
        let notices = git.undo_discard(location, discarded, None, &Cancel::new()).expect("the undo");
        assert!(notices.is_empty(), "{notices:?}");
    }

    fn check(&mut self, _pair: usize) {
        self.twins.assert_same_without_reflogs("undo of a discard");
        let changed = git_ok(&self.twins.ours, &["status", "--porcelain", "--untracked-files=all"]);
        assert_eq!(changed.lines().count(), self.files.count);
        self.twins.both(|dir| {
            assert!(git_ok(dir, &["stash", "list"]).is_empty(), "the copy is dropped");
            git_ok(dir, &["reset", "-q", "--hard"]);
            git_ok(dir, &["clean", "-q", "-d", "-f"]);
        });
    }

    fn finish(&mut self) {
        self.twins.fsck();
    }
}

fn files_of_row(count: usize, are_new: bool) -> (Files, &'static str) {
    (Files { count, are_new }, if are_new { "new" } else { "changed" })
}

fn discarding(rows: &[(usize, usize)], are_new: bool) {
    let mut ratios = Vec::new();
    for (tracked, count) in sizes(rows) {
        let (files, what) = files_of_row(count, are_new);
        let twins = Twins::repository("cell_discard", tracked, 50);
        let mut case = Discard { twins, files, names: pathspecs(files), engine: None, asked: None };
        ratios.push(measure("discard", &format!("files={tracked} {what}={count} question-apart"), &mut case));
    }
    verdict(&ratios);
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn discarding_changes_against_git() {
    discarding(&[(1_000, 1), (1_000, 1_000), (10_000, 1), (10_000, 1_000)], false);
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn deleting_new_files_against_git() {
    discarding(&[(1_000, 1), (1_000, 1_000), (10_000, 1_000)], true);
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn undoing_a_discard_against_git() {
    let mut ratios = Vec::new();
    for are_new in [false, true] {
        for (tracked, count) in sizes(&[(1_000, 1), (1_000, 1_000), (10_000, 1_000)]) {
            for after_a_pause in [false, true] {
                let (files, what) = files_of_row(count, are_new);
                let twins = Twins::repository("cell_undo_discard", tracked, 50);
                let mut case = Undo { twins, files, names: pathspecs(files), after_a_pause, engine: None };
                let detail = format!("files={tracked} {what}={count}");
                let name = if after_a_pause {
                    "discard-undo-after-a-pause-beside-stash-pop"
                } else {
                    "discard-undo-beside-stash-pop"
                };
                ratios.push(measure(name, &detail, &mut case));
            }
        }
    }
    verdict(&ratios);
}
