//! The files of a switch, a merge and a cherry-pick are written as the attributes say that come with it, or that only the index
//! holds, as Git writes them, by the calling thread and by several. What a file is written by is decided before the first one is: the threads have the
//! objects and nothing else, and no answer comes from the files that this same switch has changed by then.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::native_write::worktree_writer::set_workers;
use sgd_core::{Cancel, CherryPickOptions};
use std::path::Path;
use support::*;

const NAMES: [&str; 8] = [
    ".gitattributes",
    ".gitignore",
    "same.txt",
    "changed.txt",
    "deep/new.txt",
    "deep/kept.bin",
    "deep/named.txt",
    "deep/.gitattributes",
];

fn commit(at: &Path, step: i64) {
    git_ok(at, &["add", "-A"]);
    git_dated_ok(at, T0 + step, &["commit", "-q", "-m", &format!("work {step}")]);
}

/// Every file as it is on the disk, and what Git says of the checkout. (`status` reads what the index's stat does not settle.)
fn state(at: &Path) -> Vec<String> {
    let mut all: Vec<String> = NAMES
        .iter()
        .map(|name| match std::fs::read(at.join(name)) {
            Ok(bytes) => format!("{name}: {:?}", String::from_utf8(bytes).unwrap()),
            Err(error) => format!("{name}: {:?}", error.kind()),
        })
        .collect();
    all.push(git_ok(at, &["symbolic-ref", "HEAD"]));
    all.push(git_ok(at, &["ls-files", "-s", "--eol"]));
    all.push(git_ok(at, &["status", "--porcelain=v2", "--ignored"]));
    all
}

fn file<'a>(state: &'a [String], name: &str) -> &'a str {
    let at = NAMES.iter().position(|known| *known == name).unwrap();
    &state[at][name.len() + 2..]
}

fn both(pair: &Pair, to: &str, what: &str) -> Vec<String> {
    git_ok(&pair.git, &["switch", "-q", to]);
    native().switch(&location(&pair.native), to, None, &Cancel::new()).unwrap();
    let (git, ours) = (state(&pair.git), state(&pair.native));
    assert_eq!(ours, git, "{what}, to {to}");
    ours
}

const ATTRIBUTES: &str = "*.txt text eol=crlf\n*.bin -text\nnamed.txt ident\n";

fn files(at: &Path, word: &str) {
    write(at, "changed.txt", &format!("one\n{word}\n"));
    write(at, "deep/new.txt", &format!("new\n{word}\n"));
    write(at, "deep/kept.bin", &format!("bin\n{word}\n"));
    write(at, "deep/named.txt", &format!("$Id$\n{word}\n"));
}

fn by_one_and_by_several(row: impl Fn(&str)) {
    for (workers, name) in [(1, "one thread"), (4, "four threads")] {
        set_workers(Some(workers));
        row(name);
        set_workers(None);
    }
}

#[test]
fn a_switch_that_brings_the_rules_writes_its_files_by_them() {
    by_one_and_by_several(|threads| {
        let sandbox = Sandbox::new("switch-attributes");
        let pair = Pair::empty(&sandbox);
        pair.both(|at| {
            write(at, "same.txt", "same\n");
            write(at, "changed.txt", "one\n");
            commit(at, 1);
            git_ok(at, &["switch", "-q", "-c", "side"]);
            write(at, ".gitattributes", ATTRIBUTES);
            write(at, "deep/.gitattributes", "new.txt eol=lf\n");
            write(at, ".gitignore", "*.log\n");
            files(at, "side");
            commit(at, 2);
            git_ok(at, &["switch", "-q", "main"]);
            // (ignored by the branch that comes, and only by it)
            write(at, "own.log", "mine\n");
        });
        let there = both(&pair, "side", &format!("rules that come, {threads}"));
        assert_eq!(file(&there, "changed.txt"), "\"one\\r\\nside\\r\\n\"");
        assert_eq!(file(&there, "deep/new.txt"), "\"new\\nside\\n\"");
        assert_eq!(file(&there, "deep/kept.bin"), "\"bin\\nside\\n\"");
        assert!(file(&there, "deep/named.txt").contains("$Id: "), "{there:?}");
        assert_eq!(there.last().unwrap(), "! own.log\n");
        let back = both(&pair, "main", &format!("rules that go, {threads}"));
        assert_eq!(file(&back, "changed.txt"), "\"one\\n\"");
        assert_eq!(back.last().unwrap(), "? own.log\n");
    });
}

