//! How long "History of this file" takes, in repositories of 1,000, 10,000 and 30,000 files: 500 commits, every tenth of which
//! changes the file asked about, which was renamed twice on the way. With 30,000 files the topmost folder has 300 entries.
//!
//! `git --literal-pathspecs log --follow --name-status` against the first page of `Git::file_history`.
//!
//! Timed: the one Git process against the one engine call. Not timed: building the repository, making the engine
//! instance and comparing the commits and their files. Both only read, so they share one copy. See
//! `cells_speed/mod.rs` for the pairs and the variables.
//!
//! Run with `cargo test --test file_history_speed -- --ignored --nocapture`. Result lines:
//! `EVIDENCE|speed file-history|...`.

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use cells::*;
use sgd_core::{Cancel, FileHistoryFrom, FileHistoryPage, FileHistoryRequest, Git, RepositoryLocation};
use std::path::{Path, PathBuf};
use support::*;

const COMMITS: usize = 500;
/// The name of the followed file, from the oldest, and the commits that rename it.
const NAMES: [&str; 3] = ["docs/first.txt", "docs/second.txt", "last.txt"];
const RENAMED_AT: [usize; 2] = [155, 355];

fn content(version: usize) -> String {
    (0..30).map(|line| format!("line {line} version {}\n", if line == version % 30 { version } else { 0 })).collect()
}

fn build(dir: &Path, files: usize) {
    build_history(dir, |stream| {
        let mut first: String = (0..files).map(|file| inline(&path_of(file), &text_of(file, 0))).collect();
        first.push_str(&inline(NAMES[0], &content(0)));
        record(stream, T0, &first);
        let mut name = 0;
        for n in 1..COMMITS {
            let changes = if RENAMED_AT.contains(&n) {
                name += 1;
                format!("R {} {}\n", NAMES[name - 1], NAMES[name])
            } else if n % 10 == 0 {
                inline(NAMES[name], &content(n))
            } else {
                inline(&path_of((n * 37) % files), &text_of((n * 37) % files, n))
            };
            record(stream, T0 + n as i64, &changes);
        }
    });
}

/// A commit of the history: its id and the last name it lists.
type Listed = (String, String);

struct History {
    repo: PathBuf,
    engine: Option<(Git, RepositoryLocation)>,
    /// What Git printed, read only when the two are compared (that reading is not Git's time).
    printed: Vec<u8>,
    git: Vec<Listed>,
    /// What the engine answered, made into `ours` when the two are compared.
    page: Option<FileHistoryPage>,
    ours: Vec<Listed>,
}

impl Case for History {
    fn prepare(&mut self, _pair: usize) {
        let git = native();
        let location = location(&self.repo);
        self.engine = Some((git, location));
    }

    fn git(&mut self, _pair: usize) {
        let args = [
            "--literal-pathspecs",
            "log",
            "--follow",
            "--name-status",
            "-z",
            "--format=%x01%H%x00%P%x00%an%x00%aI%x00%s",
            "HEAD",
            "--",
            NAMES[2],
        ];
        self.printed = git_read(&self.repo, T0, &args, None);
    }

    fn ours(&mut self, _pair: usize) {
        let (git, location) = self.engine.as_ref().expect("an engine");
        let request = FileHistoryRequest {
            tip: "HEAD".to_string(),
            path: NAMES[2].as_bytes().to_vec(),
            follow: true,
            search: String::new(),
            from: FileHistoryFrom::Page(0),
            page_size: 200,
        };
        self.page = Some(git.file_history(location, &request, &Cancel::new()).expect("history"));
    }

    fn check(&mut self, _pair: usize) {
        let page = self.page.take().expect("an answer");
        assert!(page.next.is_none(), "the history fits one page");
        self.ours = page
            .entries
            .into_iter()
            .map(|entry| (entry.commit.id, entry.files.into_iter().next_back().expect("a file").path))
            .collect();
        self.git = String::from_utf8_lossy(&self.printed)
            .split('\x01')
            .skip(1)
            .map(|record| {
                let mut fields = record.split('\0').filter(|field| !field.is_empty());
                let id = fields.next().expect("an id").to_string();
                (id, fields.next_back().expect("a name").to_string())
            })
            .collect();
        assert!(self.git.len() > 40, "Git listed {} commits", self.git.len());
        assert_eq!(self.git, self.ours);
    }
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn the_history_of_a_renamed_file_against_git() {
    let mut ratios = Vec::new();
    for (files, _) in sizes(&[(1_000, 0), (10_000, 0), (30_000, 0)]) {
        let sandbox = Sandbox::new("cell_file_history");
        let repo = sandbox.path("repo");
        build(&repo, files);
        let mut history =
            History { repo, engine: None, printed: Vec::new(), git: Vec::new(), page: None, ours: Vec::new() };
        let top_folders = if files < 30_000 { String::new() } else { format!(" top-folders={}", files / 100) };
        let detail = format!("files={files} commits={COMMITS} renames={}{top_folders}", RENAMED_AT.len());
        ratios.push(measure("file-history", &detail, &mut history));
    }
    verdict(&ratios);
}
