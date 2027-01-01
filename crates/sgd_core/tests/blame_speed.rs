//! How long "Blame" takes, in repositories of 1,000 and 10,000 files: a usual file (200 lines, 20 commits) and a long
//! file with a long history (5,000 lines, 10,000 commits that each change one line).
//!
//! `git blame --porcelain --no-textconv` against `Git::blame` of the file in the checkout.
//!
//! Timed: the one Git process against the one engine call. Not timed: building the repository, making the engine
//! instance and comparing the commit of every line. Both only read, so they share one copy. See `cells_speed/mod.rs`
//! for the pairs and the variables.
//!
//! Run with `cargo test --test blame_speed -- --ignored --nocapture`. Result lines: `EVIDENCE|speed blame|...`.

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use cells::*;
use sgd_core::{Blame, BlameAt, BlameIgnored, BlameRequest, Cancel, Git, RepositoryLocation};
use std::path::{Path, PathBuf};
use support::*;

const TARGET: &str = "target.txt";

fn content(lines: &[usize]) -> String {
    lines.iter().enumerate().map(|(at, by)| format!("line {at} by {by}\n")).collect()
}

/// `files` files and [`TARGET`] of `lines` lines, then `commits` commits that each change one line of it.
fn build(dir: &Path, files: usize, lines: usize, commits: usize) {
    build_history(dir, |stream| {
        let mut last = vec![0; lines];
        let mut first: String = (0..files).map(|file| inline(&path_of(file), &text_of(file, 0))).collect();
        first.push_str(&inline(TARGET, &content(&last)));
        record(stream, T0, &first);
        for n in 1..=commits {
            last[(n * 37) % lines] = n;
            record(stream, T0 + n as i64, &inline(TARGET, &content(&last)));
        }
    });
}

struct Blamed {
    repo: PathBuf,
    engine: Option<(Git, RepositoryLocation)>,
    /// What Git printed, read only when the two are compared (that reading is not Git's time).
    printed: Vec<u8>,
    git: Vec<String>,
    /// What the engine answered, made into `ours` when the two are compared.
    answer: Option<Blame>,
    ours: Vec<String>,
}

impl Case for Blamed {
    fn prepare(&mut self, _pair: usize) {
        let git = native();
        let location = location(&self.repo);
        self.engine = Some((git, location));
    }

    fn git(&mut self, _pair: usize) {
        self.printed = git_read(&self.repo, T0, &["blame", "--porcelain", "--no-textconv", "--", TARGET], None);
    }

    fn ours(&mut self, _pair: usize) {
        let (git, location) = self.engine.as_ref().expect("an engine");
        let request = BlameRequest {
            path: TARGET.to_string(),
            at: BlameAt::Checkout,
            ignore_whitespace: false,
            lines: None,
            // (as the app asks; the two differ only where a list of commits to leave out is set)
            ignored: BlameIgnored::Shown,
        };
        self.answer = Some(git.blame(location, &request, &mut |_| {}, &Cancel::new()).expect("blame"));
    }

    fn check(&mut self, _pair: usize) {
        // (the head of a line's part: `<commit> <line there> <line here>[ <lines of the group>]`)
        self.git = String::from_utf8_lossy(&self.printed)
            .lines()
            .filter_map(|line| line.split_once(' ').filter(|(id, _)| id.len() == 40))
            .map(|(id, _)| id.to_string())
            .collect();
        let blame = self.answer.take().expect("an answer");
        self.ours = blame
            .groups
            .iter()
            .flat_map(|group| std::iter::repeat_n(blame.commits[group.commit].id.clone(), group.lines as usize))
            .collect();
        assert!(!self.git.is_empty());
        assert!(self.git == self.ours, "the commits of the lines differ from Git's");
    }
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn blaming_a_file_against_git() {
    let mut ratios = Vec::new();
    for (files, _) in sizes(&[(1_000, 0), (10_000, 0)]) {
        for (case, lines, commits) in [("usual", 200, 20), ("long", 5_000, 10_000)] {
            let sandbox = Sandbox::new("cell_blame");
            let repo = sandbox.path("repo");
            build(&repo, files, lines, commits);
            let mut blamed =
                Blamed { repo, engine: None, printed: Vec::new(), git: Vec::new(), answer: None, ours: Vec::new() };
            ratios.push(measure("blame", &format!("files={files} case={case}"), &mut blamed));
        }
    }
    verdict(&ratios);
}
