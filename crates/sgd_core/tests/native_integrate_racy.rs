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

/// A file the action changes, edited in the second the index was written in: the same size, and the time set back to the
/// entry's. Git reads such a file (its entry is racily clean) and refuses; the edit stays, here as there. `hooked`: the
/// edit is made in the engine's copy after the proof, before it takes the lock of the index, and has its own time (the look
/// right before a file is replaced compares size and modification time, not the change time).
fn racy_edit(what: &str, trust_ctime: bool, whole_seconds: bool, hooked: bool) {
    let case = format!("{what}, core.trustctime {trust_ctime}, whole seconds {whole_seconds}, hooked {hooked}");
    let sb = Sandbox::new("integrate_racy_edit");
    let pair = Pair::empty(&sb);
    let edit = |d: &Path, time: SystemTime| {
        std::fs::write(d.join("f"), "mine\n").unwrap();
        std::fs::File::options().write(true).open(d.join("f")).unwrap().set_modified(time).unwrap();
    };
    let seconds = |time: SystemTime| time.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs();
    pair.both(|d| {
        git_ok(d, &["config", "core.trustctime", if trust_ctime { "true" } else { "false" }]);
        write(d, "f", "base\n");
        write(d, "keep", "keep\n");
        commit(d, T0, "one");
        git_ok(d, &["switch", "-q", "-c", "side"]);
        write(d, "f", "side\n");
        commit(d, T0 + 60, "side");
        git_ok(d, &["switch", "-q", "main"]);
        if what == "stash" {
            write(d, "f", "side\n");
            git_dated_ok(d, T0 + 90, &["stash", "push", "-q"]);
        }
        if matches!(what, "merge" | "pick") {
            write(d, "main.txt", "main\n");
            commit(d, T0 + 120, "main");
        }
        // (again when the clock went into another second between the entry and the edit)
        let mut tries = 0;
        loop {
            let start = SystemTime::now();
            let whole = SystemTime::UNIX_EPOCH + Duration::from_secs(seconds(start));
            let time = if whole_seconds { whole } else { whole + Duration::from_nanos(123_456_700) };
            std::fs::remove_file(d.join("f")).unwrap();
            write(d, "f", "base\n");
            std::fs::File::options().write(true).open(d.join("f")).unwrap().set_modified(time).unwrap();
            git_ok(d, &["update-index", "f"]);
            let index = std::fs::File::options().write(true).open(d.join(".git/index")).unwrap();
            index.set_modified(whole).unwrap();
            if !(hooked && d == pair.native) {
                edit(d, time);
            }
            if seconds(SystemTime::now()) == seconds(start) {
                break;
            }
            tries += 1;
            assert!(tries < 20, "fixture: {case}");
        }
    });
    let time = T0 + 600;
    let by_git = git_dated_try(
        &pair.git,
        time,
        match what {
            "merge" | "fast-forward" => &["merge", "-q", "--no-edit", "side"],
            "pick" => &["cherry-pick", "side"],
            "stash" => &["stash", "apply", "-q"],
            _ => &["switch", "-q", "side"],
        },
    );
    assert!(!by_git.ok(), "{case}: Git refuses");
    assert_eq!(read(&pair.git, "f"), "mine\n", "{case}: and keeps the edit");
    let git = native_dated(time);
    let at = git.open(&pair.native).unwrap();
    let cancel = sgd_core::Cancel::new();
    if hooked {
        let d = pair.native.clone();
        sgd_core::native_write::index_txn::set_before_lock_hook(Some(Box::new(move || {
            std::fs::write(d.join("f"), "mine\n").unwrap();
        })));
    }
    let ours = match what {
        "merge" | "fast-forward" => {
            let head = head_id(&pair.native);
            sgd_core::native_write::merge_branch(&git, &at, "main", &head, "side", None, &cancel).map(drop)
        }
        "pick" => {
            let side = git_ok(&pair.native, &["rev-parse", "side"]).trim().to_string();
            git.cherry_pick(&at, &[side], &sgd_core::CherryPickOptions::default(), None, &cancel).map(drop)
        }
        "stash" => {
            let stash = git.stashes(&at).unwrap().remove(0);
            git.apply_stash(&at, &stash, false, &cancel).map(drop)
        }
        _ => git.switch(&at, "side", None, &cancel).map(drop),
    };
    sgd_core::native_write::index_txn::set_before_lock_hook(None);
    assert_eq!(read(&pair.native, "f"), "mine\n", "{case}: the edit stays: {ours:?}");
    assert_eq!(
        git_ok(&pair.native, &["diff", "--name-only", "HEAD", "--", "f"]),
        "f\n",
        "{case}: and shows as changed"
    );
    if !hooked {
        assert!(ours.is_err(), "{case}: refused");
        assert_eq!(head_id(&pair.git), head_id(&pair.native), "{case}");
        let [by_git, ours] =
            [&pair.git, &pair.native].map(|d| git_ok(d, &["status", "--porcelain", "--untracked-files=all"]));
        assert_eq!(by_git, ours, "{case}: status");
    }
}

#[test]
fn an_edit_that_no_stat_shows_stops_whatever_would_replace_the_file() {
    for what in ["merge", "fast-forward", "pick", "stash", "switch"] {
        for (trust_ctime, whole_seconds) in [(true, true), (true, false), (false, true), (false, false)] {
            racy_edit(what, trust_ctime, whole_seconds, false);
        }
    }
}

#[test]
fn an_edit_of_the_same_size_made_after_the_proof_of_a_merge_is_not_written_over() {
    for what in ["merge", "fast-forward"] {
        for (trust_ctime, whole_seconds) in [(true, true), (true, false), (false, true), (false, false)] {
            racy_edit(what, trust_ctime, whole_seconds, true);
        }
    }
}
