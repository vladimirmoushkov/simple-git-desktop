//! How long "Find in files" takes, in repositories of 1,000 and 10,000 files: in the files of the checkout and in an old
//! commit (50 commits back). The words match one line of every tenth file.
//!
//! `git grep -n --column -z -i -F` against `Git::grep` as the page of the app opens: small and capital letters are the same,
//! and at most 5,000 lines are told, which these words don't reach.
//!
//! Timed: the one Git process against the one engine call. Not timed: building the repository, making the engine
//! instance and comparing the files, lines and columns found. Both only read, so they share one copy. See
//! `cells_speed/mod.rs` for the pairs and the variables.
//!
//! Run with `cargo test --test find_in_files_speed -- --ignored --nocapture`. Result lines:
//! `EVIDENCE|speed find-in-files|...`.

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use cells::*;
use sgd_core::{
    Cancel, Git, GrepContent, GrepFile, GrepLimits, GrepPlace, GrepRequest, PatternKind, RepositoryLocation,
};
use std::path::PathBuf;
use support::*;

/// (the number of a file ends with 7)
const WORDS: &str = "7 version 0 line 3: the quick";

/// A matching line: file, line, column.
type Found = (String, u64, u64);

struct Search {
    repo: PathBuf,
    /// The commit that is searched; None for the checkout.
    commit: Option<String>,
    engine: Option<(Git, RepositoryLocation)>,
    /// What Git printed, read into lines only when the two are compared (that reading is not Git's time).
    printed: Vec<u8>,
    git: Vec<Found>,
    /// What the engine told, made into `ours` when the two are compared.
    told: Vec<GrepFile>,
    ours: Vec<Found>,
}

impl Case for Search {
    fn prepare(&mut self, _pair: usize) {
        let git = native();
        let location = location(&self.repo);
        self.engine = Some((git, location));
    }

    fn git(&mut self, _pair: usize) {
        let mut args = vec!["grep", "-n", "--column", "-z", "--color=never", "-i", "-F", "-e", WORDS];
        args.extend(self.commit.as_deref());
        self.printed = git_read(&self.repo, T0, &args, None);
    }

    fn ours(&mut self, _pair: usize) {
        let (git, location) = self.engine.as_ref().expect("an engine");
        let request = GrepRequest {
            pattern: WORDS.to_string(),
            kind: PatternKind::Plain,
            ignore_case: true,
            whole_words: false,
            place: match &self.commit {
                Some(id) => GrepPlace::Commit(id.clone()),
                None => GrepPlace::Checkout { new_files: false },
            },
            paths: Vec::new(),
            limits: GrepLimits::default(),
        };
        let mut told = Vec::new();
        git.grep(location, &request, &Cancel::new(), &mut |file| told.push(file)).expect("search");
        self.told = told;
    }

    fn check(&mut self, _pair: usize) {
        let before = self.commit.as_ref().map(|id| format!("{id}:")).unwrap_or_default();
        self.git = String::from_utf8_lossy(&self.printed)
            .lines()
            .map(|line| {
                let mut fields = line.split('\0');
                let path = fields.next().and_then(|path| path.strip_prefix(&before)).expect("a path").to_string();
                let mut number = || fields.next().and_then(|field| field.parse().ok()).expect("a number");
                (path, number(), number())
            })
            .collect();
        assert!(!self.git.is_empty());
        self.ours = Vec::new();
        for file in std::mem::take(&mut self.told) {
            if let GrepContent::Lines(lines) = file.content {
                self.ours.extend(lines.into_iter().map(|line| (file.path.clone(), line.number, line.column)));
            }
        }
        self.ours.sort();
        self.git.sort();
        assert!(self.git == self.ours, "Git found {} lines, ours {}", self.git.len(), self.ours.len());
    }
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn finding_in_files_against_git() {
    let mut ratios = Vec::new();
    // (each file is read)
    for (files, _) in sizes(&[(1_000, 1_000), (10_000, 10_000)]) {
        let sandbox = Sandbox::new("cell_find");
        let repo = sandbox.path("repo");
        build_repository(&repo, files, 50);
        let old = git_ok(&repo, &["rev-parse", "HEAD~50"]).trim().to_string();
        for (place, commit) in [("checkout", None), ("old-commit", Some(old.clone()))] {
            if commit.is_some() && has_crlf() {
                continue; // (no file of the checkout is read)
            }
            let mut search = Search {
                repo: repo.clone(),
                commit,
                engine: None,
                printed: Vec::new(),
                git: Vec::new(),
                told: Vec::new(),
                ours: Vec::new(),
            };
            ratios.push(measure("find-in-files", &format!("files={files} place={place} as-in-app"), &mut search));
        }
    }
    verdict(&ratios);
}
