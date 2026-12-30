//! How long "History of this file" takes, in repositories of 1,000 and 10,000 files: 500 commits, every tenth of which
//! changes the file asked about, which was renamed twice on the way.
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
use sgd_core::{Cancel, FileHistoryFrom, FileHistoryRequest, Git, RepositoryLocation};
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
    git: Vec<Listed>,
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
        let printed = git_read(&self.repo, T0, &args, None);
        self.git = String::from_utf8_lossy(&printed)
            .split('\x01')
            .skip(1)
            .map(|record| {
                let mut fields = record.split('\0').filter(|field| !field.is_empty());
                let id = fields.next().expect("an id").to_string();
                (id, fields.next_back().expect("a name").to_string())
            })
            .collect();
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
        let page = git.file_history(location, &request, &Cancel::new()).expect("history");
        assert!(page.next.is_none(), "the history fits one page");
        self.ours = page
            .entries
            .into_iter()
            .map(|entry| (entry.commit.id, entry.files.into_iter().next_back().expect("a file").path))
            .collect();
    }

    fn check(&mut self, _pair: usize) {
        assert!(self.git.len() > 40, "Git listed {} commits", self.git.len());
        assert_eq!(self.git, self.ours);
    }
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn the_history_of_a_renamed_file_against_git() {
    let mut ratios = Vec::new();
    for (files, _) in sizes(&[(1_000, 0), (10_000, 0)]) {
        let sandbox = Sandbox::new("cell_file_history");
        let repo = sandbox.path("repo");
        build(&repo, files);
        let mut history = History { repo, engine: None, git: Vec::new(), ours: Vec::new() };
        let detail = format!("files={files} commits={COMMITS} renames={}", RENAMED_AT.len());
        ratios.push(measure("file-history", &detail, &mut history));
    }
    verdict(&ratios);
}
