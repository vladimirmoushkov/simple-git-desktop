//! What a merge, a fast-forward, a cherry-pick and a stash apply leave in the index for files that Git converts (CRLF): the sizes Git leaves, and no
//! file shown as changed.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use std::path::Path;
use std::time::{Duration, SystemTime};
use support::*;

const RULE: &str = "*.txt text eol=crlf\n";

fn commit(d: &Path, time: i64, message: &str) {
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, time, &["commit", "-q", "-m", message]);
}

/// Every working file as Git writes it (CRLF), and the index a second older than the files (`racy`) or newer.
fn as_git_writes_them(d: &Path, racy: bool) {
    git_ok(d, &["rm", "-q", "--cached", "-r", "."]);
    git_ok(d, &["reset", "-q", "--hard"]);
    assert_eq!(std::fs::read(d.join("keep.txt")).unwrap(), b"keep\r\n", "fixture: CRLF");
    let written = std::fs::metadata(d.join("keep.txt")).unwrap().modified().unwrap();
    let index = std::fs::File::options().write(true).open(d.join(".git/index")).unwrap();
    let second = Duration::from_secs(1);
    index.set_modified(if racy { written - second } else { written + 5 * second }).unwrap();
}

/// Both copies on `main` with CRLF files; `side` is one commit ahead of it (`change`), `main` too when `diverged`.
fn twins(sb: &Sandbox, racy: bool, diverged: bool, change: impl Fn(&Path)) -> Pair {
    let pair = Pair::empty(sb);
    pair.both(|d| {
        git_ok(d, &["config", "core.autocrlf", "false"]);
        write(d, ".gitattributes", RULE);
        write(d, "a.txt", "a\n");
        write(d, "keep.txt", "keep\n");
        commit(d, T0, "one");
        git_ok(d, &["switch", "-q", "-c", "side"]);
        change(d);
        commit(d, T0 + 60, "side");
        git_ok(d, &["switch", "-q", "main"]);
        if diverged {
            write(d, "main.txt", "main\n");
            commit(d, T0 + 120, "main");
        }
        as_git_writes_them(d, racy);
    });
    // the index the write makes is newer than the files that stay
    std::thread::sleep(Duration::from_millis(2100));
    pair
}

fn sizes(d: &Path) -> Vec<(String, u32)> {
    let index = git2::Repository::open(d).unwrap().index().unwrap();
    index.iter().map(|entry| (String::from_utf8_lossy(&entry.path).into_owned(), entry.file_size)).collect()
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Merge,
    Pick,
    Stash,
}

/// The action by Git and by the engine; what differs is added to `wrong`.
fn act_both(what: &str, action: Action, pair: &Pair, wrong: &mut Vec<String>) {
    let what = format!("{action:?}, {what}");
    let time = T0 + 600;
    let args: &[&str] = match action {
        Action::Merge => &["merge", "-q", "--ff", "--no-edit", "refs/heads/side"],
        Action::Pick => &["cherry-pick", "refs/heads/side"],
        Action::Stash => &["stash", "apply", "-q", "--index"],
    };
    git_dated_ok(&pair.git, time, args);
    let git = native_dated(time);
    let at = git.open(&pair.native).unwrap();
    let cancel = sgd_core::Cancel::new();
    match action {
        Action::Merge => {
            let head = head_id(&pair.native);
            sgd_core::native_write::merge_branch(&git, &at, "main", &head, "side", None, &cancel).unwrap();
        }
        Action::Pick => {
            let side = git_ok(&pair.native, &["rev-parse", "side"]).trim().to_string();
            let picked = git.cherry_pick(&at, &[side], &sgd_core::CherryPickOptions::default(), None, &cancel).unwrap();
            assert!(picked.completed(), "{what}: {picked:?}");
        }
        Action::Stash => {
            let stash = git.stashes(&at).unwrap().remove(0);
            git.apply_stash(&at, &stash, false, &cancel).unwrap();
        }
    }
    let mut expect = |says: &str, git: String, ours: String| {
        if git != ours {
            wrong.push(format!("{what}: {says}: git {git:?}, ours {ours:?}"));
        }
    };
    let status = git_ok(&pair.git, &["status", "--porcelain"]);
    if !matches!(action, Action::Pick) {
        assert!(!status.contains("keep.txt"), "{what}: Git leaves the file clean: {status}");
    }
    expect("status", status, git_ok(&pair.native, &["status", "--porcelain"]));
    expect("sizes", format!("{:?}", sizes(&pair.git)), format!("{:?}", sizes(&pair.native)));
    // (later than the files' second, or Git reads them whatever the entries say)
    let [by_git, ours] = [&pair.git, &pair.native].map(|d| {
        let index = std::fs::File::options().write(true).open(d.join(".git/index")).unwrap();
        index.set_modified(SystemTime::now() + Duration::from_secs(5)).unwrap();
        git_ok(d, &["diff-files", "--name-only"])
    });
    expect("diff-files", by_git, ours);
}

