//! How long the whole list of changes takes to read, in repositories of 1,000 and 10,000 files. (With 100,000 files, and
//! after a change that the app was told of, it is measured in `native_status_since_speed.rs`.)
//!
//! `git status --porcelain=v2 --branch --untracked-files=all -z` against `Git::status_or_refusal`, what the app reads when it
//! opens a repository and whenever it cannot know what changed.
//!
//! - unchanged: nothing differs;
//! - changed=1000, new=1000: so many files were changed, or are new;
//! - saved=1000: so many files were written again with the content they had. They are read, because their time is another
//!   one. Git then remembers the new times in its index; the app does not write while it reads.
//!
//! Each `just-written` (the files are written again right before every read) and, but for `saved`, `later` (they were
//! written once, more than a second before the first read).
//!
//! Timed: the one Git process against the one engine call, each in its own copy. Not timed: writing the files and comparing
//! the answers. See `cells_speed/mod.rs` for the pairs and the variables.
//!
//! Run with `cargo test --test refresh_speed -- --ignored --nocapture`. Result lines: `EVIDENCE|speed refresh|...`.

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "cells_speed/reading.rs"]
mod reading;
#[path = "native_local_writes/support.rs"]
mod support;

use cells::*;
use reading::*;
use sgd_core::{Git, RepositoryLocation};
use std::path::Path;

const STATUS: [&str; 5] = ["status", "--porcelain=v2", "--branch", "--untracked-files=all", "-z"];

/// The records of `git status --porcelain=v2 -z` as lines `<codes> <path>`; the first line says the branch.
fn records(printed: &str) -> String {
    let mut lines = vec!["branch main".to_string()];
    for record in printed.split('\0').filter(|record| !record.is_empty() && !record.starts_with('#')) {
        lines.push(match record.split_once(' ').expect("a record") {
            ("?", path) => format!("? {path}"),
            ("1", rest) => {
                let fields: Vec<&str> = rest.splitn(8, ' ').collect();
                format!("{} {}", fields[0], fields[7])
            }
            other => panic!("not expected: {other:?}"),
        });
    }
    sorted(lines)
}

fn status(git: &Git, location: &RepositoryLocation) -> Text {
    let status = git.status_or_refusal(location).expect("the status");
    Box::new(move || {
        assert!(status.unread.is_empty());
        let mut lines = vec![format!("branch {}", status.branch.as_deref().unwrap_or("-"))];
        lines.extend(status.changes.iter().map(|change| match change.is_untracked {
            true => format!("? {}", change.path),
            false => format!("{}{} {}", change.index_code, change.worktree_code, change.path),
        }));
        sorted(lines)
    })
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn reading_the_status_against_git() {
    let mut ratios = Vec::new();
    for (files, changed) in sizes(&[(1_000, 1_000), (10_000, 1_000)]) {
        let write = |what: &str, dir: &Path, version: usize| match what {
            "unchanged" => {}
            "changed" => change(dir, 0..changed, version),
            "new" => write_new(dir, changed, 0),
            "saved" => {
                for file in 0..changed {
                    let path = dir.join(path_of(file));
                    let text = std::fs::read(&path).unwrap();
                    std::fs::write(&path, text).unwrap();
                }
            }
            other => panic!("{other}"),
        };
        for (what, when) in [
            ("unchanged", "later"),
            ("changed", "just-written"),
            ("changed", "later"),
            ("new", "just-written"),
            ("new", "later"),
            ("saved", "just-written"),
        ] {
            let twins = Twins::repository("cell_refresh", files, 50);
            let before = |pair: usize| {
                if when == "just-written" || pair == 0 {
                    twins.both(|dir| write(what, dir, pair + 1_000));
                }
                if when == "later" && pair == 0 {
                    std::thread::sleep(std::time::Duration::from_millis(1_100));
                }
            };
            let mut reading = Reading::new(&twins.ours, &STATUS, &records, &status);
            reading.git = twins.git.clone();
            reading.before = &before;
            let size = if what == "unchanged" { what.to_string() } else { format!("{what}={changed}") };
            ratios.push(measure("refresh", &format!("files={files} {size} {when}"), &mut reading));
        }
    }
    verdict(&ratios);
}
