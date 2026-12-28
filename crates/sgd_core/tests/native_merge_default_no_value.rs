//! `merge.default` without a value, beside Git: a merge, a cherry-pick or a stash that merges no file by content goes through,
//! also where a file was moved, and one that does is refused with nothing changed.
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::{Cancel, CherryPickOptions};
use std::path::Path;
use support::*;

const TEXT: &str = "one\ntwo\nthree\nfour\nfive\nsix\nseven\n";

fn commit(d: &Path, at: i64) {
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, T0 + at, &["commit", "-q", "-m", &format!("work {at}")]);
}

/// `side` has three commits after the common one: each moves a file, and with `by_content` the last also edits `a.txt`, which
/// `main` edits elsewhere. The stash has the changes of the last.
fn prepared(d: &Path, by_content: bool, stash: bool) {
    let ends = |from: &str, to: &str| TEXT.replace(from, to);
    write(d, "a.txt", TEXT);
    for n in 1..=3 {
        write(d, &format!("m{n}.txt"), &TEXT.replace("e", &format!("{n}{n}")));
    }
    write(d, "k.txt", "kept\n");
    commit(d, 1);
    git_ok(d, &["switch", "-q", "-c", "side"]);
    let step = |n: i64| {
        git_ok(d, &["mv", &format!("m{n}.txt"), &format!("moved{n}.txt")]);
        if n == 3 && by_content {
            write(d, "a.txt", &ends("seven", "SEVEN"));
        }
    };
    for n in 1..=3 {
        step(n);
        commit(d, 1 + n);
    }
    git_ok(d, &["switch", "-q", "main"]);
    write(d, "k.txt", "edited\n");
    write(d, "a.txt", &ends("one", "ONE"));
    commit(d, 5);
    if stash {
        git_ok(d, &["switch", "-q", "--detach", "main~1"]);
        step(3);
        git_dated_ok(d, T0 + 6, &["stash", "-q"]);
        git_ok(d, &["switch", "-q", "main"]);
    }
    let config = git_dir(d).join("config");
    std::fs::write(&config, std::fs::read_to_string(&config).unwrap() + "[merge]\n\tdefault\n").unwrap();
}

#[test]
fn a_merge_default_without_a_value_counts_where_a_file_is_merged_by_content() {
    common::require_git_at_least(2, 56);
    let mut wrong = Vec::new();
    for (way, command) in [
        ("merge", &["merge", "-q", "--no-edit", "side"][..]),
        ("one pick", &["cherry-pick", "-x", "side"]),
        ("several picks", &["cherry-pick", "-x", "main..side"]),
        ("stash apply", &["stash", "apply", "-q", "--index"]),
        ("stash pop", &["stash", "pop", "-q", "--index"]),
    ] {
        for by_content in [false, true] {
            let sb = Sandbox::new("merge-default");
            let pair = Pair::empty(&sb);
            pair.both(|d| prepared(d, by_content, way.starts_with("stash")));
            let before = snapshot(&pair.native);
            let theirs = git_dated_try(&pair.git, T0 + 9, command);
            let (git, l, c, d) = (native_dated(T0 + 9), location(&pair.native), Cancel::new(), &*pair.native);
            let words = |error: anyhow::Error| format!("{error:#}");
            let ours = match way {
                "merge" => git.merge_branch(&l, "main", &head_id(d), "side", None, &c).map(drop).map_err(words),
                "stash apply" | "stash pop" => {
                    let stash = git.stashes(&l).unwrap().remove(0);
                    git.apply_stash(&l, &stash, way == "stash pop", &c).map(drop).map_err(words)
                }
                _ => {
                    let range = if way == "one pick" { "side~1..side" } else { "main..side" };
                    let ids: Vec<String> =
                        git_ok(d, &["rev-list", "--reverse", range]).lines().map(String::from).collect();
                    git.cherry_pick(&l, &ids, &CherryPickOptions::default(), None, &c).map_err(words).and_then(
                        |result| {
                            // (one that stops after others is an answer)
                            if result.state.is_none() && result.stop.is_none() { Ok(()) } else { Err(result.message) }
                        },
                    )
                }
            };
            let (said, after, gits) = (theirs.text(), snapshot(d), snapshot(&pair.git));
            assert_eq!(theirs.ok(), !by_content, "{way}: what Git does: {said}");
            // (Git and the engine keep the picks before the one that is refused)
            let expected = if by_content && way != "several picks" { before } else { gits };
            let refused = ours.as_ref().is_err_and(|error| error.contains("merge.default has no value"));
            if refused != by_content || after != expected {
                let other: Vec<_> = expected.lines().filter(|line| !after.contains(line)).collect();
                let mine: Vec<_> = after.lines().filter(|line| !expected.contains(line)).collect();
                wrong.push(format!(
                    "{way}, by content: {by_content}: {said}\n{ours:?}\nonly expected: {other:#?}\nonly here: {mine:#?}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n==========\n"));
}

/// A squash merges nothing.
#[test]
fn a_squash_does_not_ask_for_merge_default() {
    let results = ["", "[merge]\n\tdefault\n"].map(|setting| {
        let sb = Sandbox::new("merge-default-squash");
        let d = &*Pair::empty(&sb).native;
        prepared(d, true, false);
        let config = git_dir(d).join("config");
        let text = std::fs::read_to_string(&config).unwrap().replace("[merge]\n\tdefault\n", setting);
        std::fs::write(&config, text).unwrap();
        git_ok(d, &["switch", "-q", "side"]);
        let ids: Vec<String> = git_ok(d, &["rev-list", "side~3..side"]).lines().map(String::from).collect();
        native_dated(T0 + 9).squash_commits(&location(d), "side", &head_id(d), &ids, "squashed", None).unwrap();
        git_ok(d, &["log", "--format=%H %T %s", "side"])
    });
    assert_eq!(results[0], results[1]);
    assert_eq!(results[1].lines().count(), 2);
}
