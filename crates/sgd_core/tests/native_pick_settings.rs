//! A hook that changes `commit.cleanup` while several commits are picked, with Git as the oracle: Git asks the setting once,
//! before the first pick, so the change counts for the next cherry-pick and not for the rest of this one.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::{Cancel, CherryPickOptions};
use std::path::Path;
use support::*;

const MESSAGE: &str = "work  \n\n\n# a note\n\nend\n\n";

fn commit(dir: &Path, at: i64, file: &str, message: &str) {
    write(dir, file, "text\n");
    write(dir, ".git/made", message);
    git_ok(dir, &["add", "-A"]);
    git_dated_ok(dir, T0 + at, &["commit", "-q", "--cleanup=verbatim", "-F", ".git/made"]);
}

fn prepared(dir: &Path) {
    commit(dir, 1, "base.txt", "base\n");
    git_ok(dir, &["switch", "-q", "-c", "side"]);
    for n in 0..3 {
        commit(dir, 10 + n, &format!("n{n}.txt"), MESSAGE);
    }
    git_ok(dir, &["switch", "-q", "main"]);
    commit(dir, 20, "main.txt", "main\n");
}

fn messages(dir: &Path) -> Vec<String> {
    let ids = git_ok(dir, &["rev-list", "--reverse", "main", "^side"]);
    let raw = |id: &str| git_ok(dir, &["cat-file", "commit", id]).split_once("\n\n").unwrap().1.to_string();
    ids.lines().map(raw).collect()
}

#[test]
fn a_hook_that_changes_the_cleanup_is_heard_by_the_next_cherry_pick() {
    let mut different = Vec::new();
    for event in ["prepare-commit-msg", "post-commit", "reference-transaction"] {
        for (before, after) in [("", "strip"), ("strip", "verbatim"), ("whitespace", "no-such-word")] {
            for record_origin in [false, true] {
                let name = format!("{event}, from {before:?} to {after:?}, -x {record_origin}");
                let sb = Sandbox::new("pick-settings");
                let pair = Pair::empty(&sb);
                pair.both(prepared);
                pair.both(|dir| {
                    if !before.is_empty() {
                        git_ok(dir, &["config", "commit.cleanup", before]);
                    }
                    let hook = format!(
                        "#!/bin/sh\n[ -e .git/done ] && exit 0\n: > .git/done\ngit config commit.cleanup {after}\nexit 0\n"
                    );
                    std::fs::create_dir_all(git_dir(dir).join("hooks")).unwrap();
                    common::write_hook(git_dir(dir).join("hooks").join(event), hook).unwrap();
                });
                // (the second time the setting is as the hook left it)
                for time in ["the first time", "again"] {
                    let start = git_ok(&pair.git, &["rev-parse", "main"]).trim().to_string();
                    let picks = ["cherry-pick", "-x", "main..side"];
                    let picks: Vec<&str> = picks.into_iter().filter(|word| record_origin || *word != "-x").collect();
                    let theirs = git_dated_try(&pair.git, T0 + 100, &picks);
                    let ids = git_ok(&pair.native, &["rev-list", "--reverse", "main..side"]);
                    let ids: Vec<String> = ids.lines().map(String::from).collect();
                    let options = CherryPickOptions { record_origin, ..CherryPickOptions::default() };
                    let ours = native_dated(T0 + 100).cherry_pick(
                        &location(&pair.native),
                        &ids,
                        &options,
                        None,
                        &Cancel::new(),
                    );
                    assert!(theirs.ok(), "{name}: {}", theirs.text());
                    assert_eq!(git_ok(&pair.git, &["config", "commit.cleanup"]).trim(), after, "{name}");
                    let (git, mine) = (messages(&pair.git), messages(&pair.native));
                    if ours.is_err() || git != mine {
                        different.push(format!("{name}, {time}: {ours:?}\n  git  {git:?}\n  ours {mine:?}"));
                    }
                    let back = start.as_str();
                    pair.both(|dir| drop(git_ok(dir, &["reset", "-q", "--hard", "HEAD~3"])));
                    assert_eq!(git_ok(&pair.git, &["rev-parse", "main"]).trim(), back);
                }
            }
        }
    }
    assert!(different.is_empty(), "{}", different.join("\n"));
}
