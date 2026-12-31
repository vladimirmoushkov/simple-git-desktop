//! How long `Git::apply_lines` takes to stage and to unstage one changed line of a file with two changed places, in
//! repositories of 1,000 and 10,000 files; the file has 200 lines (and, in the last size, 5,000).
//!
//! Git's side is `git apply --cached --whitespace=nowarn -` (with `--reverse` to unstage) fed the header and first hunk
//! of `git diff`: the one process that changes the index. The app's old route ran `check-attr` and `diff` first; those
//! and making the patch are not in Git's time, so this comparison favours Git.
//!
//! The app has no discard of changes or lines, so there is no discard cell.
//!
//! Timed: the one Git process against the one engine call. Not timed: writing the file, staging it before an unstage,
//! making the patch, and the comparison (index, status and files of both copies). See `cells_speed/mod.rs` for the
//! pairs and the variables.
//!
//! Run with `cargo test --test line_staging_speed -- --ignored --nocapture`. Result lines:
//! `EVIDENCE|speed stage-lines|...` and `EVIDENCE|speed unstage-lines|...`.

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use cells::*;
use sgd_core::{DiffKind, DiffRequest, Git, LinePick, PickedLine, RepositoryLocation};
use std::path::Path;
use support::*;

const FILE: &str = "lines.txt";
/// The changed lines, from one (line numbers as Git counts them).
const FIRST: usize = 20;

fn line(n: usize) -> String {
    format!("line {n} of the long file, as it was committed")
}

fn content(lines: usize, changed: &[(usize, usize)]) -> String {
    (1..=lines)
        .map(|n| match changed.iter().find(|(at, _)| *at == n) {
            Some((_, version)) => format!("line {n} changed in version {version}\n"),
            None => format!("{}\n", line(n)),
        })
        .collect()
}

struct Lines {
    twins: Twins,
    lines: usize,
    unstage: bool,
    patch: Vec<u8>,
    pick: LinePick,
    engine: Option<(Git, RepositoryLocation)>,
}

fn build(dir: &Path, files: usize, lines: usize) {
    build_repository(dir, files, 20);
    write(dir, FILE, &in_checkout(content(lines, &[])));
    git_ok(dir, &["add", FILE]);
    git_dated_ok(dir, T0 + 500, &["commit", "-q", "-m", "the long file"]);
    settle(dir);
}

/// The header and the first hunk of a patch of one file.
fn first_hunk(patch: &str) -> String {
    let mut hunks = 0;
    patch
        .split_inclusive('\n')
        .take_while(|line| {
            hunks += usize::from(line.starts_with("@@"));
            hunks < 2
        })
        .collect()
}

impl Case for Lines {
    fn prepare(&mut self, pair: usize) {
        let version = pair + 1;
        let text = in_checkout(content(self.lines, &[(FIRST, version), (self.lines - 20, version)]));
        let unstage = self.unstage;
        self.twins.both(|dir| {
            git_ok(dir, &["reset", "-q", "--", FILE]);
            write(dir, FILE, &text);
            if unstage {
                git_ok(dir, &["add", FILE]);
            }
        });
        let mut args = vec!["diff", "--no-color", "--no-ext-diff"];
        if unstage {
            args.push("--cached");
        }
        args.extend(["--", FILE]);
        self.patch = first_hunk(&git_ok(&self.twins.git, &args)).into_bytes();
        self.pick = LinePick {
            removed: vec![PickedLine { number: FIRST as u32, text: line(FIRST) }],
            added: vec![PickedLine {
                number: FIRST as u32,
                text: format!("line {FIRST} changed in version {version}"),
            }],
        };
        self.engine = Some((native(), location(&self.twins.ours)));
    }

    fn git(&mut self, pair: usize) {
        let mut args = vec!["apply", "--cached", "--whitespace=nowarn"];
        if self.unstage {
            args.push("--reverse");
        }
        args.push("-");
        git_op(&self.twins.git, T0 + 10_000 + pair as i64, &args, Some(&self.patch));
    }

    fn ours(&mut self, _pair: usize) {
        let (git, location) = self.engine.as_ref().expect("prepared");
        let request = DiffRequest {
            directory: self.twins.ours.clone(),
            path: FILE.to_string(),
            old_path: None,
            kind: if self.unstage { DiffKind::Index } else { DiffKind::Worktree },
            commit: None,
            parent: None,
            ignore_whitespace: false,
            full_context: false,
        };
        git.apply_lines(location, &request, &self.pick).expect("the lines");
    }

    fn check(&mut self, pair: usize) {
        self.twins.assert_same("lines");
        let version = pair + 1;
        let staged_line = if self.unstage { self.lines - 20 } else { FIRST };
        assert_eq!(
            git_ok(&self.twins.ours, &["show", &format!(":{FILE}")]),
            content(self.lines, &[(staged_line, version)]),
            "exactly one of the two changes is staged"
        );
    }

    fn finish(&mut self) {
        self.twins.fsck();
    }
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn staging_lines_against_git() {
    let mut ratios = Vec::new();
    for (files, lines) in sizes(&[(1_000, 200), (10_000, 200), (10_000, 5_000)]) {
        for (name, unstage) in [("stage-lines", false), ("unstage-lines", true)] {
            let twins = Twins::new("cell_lines", |dir| build(dir, files, lines.max(100)));
            let mut case = Lines {
                twins,
                lines: lines.max(100),
                unstage,
                patch: Vec::new(),
                pick: LinePick::default(),
                engine: None,
            };
            ratios.push(measure(name, &format!("files={files} lines={}", lines.max(100)), &mut case));
        }
    }
    verdict(&ratios);
}