#[test]
fn rules_that_only_the_index_holds_count_for_a_switch() {
    by_one_and_by_several(|threads| {
        let sandbox = Sandbox::new("switch-attributes-index");
        let pair = Pair::empty(&sandbox);
        pair.both(|at| {
            write(at, ".gitattributes", ATTRIBUTES);
            write(at, "same.txt", "same\n");
            files(at, "main");
            commit(at, 1);
            git_ok(at, &["switch", "-q", "-c", "side"]);
            files(at, "side");
            commit(at, 2);
            git_ok(at, &["switch", "-q", "main"]);
            // the person has deleted the file, and the index still has it
            std::fs::remove_file(at.join(".gitattributes")).unwrap();
        });
        let there = both(&pair, "side", &format!("rules in the index alone, {threads}"));
        assert_eq!(file(&there, ".gitattributes"), "NotFound");
        assert_eq!(file(&there, "changed.txt"), "\"one\\r\\nside\\r\\n\"");
        both(&pair, "main", &format!("rules in the index alone, {threads}"));
    });
}

/// What one step has written is what the next one of the same operation reads, also where its repository stays open: a merge,
/// and two commits that are picked one after the other, of which the first brings the rules and the second takes them away
/// again or changes files by them.
#[test]
fn the_rules_that_one_step_brings_count_for_the_next() {
    by_one_and_by_several(|threads| {
        let sandbox = Sandbox::new("step-attributes");
        let pair = Pair::empty(&sandbox);
        pair.both(|at| {
            write(at, "same.txt", "same\n");
            write(at, "changed.txt", "one\n");
            commit(at, 1);
            git_ok(at, &["switch", "-q", "-c", "side"]);
            write(at, ".gitattributes", ATTRIBUTES);
            write(at, ".gitignore", "*.log\n");
            write(at, "deep/named.txt", "$Id$\nfirst\n");
            commit(at, 2);
            files(at, "side");
            write(at, "deep/.gitattributes", "new.txt eol=lf\n");
            commit(at, 3);
            git_ok(at, &["rm", "-q", ".gitattributes", ".gitignore"]);
            write(at, "changed.txt", "one\nlast\n");
            commit(at, 4);
            git_ok(at, &["switch", "-q", "main"]);
            write(at, "own.log", "mine\n");
        });
        let (git, here, cancel) = (native_dated(T0 + 100), pair.location(), Cancel::new());
        let start = head_id(&pair.git);
        let picked = |last: usize| -> Vec<String> {
            let all = git_ok(&pair.git, &["rev-list", "--reverse", "main..side"]);
            all.lines().take(last).map(str::to_string).collect()
        };
        for (last, ends, name) in
            [(2, "\"one\\r\\nside\\r\\n\"", "they come"), (3, "\"one\\nlast\\n\"", "they go again")]
        {
            let ids = picked(last);
            let args: Vec<&str> = std::iter::once("cherry-pick").chain(ids.iter().map(String::as_str)).collect();
            git_dated_ok(&pair.git, T0 + 100, &args);
            git.cherry_pick(&here, &ids, &CherryPickOptions::default(), None, &cancel).unwrap();
            let (theirs, ours) = (state(&pair.git), state(&pair.native));
            assert_eq!(ours, theirs, "picked, {name}, {threads}");
            assert_eq!(file(&ours, "changed.txt"), ends, "{name}");
            assert!(ours.last().unwrap().ends_with(if last == 2 { "! own.log\n" } else { "? own.log\n" }), "{ours:?}");
            pair.both(|at| drop(git_ok(at, &["reset", "-q", "--hard", &start])));
        }
        pair.both(|at| {
            write(at, "beside.txt", "beside\n");
            git_ok(at, &["add", "beside.txt"]);
            git_dated_ok(at, T0 + 5, &["commit", "-q", "-m", "beside"]);
            git_ok(at, &["branch", "-f", "side", "side~1"]);
        });
        git_dated_ok(&pair.git, T0 + 100, &["merge", "-q", "--no-edit", "side"]);
        git.merge_branch(&here, "main", &head_id(&pair.native), "side", None, &cancel).unwrap();
        let (theirs, ours) = (state(&pair.git), state(&pair.native));
        assert_eq!(ours, theirs, "merged, {threads}");
        assert_eq!(file(&ours, "changed.txt"), "\"one\\r\\nside\\r\\n\"");
        assert_eq!(file(&ours, "deep/new.txt"), "\"new\\nside\\n\"");
    });
}