/// Both copies on `main` with CRLF files and a stash of a new staged file, an edit and, when `drops`, no rule.
/// `young`: the new file counts as changed since it was staged. With the rule gone `git stash push` then stores its
/// CRLF, else the staged LF; with the real time it is one or the other by the tick of the clock, in each copy by itself.
fn stashed(sb: &Sandbox, racy: bool, drops: bool, young: bool) -> Pair {
    let pair = Pair::empty(sb);
    pair.both(|d| {
        git_ok(d, &["config", "core.autocrlf", "false"]);
        write(d, ".gitattributes", RULE);
        write(d, "a.txt", "a\n");
        write(d, "keep.txt", "keep\n");
        commit(d, T0, "one");
        as_git_writes_them(d, false);
        write(d, "a.txt", "a changed\r\n");
        write(d, "side.txt", "side\r\n");
        let (now, minute) = (SystemTime::now(), Duration::from_secs(60));
        let side = std::fs::File::options().write(true).open(d.join("side.txt")).unwrap();
        side.set_modified(if young { now + minute } else { now - minute }).unwrap();
        drop(side);
        git_ok(d, &["add", "side.txt"]);
        if drops {
            // (staged from the blob, or the files that keep CRLF would be in the stash too)
            write(d, "a.txt", "a changed\n");
            git_ok(d, &["rm", "-q", "--cached", ".gitattributes"]);
            std::fs::remove_file(d.join(".gitattributes")).unwrap();
            let index = std::fs::File::options().write(true).open(d.join(".git/index")).unwrap();
            index.set_modified(SystemTime::now() + Duration::from_secs(5)).unwrap();
        }
        git_dated_ok(d, T0 + 60, &["stash", "push", "-q"]);
        let held = git_ok(d, &["diff", "--name-only", "stash@{0}^1", "stash@{0}"]);
        assert!(!held.contains("keep.txt") && held.contains("side.txt"), "fixture: {held}");
        let stored = git_ok(d, &["cat-file", "-s", "stash@{0}:side.txt"]);
        assert_eq!(stored.trim(), if drops && young { "6" } else { "5" }, "fixture: side.txt in the stash");
        as_git_writes_them(d, racy);
    });
    std::thread::sleep(Duration::from_millis(2100));
    pair
}

#[test]
fn a_merge_that_drops_an_eol_rule_leaves_the_files_clean() {
    let mut wrong = Vec::new();
    for (racy, diverged) in [(true, false), (true, true), (false, false), (false, true)] {
        let sb = Sandbox::new("integrate_drops_eol");
        let pair = twins(&sb, racy, diverged, |d| {
            std::fs::remove_file(d.join(".gitattributes")).unwrap();
            write(d, "side.txt", "side\n");
        });
        act_both(&format!("rule dropped, racy {racy}, diverged {diverged}"), Action::Merge, &pair, &mut wrong);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_merge_keeps_the_size_of_the_files_it_writes_with_crlf() {
    let mut wrong = Vec::new();
    for diverged in [false, true] {
        let sb = Sandbox::new("integrate_written");
        let pair = twins(&sb, true, diverged, |d| write(d, "side.txt", "side\n"));
        act_both(&format!("files written with CRLF, diverged {diverged}"), Action::Merge, &pair, &mut wrong);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Git's cherry-pick compares the racily clean entries after it moved the files, not before as its merge does: with the
/// rule gone the unchanged files show as changed, and with the rule there they keep their size.
#[test]
fn a_cherry_pick_leaves_converted_files_as_git_does() {
    let mut wrong = Vec::new();
    for (racy, drops) in [(true, true), (false, true), (true, false)] {
        let sb = Sandbox::new("pick_eol");
        let pair = twins(&sb, racy, true, |d| {
            write(d, "side.txt", "side\n");
            if drops {
                std::fs::remove_file(d.join(".gitattributes")).unwrap();
            }
        });
        act_both(&format!("racy {racy}, rule dropped {drops}"), Action::Pick, &pair, &mut wrong);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_stash_apply_leaves_converted_files_clean_as_git_does() {
    let mut wrong = Vec::new();
    let cases = [
        (true, true, false),
        (true, true, true),
        (false, true, false),
        (false, true, true),
        (true, false, false),
        (false, false, false),
    ];
    for (racy, drops, young) in cases {
        let sb = Sandbox::new("stash_eol");
        let pair = stashed(&sb, racy, drops, young);
        act_both(&format!("racy {racy}, rule dropped {drops}, young {young}"), Action::Stash, &pair, &mut wrong);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
