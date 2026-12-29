//! `Git::stash` (push) without Git against Git as the oracle: two copies of one disposable repository, the same call
//! in each, and afterwards the whole Git folder and every working file compared, the stash commits included (the
//! dates are fixed, so the commit ids are equal when the shapes are). Then the stops: a failure and a death at every
//! step, and what the person wrote while the stash was made, with the check that nothing is ever lost.

#[path = "common/mod.rs"]
mod common;
#[path = "t5c_support/dump.rs"]
mod dump;
#[path = "common/git_does.rs"]
mod git_does;
#[path = "native_local_writes/support.rs"]
mod support;

use git_does::{Plain, Writes as _};
use sgd_core::{Cancel, Git, StashPushResult};
use std::path::{Path, PathBuf};
use support::*;

struct Sides {
    _sb: Sandbox,
    command: PathBuf,
    native: PathBuf,
    command_root: PathBuf,
    native_root: PathBuf,
}

fn oracle(time: i64) -> Plain {
    let mut variables = base_variables();
    variables.extend(dated(time));
    Plain::with(variables)
}

/// The oracle and the engine with fixed dates and no names (Git then says `git stash`).
fn oracle_dates_only(time: i64) -> Plain {
    let mut variables = base_variables();
    variables.push(("GIT_AUTHOR_DATE".into(), format!("{time} +0000")));
    variables.push(("GIT_COMMITTER_DATE".into(), format!("{time} +0000")));
    Plain::with(variables)
}

fn native_dates_only(time: i64) -> Git {
    let date = format!("{time} +0000");
    native_with(&[("GIT_AUTHOR_DATE", date.as_str()), ("GIT_COMMITTER_DATE", date.as_str())])
}

fn fixture(dir: &Path, identity: bool) {
    std::fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "-q", "--initial-branch=main"]);
    if identity {
        git_ok(dir, &["config", "user.name", COMMITTER.0]);
        git_ok(dir, &["config", "user.email", COMMITTER.1]);
    }
    git_ok(dir, &["config", "core.autocrlf", "false"]);
    write(dir, ".gitignore", "*.log\nign/\n");
    write(dir, "a.txt", "one\ntwo\nthree\n");
    write(dir, "b.txt", "bee\n");
    write(dir, "sub/c.txt", "see\n");
    write(dir, "sub/deep/e.txt", "ee\n");
    write(dir, "sp ace/d e.txt", "dee\n");
    git_ok(dir, &["add", "."]);
    let mut env = dated(T0);
    if !identity {
        env.retain(|(k, _)| k.ends_with("DATE"));
        env.push(("GIT_AUTHOR_NAME".into(), AUTHOR.0.into()));
        env.push(("GIT_AUTHOR_EMAIL".into(), AUTHOR.1.into()));
        env.push(("GIT_COMMITTER_NAME".into(), COMMITTER.0.into()));
        env.push(("GIT_COMMITTER_EMAIL".into(), COMMITTER.1.into()));
    }
    let out = git_try_env(dir, &env, &["commit", "-q", "-m", "first line\n\nsecond paragraph"]);
    assert!(out.ok(), "{}", out.text());
}

fn sides(name: &str, identity: bool, setup: &dyn Fn(&Path)) -> Sides {
    let sb = Sandbox::new(name);
    let (command_root, native_root) = (sb.path("command"), sb.path("native"));
    let (command, native) = (command_root.join("repo"), native_root.join("repo"));
    for dir in [&command, &native] {
        fixture(dir, identity);
        setup(dir);
    }
    Sides { _sb: sb, command, native, command_root, native_root }
}

fn same_state(side: &Sides, context: &str) {
    for name in ["a.txt", "n.txt"] {
        let bytes = |dir: &Path| std::fs::read(dir.join(name)).ok();
        assert_eq!(
            bytes(&side.native).map(|b| String::from_utf8_lossy(&b).into_owned()),
            bytes(&side.command).map(|b| String::from_utf8_lossy(&b).into_owned()),
            "{name}'s bytes differ {context}"
        );
    }
    // The cache-tree extension of the index is left out: libgit2 and Git order a folder's sub-trees in it differently,
    // and Git reads either (the status comparison below shows that the index is accepted).
    let plain = |text: String| -> String {
        text.lines().filter(|line| !line.starts_with("ext TREE")).collect::<Vec<_>>().join("\n")
    };
    let (c, n) =
        (plain(dump::dump(&side.command, &side.command_root)), plain(dump::dump(&side.native, &side.native_root)));
    if c != n {
        let (cl, nl): (Vec<&str>, Vec<&str>) = (c.lines().collect(), n.lines().collect());
        let at = cl.iter().zip(nl.iter()).position(|(a, b)| a != b).unwrap_or(cl.len().min(nl.len()));
        let from = at.saturating_sub(3);
        panic!(
            "the folders differ {context}\n--- command (from line {from})\n{}\n--- native\n{}",
            cl[from..(at + 14).min(cl.len())].join("\n"),
            nl[from..(at + 14).min(nl.len())].join("\n")
        );
    }
    let status = |dir: &Path| git_ok(dir, &["status", "--porcelain=v2", "--untracked-files=all"]);
    assert_eq!(status(&side.command), status(&side.native), "status differs {context}");
    let stash = |dir: &Path| git_try(dir, &["rev-parse", "--verify", "--quiet", "refs/stash"]).stdout;
    assert_eq!(stash(&side.command), stash(&side.native), "the stash commit differs {context}");
}

fn push_both(s: &Sides, label: &str, message: Option<&str>, untracked: bool, dates_only: bool) {
    let (command, native_git) = if dates_only {
        (oracle_dates_only(T0 + 600), native_dates_only(T0 + 600))
    } else {
        (oracle(T0 + 600), native_dated(T0 + 600))
    };
    let expected = command.stash(&location(&s.command), message, untracked, &Cancel::new());
    let actual = native_git.stash(&location(&s.native), message, untracked, &Cancel::new());
    match (expected, actual) {
        (Ok(e), Ok(a)) => assert_eq!(a, e, "{label}: the result"),
        (Err(e), Err(a)) => assert_eq!(format!("{a:#}"), format!("{e:#}"), "{label}: the refusal"),
        (e, a) => panic!("{label}: Git gave {e:?}, the built-in engine {a:?}"),
    }
    same_state(s, &format!("after the push ({label})"));
}

#[test]
fn a_detached_head_and_a_message_are_worded_as_git_words_them() {
    let s = sides("sp_detached", true, &|d| {
        git_ok(d, &["checkout", "-q", "--detach"]);
        write(d, "a.txt", "changed\n");
    });
    push_both(&s, "detached, no message", None, false, false);
    for dir in [&s.command, &s.native] {
        write(dir, "b.txt", "changed too\n");
    }
    push_both(&s, "detached, a message", Some("my message"), false, false);
}

#[test]
fn without_a_name_or_an_email_the_stash_says_git_stash() {
    // the commit of the fixture has its own names; the stash is made with dates only
    let s = sides("sp_no_identity", false, &|d| write(d, "a.txt", "changed\n"));
    push_both(&s, "no identity", None, false, true);
    for dir in [&s.command, &s.native] {
        write(dir, "b.txt", "changed too\n");
        git_ok(dir, &["config", "user.name", "Only Name"]);
    }
    push_both(&s, "a name and no email", Some("second"), false, true);
}

#[test]
fn the_names_of_the_stash_are_as_long_as_core_abbrev_asks() {
    // `auto`, the words for "not shortened", lengths, and numbers beyond an id's length
    let values = ["auto", "AUTO", "no", "false", "off", "", "4", "12", "40", "41", "100", "8k"];
    for (at, value) in values.into_iter().enumerate() {
        let s = sides(&format!("sp_abbrev_{at}"), true, &|d| {
            git_ok(d, &["config", "core.abbrev", value]);
            write(d, "a.txt", "changed\n");
            write(d, "n.txt", "new\n");
        });
        push_both(&s, &format!("core.abbrev={value:?}"), None, true, false);
        let subject = git_ok(&s.native, &["log", "-1", "--format=%s", "refs/stash"]);
        assert!(subject.starts_with("WIP on main: "), "{value:?}: {subject}");
    }
}

#[test]
fn a_core_abbrev_that_git_rejects_changes_nothing() {
    for (at, value) in ["0", "3", "true", "yes", "-1", "twelve"].into_iter().enumerate() {
        let s = sides(&format!("sp_abbrev_bad_{at}"), true, &|d| {
            write(d, "a.txt", "changed\n");
            git_ok(d, &["config", "core.abbrev", value]);
        });
        let before = dump::dump(&s.native, &s.native_root);
        let git = oracle(T0 + 600).stash(&location(&s.command), None, false, &Cancel::new());
        assert!(git.is_err(), "Git takes core.abbrev={value}: {git:?}");
        let error = native_dated(T0 + 600).stash(&location(&s.native), None, false, &Cancel::new()).unwrap_err();
        assert!(format!("{error:#}").contains("core.abbrev"), "{value}: {error:#}");
        assert_eq!(dump::dump(&s.native, &s.native_root), before, "{value}: something was changed");
    }
}

#[test]
fn folders_staged_files_and_deletions_are_saved_and_reverted_as_git_does() {
    let s = sides("sp_shapes", true, &|d| {
        // a staged new file in a new folder, a staged deletion, a deletion only in the folder, an edit, a new file
        write(d, "newdir/inner/n.txt", "n\n");
        git_ok(d, &["add", "newdir/inner/n.txt"]);
        git_ok(d, &["rm", "-q", "b.txt"]);
        std::fs::remove_file(d.join("sub/deep/e.txt")).unwrap();
        write(d, "sub/c.txt", "see more\n");
        write(d, "sp ace/d e.txt", "dee\nmore\n");
        git_ok(d, &["add", "sp ace/d e.txt"]);
        write(d, "sp ace/d e.txt", "dee\nmore\nand more\n");
        write(d, "ign/i.txt", "ignored\n");
        write(d, "u/v/w.txt", "untracked\n");
    });
    push_both(&s, "shapes with untracked", Some("shapes"), true, false);
    assert!(!s.native.join("newdir").exists(), "the folder that only the stash had is gone");
}

/// A deleted `.gitattributes` goes into the stash too: which files are still converted by it depends on their names, and a
/// new file never is. Where a converted file would lose something, the stash is refused.
#[test]
fn a_deleted_attributes_file_is_read_as_git_reads_it() {
    const EDITED: &str = "one\n$Id: 0123456789012345678901234567890123456789 $\n";
    let tracked = ["!top.txt", "a.txt", "sub/!early.txt", "sub/a.txt", "sub/deep/a.txt", "subway/a.txt", "z.txt"];
    let new = ["new.txt", "sub/!new.txt", "sub/new.txt"];
    let mut equal = 0;
    for (at, rules) in ["sub/.gitattributes", ".gitattributes"].into_iter().enumerate() {
        for (untracked, changed, added) in [
            (false, &tracked[..], &new[..0]),
            (true, &tracked, &new),
            (true, &tracked[..0], &new),
            (true, &tracked[2..3], &new),
            (true, &["a.txt", "sub/a.txt", "z.txt"], &new),
        ] {
            let s = sides(&format!("sp_rules_{at}_{untracked}_{}_{}", changed.len(), added.len()), true, &|d| {
                write(d, rules, "*.txt ident\n");
                for path in tracked {
                    write(d, path, "one\n");
                }
                git_ok(d, &["add", "."]);
                assert!(git_try_env(d, &dated(T0 + 1), &["commit", "-q", "-m", "rules"]).ok());
            });
            for dir in [&s.command, &s.native] {
                changed.iter().chain(added).for_each(|path| write(dir, path, EDITED));
                std::fs::remove_file(dir.join(rules)).unwrap();
            }
            let what = format!("{rules} gone, {changed:?} and {added:?}");
            let before = dump::dump(&s.native, &s.native_root);
            let expected = oracle(T0 + 600).stash(&location(&s.command), None, untracked, &Cancel::new());
            match native_dated(T0 + 600).stash(&location(&s.native), None, untracked, &Cancel::new()) {
                Ok(done) => {
                    assert_eq!(done, expected.unwrap(), "{what}");
                    same_state(&s, &what);
                    equal += 1;
                }
                // Git stores a file without what was in its `$Id$`, by a rule that is gone when the file is put back to HEAD
                Err(refusal) => {
                    let stored = |path: &&&str| {
                        git_ok(&s.command, &["cat-file", "blob", &format!("stash@{{0}}:{path}")]).contains("$Id$")
                    };
                    assert!(changed.iter().any(|path| stored(&path)), "{what}: {refusal:#}");
                    assert!(format!("{refusal:#}").contains("overwritten"), "{what}: {refusal:#}");
                    assert_eq!(dump::dump(&s.native, &s.native_root), before, "{what}: something was changed");
                }
            }
        }
    }
    println!("EVIDENCE|{equal} of 10 stashes are as Git's");
    assert!(equal >= 4, "{equal}");
}

#[test]
fn several_stashes_in_a_row_chain_in_the_reflog_as_git_chains_them() {
    let s = sides("sp_chain", true, &|d| write(d, "a.txt", "1\n"));
    push_both(&s, "first", None, false, false);
    for dir in [&s.command, &s.native] {
        write(dir, "a.txt", "2\n");
    }
    push_both(&s, "second", Some("two"), false, false);
    for dir in [&s.command, &s.native] {
        write(dir, "u.txt", "3\n");
    }
    push_both(&s, "third, untracked only", None, true, false);
    let n = native().stashes(&location(&s.native)).unwrap();
    let c = native().stashes(&location(&s.command)).unwrap();
    assert_eq!(n, c);
    assert_eq!(n.len(), 3);
}

#[test]
fn refusals_and_nothing_to_save_are_what_git_says() {
    // an unborn branch
    let sb = Sandbox::new("sp_unborn");
    let (c, n) = (sb.path("c/repo"), sb.path("n/repo"));
    for dir in [&c, &n] {
        std::fs::create_dir_all(dir).unwrap();
        git_ok(dir, &["init", "-q", "--initial-branch=main"]);
        write(dir, "f.txt", "x\n");
        git_ok(dir, &["add", "f.txt"]);
    }
    let expected = oracle(T0).stash(&location(&c), None, false, &Cancel::new()).unwrap_err();
    let actual = native_dated(T0).stash(&location(&n), None, false, &Cancel::new()).unwrap_err();
    assert_eq!(format!("{actual:#}"), format!("{expected:#}"));
    // nothing to save, with and without -u, and with only an ignored file
    let s = sides("sp_nothing", true, &|d| write(d, "x.log", "ignored\n"));
    for untracked in [false, true] {
        let expected = oracle(T0 + 600).stash(&location(&s.command), None, untracked, &Cancel::new()).unwrap();
        let actual = native_dated(T0 + 600).stash(&location(&s.native), None, untracked, &Cancel::new()).unwrap();
        assert_eq!(actual, StashPushResult { created: false, id: None, left: Vec::new(), with_a_git: Vec::new() });
        assert_eq!(actual, expected);
    }
    same_state(&s, "after nothing to save");
}

#[test]
fn a_hundred_and_fifty_changed_files_are_saved_and_reverted_as_git_does() {
    let s = sides("sp_many", true, &|d| {
        for i in 0..150 {
            write(d, &format!("many/d{}/f{i}.txt", i % 7), &format!("committed {i}\n"));
        }
        git_ok(d, &["add", "."]);
        git_dated_ok(d, T0 + 10, &["commit", "-q", "-m", "many"]);
        for i in 0..150 {
            write(d, &format!("many/d{}/f{i}.txt", i % 7), &format!("changed {i}\n"));
        }
        for i in 0..20 {
            write(d, &format!("fresh/d{}/g{i}.txt", i % 3), &format!("fresh {i}\n"));
        }
    });
    push_both(&s, "many files", None, true, false);
}

#[cfg(windows)]
#[test]
fn carriage_returns_are_saved_and_restored_by_the_line_ending_rules() {
    let s = sides("sp_crlf", true, &|d| {
        git_ok(d, &["config", "core.autocrlf", "true"]);
        std::fs::write(d.join("a.txt"), "one\r\ntwo\r\nthree\r\nfour\r\n").unwrap();
        git_ok(d, &["add", "a.txt"]);
        git_dated_ok(d, T0 + 10, &["commit", "-q", "-m", "crlf"]);
        std::fs::write(d.join("a.txt"), "one\r\nTWO\r\nthree\r\nfour\r\n").unwrap();
        std::fs::write(d.join("b.txt"), "bee\r\nmore\r\n").unwrap();
    });
    push_both(&s, "autocrlf", None, false, false);
}

// ------------------------------------------------------------------------------------- conversions on the way in

/// The files go into the stash through the converter of `git add` (the engine hashes them itself, on worker threads):
/// every conversion setting, with tracked changes and new files, against `git stash push`.
fn converted(label: &str, setup: &dyn Fn(&Path)) {
    for untracked in [false, true] {
        let s = sides(&format!("sp_conv_{label}_{untracked}"), true, &|d| setup(d));
        push_both(&s, &format!("{label}, untracked files {untracked}"), None, untracked, false);
    }
}

fn attributes(dir: &Path, text: &str) {
    write(dir, ".git/info/attributes", text);
}

#[test]
fn conversions_on_the_way_into_a_stash_are_gits_for_every_setting() {
    converted("autocrlf_true", &|d| {
        git_ok(d, &["config", "core.autocrlf", "true"]);
        write(d, "a.txt", "one\r\nTWO\r\nthree\r\n");
        write(d, "sub/c.txt", "see\r\nmore\nmixed\r\n");
        write(d, "n.txt", "new\r\nfile\r\n");
    });
    converted("autocrlf_input", &|d| {
        git_ok(d, &["config", "core.autocrlf", "input"]);
        write(d, "a.txt", "one\r\nTWO\r\nthree\n");
        write(d, "n.txt", "new\r\nfile\r\n");
    });
    converted("eol_crlf_attribute", &|d| {
        attributes(d, "*.txt text eol=crlf\n");
        write(d, "a.txt", "x\ny\n");
        write(d, "b.txt", "lone\rcarriage\r\n");
        write(d, "n.txt", "n\nm\n");
    });
    converted("text_auto", &|d| {
        attributes(d, "* text=auto\n");
        write(d, "a.txt", "one\r\nTWO\r\nthree\r\n");
        write(d, "n.txt", "new\r\nfile\n");
    });
    converted("ident", &|d| {
        attributes(d, "*.txt ident\n");
        write(d, "a.txt", "$Id: stale $ one\n");
        write(d, "n.txt", "$Id$ new\r\n");
    });
    converted("index_copy_has_crlf", &|d| {
        // a CRLF file already in the index stays CRLF under `text=auto`, whatever the file holds now
        write(d, "a.txt", "one\r\ntwo\r\n");
        git_ok(d, &["add", "a.txt"]);
        git_dated_ok(d, T0 + 10, &["commit", "-q", "-m", "crlf"]);
        attributes(d, "* text=auto\n");
        git_ok(d, &["config", "core.autocrlf", "input"]);
        write(d, "a.txt", "one\r\nTWO\r\nmixed\n");
    });
    converted("binary_and_no_conversion", &|d| {
        attributes(d, "*.bin -text\n");
        write(d, "a.txt", "no carriage returns here\n");
        std::fs::write(d.join("n.bin"), b"\x00\r\n\x01").unwrap();
    });
}

#[test]
fn core_safecrlf_in_a_push_is_what_git_does_with_it() {
    for mode in ["true", "warn", "false"] {
        converted(&format!("safecrlf_{mode}"), &|d| {
            git_ok(d, &["config", "core.autocrlf", "true"]);
            git_ok(d, &["config", "core.safecrlf", mode]);
            // mixed endings: converting to LF and back would not give the file again
            write(d, "a.txt", "one\r\nTWO\nthree\r\n");
            write(d, "n.txt", "new\r\nmixed\n");
        });
    }
}

/// A push cancelled while the workers store the files leaves no lock, no stash and nothing staged (it runs a few
/// times: the cancel arrives at different points, and a push that finished first is checked as a push).
#[test]
fn a_push_cancelled_while_the_files_are_stored_leaves_nothing_behind() {
    let (_sb, dir) = native_only("sp_cancel_workers", &|d| {
        for n in 0..600 {
            write(d, &format!("many/d{}/f{n:04}.txt", n % 7), &format!("first {n}\n"));
        }
        git_ok(d, &["add", "."]);
        git_dated_ok(d, T0 + 10, &["commit", "-q", "-m", "many"]);
        for n in 0..600 {
            write(d, &format!("many/d{}/f{n:04}.txt", n % 7), &format!("second {n}\n"));
        }
    });
    let mut before_index = index_bytes(&dir);
    let mut before_files = worktree_files(&dir);
    for delay in [0u64, 2, 10, 30] {
        let cancel = Cancel::new();
        let trigger = cancel.clone();
        let handle = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(delay));
            trigger.cancel();
        });
        let result = native_dated(T0 + 600).stash(&location(&dir), None, false, &cancel);
        handle.join().unwrap();
        if let Err(error) = &result {
            assert!(sgd_core::is_cancelled(error), "delay {delay}: not a cancellation: {error:#}");
            assert!(lock_files(&dir).is_empty(), "delay {delay}: lock files left: {:?}", lock_files(&dir));
            assert_eq!(index_bytes(&dir), before_index, "delay {delay}: the index changed");
            assert_eq!(worktree_files(&dir), before_files, "delay {delay}: the files changed");
            assert!(git_try(&dir, &["rev-parse", "--verify", "--quiet", "refs/stash"]).stdout.trim().is_empty());
        } else {
            // it finished before the cancel: the stash holds the second text, and the checkout is back to HEAD
            assert!(git_ok(&dir, &["status", "--porcelain"]).trim().is_empty(), "delay {delay}");
            git_dated_ok(&dir, T0 + 700, &["stash", "pop", "-q"]);
            (before_index, before_files) = (index_bytes(&dir), worktree_files(&dir));
        }
    }
}

// ------------------------------------------------------------------------------------------------- refusals

fn native_only(name: &str, setup: &dyn Fn(&Path)) -> (Sandbox, PathBuf) {
    let sb = Sandbox::new(name);
    let dir = sb.path("repo");
    fixture(&dir, true);
    setup(&dir);
    (sb, dir)
}

fn tree_of(dir: &Path) -> String {
    dump::dump(dir, dir.parent().unwrap())
}

#[cfg(windows)]
fn assert_same_tree(before: &str, after: &str, context: &str) {
    if before != after {
        let (b, a): (Vec<&str>, Vec<&str>) = (before.lines().collect(), after.lines().collect());
        let at = b.iter().zip(a.iter()).position(|(x, y)| x != y).unwrap_or(b.len().min(a.len()));
        let from = at.saturating_sub(2);
        panic!(
            "{context}\n--- before (from line {from})\n{}\n--- after\n{}",
            b[from..(at + 6).min(b.len())].join("\n"),
            a[from..(at + 6).min(a.len())].join("\n")
        );
    }
}

/// What a case does to the checkout before the stash.
type Prepare = Box<dyn Fn(&Path)>;

#[test]
fn what_cannot_be_saved_exactly_is_refused_by_name_with_nothing_changed() {
    let cases: Vec<(&str, Prepare, &str)> = vec![
        (
            "a filter",
            Box::new(|d| {
                write(d, ".gitattributes", "*.bin filter=own\n");
                git_ok(d, &["config", "filter.own.clean", "cat"]);
                git_ok(d, &["add", ".gitattributes"]);
                git_dated_ok(d, T0 + 5, &["commit", "-q", "-m", "attrs"]);
                write(d, "a.txt", "changed\n");
                write(d, "x.bin", "x\n");
            }),
            "filter",
        ),
        (
            "assume-unchanged",
            Box::new(|d| {
                git_ok(d, &["update-index", "--assume-unchanged", "b.txt"]);
                write(d, "a.txt", "changed\n");
            }),
            "assume-unchanged",
        ),
        (
            "intent to add",
            Box::new(|d| {
                write(d, "new.txt", "n\n");
                git_ok(d, &["add", "-N", "new.txt"]);
                write(d, "a.txt", "changed\n");
            }),
            "",
        ),
    ];
    for (label, setup, word) in cases {
        let (_sb, dir) = native_only("sp_refused", &*setup);
        let before = tree_of(&dir);
        let error = native_dated(T0 + 600).stash(&location(&dir), None, true, &Cancel::new()).expect_err(label);
        let text = format!("{error:#}");
        assert!(sgd_core::unsupported(&error).is_some() || text.contains("Git"), "{label}: {text}");
        assert!(text.contains(word), "{label}: {text}");
        assert_eq!(tree_of(&dir), before, "{label}: something changed");
        assert!(
            git_try(&dir, &["rev-parse", "--verify", "--quiet", "refs/stash"]).stdout.is_empty(),
            "{label}: a stash"
        );
    }
}

#[test]
fn a_held_index_lock_stops_the_push_before_anything_changes() {
    let (_sb, dir) = native_only("sp_locked", &|d| write(d, "a.txt", "changed\n"));
    std::fs::write(dir.join(".git/index.lock"), "").unwrap();
    let before = tree_of(&dir);
    let error = native_dated(T0 + 600).stash(&location(&dir), None, false, &Cancel::new()).unwrap_err();
    assert!(sgd_core::native_write::lock_held(&error).is_some(), "{error:#}");
    assert_eq!(tree_of(&dir), before);
    assert_eq!(read(&dir, "a.txt"), "changed\n");
}

// ------------------------------------------------------------------------------------------------- stops

/// Every content the person had, as (path, bytes): tracked changes and untracked files.
fn people_content() -> Vec<(&'static str, &'static str)> {
    vec![
        ("a.txt", "changed a\n"),
        ("sub/c.txt", "changed c\n"),
        ("mine/new.txt", "untracked mine\n"),
        ("added.txt", "staged new\n"),
    ]
}

fn mine(dir: &Path) {
    for (path, text) in people_content() {
        write(dir, path, text);
    }
    git_ok(dir, &["add", "added.txt"]);
}

/// Every stash commit's trees hold the content of `path`.
fn stashed_content(dir: &Path, path: &str) -> Vec<String> {
    let mut found = Vec::new();
    let list = git_try(dir, &["stash", "list", "--format=%H"]).stdout;
    for id in list.lines() {
        for spec in [format!("{id}:{path}"), format!("{id}^3:{path}")] {
            let out = git_try(dir, &["cat-file", "-p", &spec]);
            if out.ok() {
                found.push(out.stdout.replace("\r\n", "\n"));
            }
        }
    }
    found
}

/// Whatever happened, each thing the person wrote is on the disk, or in a stash that is on the list.
fn nothing_lost(dir: &Path, step: &str, how: &str) {
    for (path, text) in people_content() {
        let on_disk = std::fs::read_to_string(dir.join(path)).map(|t| t.replace("\r\n", "\n"));
        if on_disk.as_deref().ok() == Some(text) {
            continue;
        }
        assert!(
            stashed_content(dir, path).iter().any(|c| c == text),
            "{how} at {step}: {path} is neither on the disk nor in a stash (disk: {on_disk:?})"
        );
    }
}

const STEPS: [&str; 8] = [
    "stash:proved",
    "stash:objects",
    "stash:ref",
    "stash:files",
    "worktree:removals",
    "worktree:writes",
    "stash:index",
    "never",
];

fn stop_at(step: &str, died: bool) {
    let how = if died { "death" } else { "failure" };
    let (_sb, dir) = native_only(&format!("sp_stop_{how}_{}", step.replace(':', "_")), &|d| mine(d));
    let name = step.to_string();
    sgd_core::native_write::set_failpoint(Some(Box::new(move |at| if at == name { Some(died) } else { None })));
    let git = native_dated(T0 + 600);
    let location = location(&dir);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        git.stash(&location, Some("stop"), true, &Cancel::new())
    }));
    sgd_core::native_write::set_failpoint(None);
    match (&result, step) {
        (Ok(Ok(_)), "never") => {}
        (Ok(Err(_)), s) if !died && s != "never" => {}
        (Err(_), s) if died && s != "never" => {}
        _ => panic!("{how} at {step}: {:?}", result.map(|r| r.map_err(|e| format!("{e:#}")))),
    }
    nothing_lost(&dir, step, how);
    // the index and the files are either the person's or HEAD's, never a mixture that hides content
    // a second push finishes, or is refused because the first stash holds everything: then it does, once
    let git = native_dated(T0 + 700);
    if let Err(error) = git.stash(&location, Some("again"), true, &Cancel::new()) {
        assert!(error.to_string().contains("“On main: stop” (the newest one) already holds everything"), "{error:#}");
        git_ok(&dir, &["reset", "-q", "--hard"]);
        git_ok(&dir, &["clean", "-qfd"]);
        let entry = git.stashes(&location).unwrap().remove(0);
        git.apply_stash(&location, &entry, true, &Cancel::new()).unwrap();
        for (path, text) in people_content() {
            assert_eq!(read(&dir, path), text, "{how} at {step}: {path} after the first stash came back");
        }
        assert_eq!(git_ok(&dir, &["stash", "list"]), "", "{how} at {step}");
        assert!(git.stash(&location, Some("again"), true, &Cancel::new()).unwrap().created, "{how} at {step}");
    }
    nothing_lost(&dir, step, &format!("{how} (after a second push)"));
    let status = git_ok(&dir, &["status", "--porcelain"]);
    assert!(status.trim().is_empty(), "{how} at {step}: the checkout is not clean after the second push: {status}");
}

#[test]
fn a_push_that_fails_at_any_step_loses_nothing_and_can_be_finished() {
    for step in STEPS {
        stop_at(step, false);
    }
}

#[test]
fn a_push_that_dies_at_any_step_loses_nothing_and_can_be_finished() {
    for step in STEPS {
        stop_at(step, true);
    }
}

/// The files that the last stop left in the Git folder (of a stash that did not fit, or a merge made to one commit) go when
/// a stash is recorded and the files are HEAD's again. As with Git they stay where no stash is made: they may belong to a
/// conflict that is still open. They stay too when the push stops on the way, and the next action takes them away.
#[test]
fn what_a_stop_left_goes_with_the_stash_and_stays_without_one() {
    const LEFT: [&str; 6] = ["AUTO_MERGE", "MERGE_LABELS", "MERGE_MODE", "MERGE_MSG", "MERGE_RR", "SQUASH_MSG"];
    let left = |dir: &Path| {
        let folder = git_dir(dir);
        LEFT.into_iter().filter(|name| folder.join(name).exists()).collect::<Vec<_>>()
    };
    let leave = |dir: &Path| {
        let tree = git_ok(dir, &["rev-parse", "HEAD^{tree}"]);
        for name in LEFT {
            write(&git_dir(dir), name, if name == "AUTO_MERGE" { &tree } else { "of the last stop\n" });
        }
    };
    let push = |dir: &Path, untracked: bool, cancel: &Cancel| {
        native_dated(T0 + 600).stash(&location(dir), None, untracked, cancel)
    };
    let refusing =
        "#!/bin/sh\nif [ \"$1\" = prepared ] && grep -q ' refs/stash$'; then exit 1; fi\ncat > /dev/null\nexit 0\n";
    // whether a stash is made: Git's half says so first
    type Case<'a> = (&'a str, &'a dyn Fn(&Path), bool, bool);
    let cases: [Case<'_>; 6] = [
        ("changes", &mine, false, true),
        ("changes and new files", &mine, true, true),
        ("a new file only", &|d| write(d, "new.txt", "new\n"), false, false),
        ("nothing", &|_| {}, false, false),
        (
            "a conflict of the last stash is open",
            &|d| {
                write(d, "a.txt", "one\nstashed\nthree\n");
                git_dated_ok(d, T0 + 10, &["stash", "-q"]);
                write(d, "a.txt", "one\nmine\nthree\n");
                git_dated_ok(d, T0 + 20, &["commit", "-q", "-am", "mine"]);
                assert_eq!(git_try(d, &["stash", "pop", "-q"]).code, 1);
            },
            false,
            false,
        ),
        (
            "a hook says no",
            &|d| {
                mine(d);
                common::write_hook(git_dir(d).join("hooks/reference-transaction"), refusing).unwrap();
            },
            false,
            false,
        ),
    ];
    let mut wrong = Vec::new();
    for (what, prepare, untracked, made) in cases {
        let sides = sides("sp_left", true, &|d| {
            prepare(d);
            leave(d);
        });
        let mut git = common::newer_command().unwrap_or_else(common::command);
        git.current_dir(&sides.command).args(["stash", "push", "-q"]).args(untracked.then_some("-u"));
        let by_git = git.output().unwrap();
        let mut theirs = left(&sides.command);
        // (Git 2.56.1 does not know the file)
        theirs.retain(|name| *name != "MERGE_LABELS" || !made || common::newer_command().is_some());
        let result = push(&sides.native, untracked, &Cancel::new());
        let newest = |d: &Path| git_try(d, &["log", "-1", "--format=%s", "refs/stash"]).stdout;
        let is_new = |d: &Path| {
            newest(d).trim() == format!("WIP on main: {}", git_ok(d, &["log", "-1", "--format=%h %s"]).trim())
        };
        assert_eq!((is_new(&sides.command), is_new(&sides.native)), (made, made), "{what}: {by_git:?}, {result:?}");
        let expected: Vec<&str> = if made { Vec::new() } else { LEFT.to_vec() };
        if theirs != expected || left(&sides.native) != expected {
            wrong.push(format!("{what}: Git leaves {theirs:?}, the app {:?} ({result:?})", left(&sides.native)));
        }
    }
    // stopped at each step, by a failure and by a death
    let stop = |dir: &Path, step: &'static str, died: bool| {
        sgd_core::native_write::set_failpoint(Some(Box::new(move |at| (at == step).then_some(died))));
        let stopped = std::panic::catch_unwind(|| push(dir, true, &Cancel::new()));
        sgd_core::native_write::set_failpoint(None);
        assert!(!matches!(stopped, Ok(Ok(_))), "{step}: it did not stop");
    };
    let steps = STEPS.into_iter().filter(|step| *step != "never").flat_map(|step| [(step, false), (step, true)]);
    for (step, died) in steps.chain([("stash:left-files", true)]) {
        let (_sb, dir) = native_only("sp_left_stop", &|d| {
            mine(d);
            leave(d);
        });
        stop(&dir, step, died);
        if left(&dir) != LEFT {
            wrong.push(format!("stopped at {step}, died {died}: only {:?} stayed", left(&dir)));
        }
    }
    // the stash is there and the files are HEAD's, but the process died before it took them away: the next action does
    type Next = fn(&Path) -> anyhow::Result<()>;
    let next: [(&str, Next); 3] = [
        ("commit", |d| {
            write(d, "a.txt", "next\n");
            git_ok(d, &["add", "a.txt"]);
            native_dated(T0 + 700).commit(&location(d), "next", None, None, &Cancel::new())
        }),
        ("switch", |d| native_dated(T0 + 700).switch(&location(d), "aside", None, &Cancel::new())),
        ("stash", |d| {
            write(d, "a.txt", "next\n");
            native_dated(T0 + 700).stash(&location(d), None, false, &Cancel::new()).map(drop)
        }),
    ];
    for (what, act) in next {
        let (_sb, dir) = native_only("sp_left_next", &|d| {
            git_ok(d, &["branch", "-q", "aside"]);
            mine(d);
            leave(d);
        });
        stop(&dir, "stash:left-files", true);
        assert_eq!((git_ok(&dir, &["status", "--porcelain"]), left(&dir)), (String::new(), LEFT.to_vec()), "{what}");
        act(&dir).unwrap_or_else(|error| panic!("{what}: {error:#}"));
        if !left(&dir).is_empty() {
            wrong.push(format!("a {what} after a death leaves {:?}", left(&dir)));
        }
    }
    let (_sb, dir) = native_only("sp_left_cancel", &|d| {
        mine(d);
        leave(d);
    });
    let cancel = Cancel::new();
    cancel.cancel();
    assert!(push(&dir, true, &cancel).is_err());
    if left(&dir) != LEFT {
        wrong.push(format!("cancelled: only {:?} stayed", left(&dir)));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A file the person writes after the proof and before the files change is not overwritten, and the stash entry that
/// was made is taken back when no file had changed.
#[test]
fn a_file_changed_while_the_stash_is_made_is_never_overwritten() {
    let (_sb, dir) = native_only("sp_race", &|d| mine(d));
    let root = dir.clone();
    sgd_core::native_write::set_failpoint(Some(Box::new(move |at| {
        if at == "stash:files" {
            write(&root, "a.txt", "changed after the proof\n");
        }
        None
    })));
    let result = native_dated(T0 + 600).stash(&location(&dir), None, true, &Cancel::new());
    sgd_core::native_write::set_failpoint(None);
    let on_disk = read(&dir, "a.txt");
    assert!(result.is_err(), "{result:?}; a.txt holds {on_disk:?}");
    assert_eq!(on_disk, "changed after the proof\n");
    // the other files: either still the person's (nothing changed) or reverted with a stash that holds them
    nothing_lost(&dir, "stash:files", "a late edit");
    assert!(
        git_try(&dir, &["stash", "list"]).stdout.trim().is_empty()
            || stashed_content(&dir, "sub/c.txt").iter().any(|c| c == "changed c\n"),
        "a stash is on the list that does not hold the person's files"
    );
}

#[cfg(windows)]
#[test]
fn a_file_held_open_by_another_program_stops_the_push_before_anything_changes() {
    use std::os::windows::fs::OpenOptionsExt;
    let (_sb, dir) = native_only("sp_held", &|d| mine(d));
    let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(dir.join("a.txt")).unwrap();
    let before = tree_of(&dir);
    let result = native_dated(T0 + 600).stash(&location(&dir), None, true, &Cancel::new());
    // looked at while the file is still held (the comparison cannot read it, on both sides)
    let after = tree_of(&dir);
    drop(held);
    assert!(result.is_err(), "{result:?}");
    nothing_lost(&dir, "held", "a held file");
    assert_same_tree(&before, &after, "something changed although the push was refused");
    assert!(native_dated(T0 + 700).stash(&location(&dir), None, true, &Cancel::new()).is_ok());
}

/// Applying a stash keeps it on the list and pop drops it, both in process: no Git program is started. (What the
/// result must equal, and the refusals, are in `native_stash_conflict_parity`.)
#[test]
fn applying_and_popping_a_stash_is_done_in_process() {
    let (_sb, dir) = native_only("sp_apply_done", &|d| write(d, "a.txt", "changed\n"));
    let git = native_dated(T0 + 600);
    assert!(git.stash(&location(&dir), None, false, &Cancel::new()).unwrap().created);
    let entry = git.stashes(&location(&dir)).unwrap().remove(0);
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "one\ntwo\nthree\n", "the push put the file back");
    git.apply_stash(&location(&dir), &entry, false, &Cancel::new()).unwrap();
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "changed\n");
    assert_eq!(git.stashes(&location(&dir)).unwrap().len(), 1, "an apply keeps the stash");
    // put the file back, then pop
    write(&dir, "a.txt", "one\ntwo\nthree\n");
    let entry = git.stashes(&location(&dir)).unwrap().remove(0);
    git.apply_stash(&location(&dir), &entry, true, &Cancel::new()).unwrap();
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "changed\n");
    assert!(git.stashes(&location(&dir)).unwrap().is_empty(), "a pop drops the stash");
    assert!(git.cli_attempts().is_empty(), "{:?}", git.cli_attempts());
}

#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}

#[test]
fn where_capitals_do_not_count() {
    common::these_on_both_disks_that_ignore_capitals(&["with_ignorecase_"]);
}

/// `h` as nothing, a file, or a folder with the file `h/x` in it.
fn put_h(dir: &Path, kind: &str, text: &str) {
    let place = dir.join("h");
    if place.is_dir() {
        std::fs::remove_dir_all(&place).unwrap();
    } else if place.exists() {
        std::fs::remove_file(&place).unwrap();
    }
    match kind {
        "file" => write(dir, "h", &format!("{text}\n")),
        "folder" => write(dir, "h/x", &format!("{text}\n")),
        _ => {}
    }
}

/// A copy of a repository and its working folder.
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// What is on the disk at `h`.
fn h_of(dir: &Path) -> String {
    let read = |path: &str| std::fs::read_to_string(dir.join(path)).ok();
    format!("{:?} {:?}", read("h"), read("h/x"))
}

/// A file and a folder of one name, in HEAD, in the index and on the disk, every way they can swap. Where Git refuses,
/// ours refuses in its words with nothing changed; where Git makes a stash, ours has the same index and untracked
/// files, and no stash holds a file where its other half needs a folder: Git makes those, and cannot put them back.
#[test]
fn a_file_and_a_folder_of_one_name_never_make_a_stash_that_cannot_be_put_back() {
    let (mut refused, mut made, mut better, mut both_halves, mut left) = (0, 0, 0, 0, 0);
    for head in ["none", "file", "folder"] {
        for index in ["none", "file", "folder"] {
            for disk in ["none", "file", "folder"] {
                for untracked in [false, true] {
                    let label = format!("HEAD {head}, index {index}, disk {disk}, untracked {untracked}");
                    let s = sides("stash-swap", true, &|dir| {
                        put_h(dir, head, "head");
                        git_ok(dir, &["add", "-A"]);
                        let out = git_try_env(dir, &dated(T0), &["commit", "-q", "--allow-empty", "-m", "h"]);
                        assert!(out.ok(), "{}", out.text());
                        put_h(dir, index, "index");
                        git_ok(dir, &["add", "-A"]);
                        put_h(dir, disk, "disk");
                    });
                    let state = |dir: &Path| {
                        let text = |args: &[&str]| git_try_env(dir, &[], args).text();
                        (text(&["ls-files", "-s"]), text(&["status", "--porcelain", "-uall"]), h_of(dir))
                    };
                    let before = state(&s.native);
                    let theirs = oracle(T0 + 600).stash(&location(&s.command), None, untracked, &Cancel::new());
                    let ours = native_dated(T0 + 600).stash(&location(&s.native), None, untracked, &Cancel::new());
                    match (theirs, ours) {
                        (Err(theirs), Err(ours)) => {
                            assert_eq!(ours.to_string(), theirs.to_string(), "{label}");
                            assert_eq!(state(&s.native), before, "{label}: something was changed");
                            refused += 1;
                        }
                        // (Git deletes the untracked files there; ours stops: a known difference)
                        (Ok(_), Err(error)) => {
                            assert!(!untracked, "{label}: {error:#}");
                            assert_eq!(state(&s.native), before, "{label}: something was changed");
                        }
                        (Err(theirs), Ok(_)) => panic!("{label}: Git refuses ({theirs}) and ours made a stash"),
                        (Ok(theirs), Ok(ours)) => {
                            assert_eq!(ours.created, theirs.created, "{label}");
                            if !ours.created {
                                continue;
                            }
                            made += 1;
                            let list = |dir: &Path, part: &str| {
                                git_try_env(dir, &[], &["ls-tree", "-r", &format!("refs/stash{part}")]).text()
                            };
                            for part in ["^2", "^3"] {
                                let (theirs, ours) = (list(&s.command, part), list(&s.native, part));
                                assert_eq!(ours, theirs, "{label}: refs/stash{part}");
                            }
                            // the same path in both halves (`git rm --cached`) is Git's shape, and is kept: Git cannot
                            // put that one back, ours can
                            let same_path = untracked && index == "none" && head != "none" && head == disk;
                            if list(&s.command, "") != list(&s.native, "") {
                                better += 1;
                                assert!(disk != "none" && untracked, "{label}: the working files differ from Git's");
                            }
                            if !untracked {
                                // (an untracked file or folder that stays on the disk is in the way of a pop, as with Git)
                                continue;
                            }
                            // ours can put it back, and also the one Git made
                            for (maker, made) in [("ours", &s.native), ("Git", &s.command)] {
                                let copy = s.native.with_file_name("copy");
                                let _ = std::fs::remove_dir_all(&copy);
                                copy_tree(made, &copy);
                                let was = state(&copy);
                                let still_there = disk != "none" && head != disk && was.2 == before.2;
                                let git = native_dated(T0 + 600);
                                let entry = git.stashes(&location(&copy)).unwrap().remove(0);
                                let popped = git.apply_stash(&location(&copy), &entry, true, &Cancel::new());
                                if maker == "Git" && still_there {
                                    // (Git's push left the untracked file where it was, in the way of any pop)
                                    assert!(popped.is_err() && state(&copy) == was, "{label}: {popped:?}");
                                    left += 1;
                                    continue;
                                }
                                assert!(popped.as_ref().is_ok_and(|done| done.dropped), "{label}, {maker}: {popped:?}");
                                if disk != "none" {
                                    assert_eq!(state(&copy), before, "{label}: after our pop of the stash of {maker}");
                                }
                            }
                            if same_path {
                                both_halves += 1;
                                let out = git_try_env(&s.native, &dated(T0 + 600), &["stash", "pop", "--index"]);
                                assert!(!out.ok(), "{label}: Git can do it now, so ours need not differ");
                                continue;
                            }
                            // Git itself can put ours back (a file gone from the disk comes back as it was staged)
                            let out = git_try_env(&s.native, &dated(T0 + 600), &["stash", "pop", "--index"]);
                            assert!(out.ok(), "{label}: {}", out.text());
                            if disk != "none" {
                                assert_eq!(state(&s.native), before, "{label}: after Git's pop");
                            }
                        }
                    }
                }
            }
        }
    }
    println!("{refused} refused, {made} made, {better} of them left out what Git could not put back");
    assert!(refused >= 4 && made >= 20 && better >= 3, "{refused} refused, {made} made, {better} better");
    assert_eq!((both_halves, left), (2, 1));
}

/// A stash that Git makes of a file it was told to forget (`git rm --cached`), or of a file where HEAD has a folder, over
/// what has happened since: it comes back whole, or nothing is changed.
#[test]
fn an_untracked_file_at_the_place_of_a_tracked_one_comes_back_or_changes_nothing() {
    let forget = |dir: &Path| {
        git_ok(dir, &["rm", "-q", "--cached", "h"]);
        write(dir, "h", "mine\n");
    };
    let replace = |dir: &Path| {
        std::fs::remove_dir_all(dir.join("h")).unwrap();
        write(dir, "h", "mine\n");
    };
    let commit = |dir: &Path| {
        git_ok(dir, &["add", "-A"]);
        git_dated_ok(dir, T0 + 700, &["commit", "-q", "-m", "since"]);
    };
    // the case, HEAD's `h`, what has happened since the stash, and `git status` after the pop (none: refused)
    type Since<'a> = &'a dyn Fn(&Path);
    let cases: &[(&str, &str, Since, Option<&str>)] = &[
        ("nothing", "file", &|_| (), Some("D  h\n?? h\n")),
        ("gone from the disk", "file", &|d| std::fs::remove_file(d.join("h")).unwrap(), Some("D  h\n?? h\n")),
        ("written again with the same content", "file", &|d| write(d, "h", "head\n"), Some("D  h\n?? h\n")),
        ("edited", "file", &|d| write(d, "h", "since\n"), None),
        ("edited, of the same length", "file", &|d| write(d, "h", "HEAD\n"), None),
        (
            "staged differently",
            "file",
            &|d| {
                write(d, "h", "since\n");
                git_ok(d, &["add", "h"]);
            },
            None,
        ),
        (
            "deleted in HEAD",
            "file",
            &|d| {
                std::fs::remove_file(d.join("h")).unwrap();
                commit(d);
            },
            Some("?? h\n"),
        ),
        (
            "deleted in HEAD, and another there",
            "file",
            &|d| {
                git_ok(d, &["rm", "-q", "--cached", "h"]);
                git_dated_ok(d, T0 + 700, &["commit", "-q", "-m", "since"]);
                write(d, "h", "since\n");
            },
            None,
        ),
        (
            "changed in HEAD",
            "file",
            &|d| {
                write(d, "h", "since\n");
                commit(d);
            },
            None,
        ),
        ("nothing", "folder", &|_| (), Some(" D h/x\n?? h\n")),
        ("a file of the folder is edited", "folder", &|d| write(d, "h/x", "since\n"), None),
        ("an untracked file in the folder", "folder", &|d| write(d, "h/new", "since\n"), None),
        (
            "another tracked file in the folder",
            "folder",
            &|d| {
                write(d, "h/new", "since\n");
                commit(d);
            },
            None,
        ),
    ];
    let mut wrong = Vec::new();
    for (what, head, since, expected) in cases {
        let s = sides("stash-place", true, &|dir| {
            put_h(dir, head, "head");
            git_ok(dir, &["add", "-A"]);
            git_dated_ok(dir, T0, &["commit", "-q", "-m", "h"]);
            if *head == "file" {
                forget(dir)
            } else {
                replace(dir)
            }
            git_dated_ok(dir, T0 + 600, &["stash", "push", "-q", "-u"]);
            since(dir);
        });
        // Git puts back only the file over a folder that is as it was. The other stashes it keeps, and leaves the files as
        // they are, or with a part of the stash, a conflict, or files of the folder deleted
        let by_git = git_try_env(&s.command, &dated(T0 + 800), &["stash", "pop", "--index"]);
        assert_eq!(by_git.ok(), (*head, *what) == ("folder", "nothing"), "{head}, {what}: {}", by_git.text());
        let d = &s.native;
        let state = || (git_ok(d, &["ls-files", "-s"]), git_ok(d, &["status", "--porcelain", "-uall"]), h_of(d));
        let before = state();
        let git = native_dated(T0 + 800);
        let entry = git.stashes(&location(d)).unwrap().remove(0);
        let done = git.apply_stash(&location(d), &entry, true, &Cancel::new());
        let (now, kept) = (state(), git.stashes(&location(d)).unwrap().len());
        let right = match expected {
            Some(status) => {
                done.as_ref().is_ok_and(|done| done.dropped && !done.has_conflicts())
                    && now.1 == *status
                    && kept == 0
                    && read(d, "h") == "mine\n"
            }
            None => done.is_err() && now == before && kept == 1,
        };
        if !right {
            wrong.push(format!("{head}, {what}: {done:?}\n  before {before:?}\n  now {now:?}"));
        }
    }
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// What has happened on the branch between a stash and its return.
type Later = fn(&Path);

fn commit_since(dir: &Path) {
    git_ok(dir, &["add", "-A"]);
    git_dated_ok(dir, T0 + 700, &["commit", "-q", "-m", "since"]);
}

/// `a.txt`, whose edit is in the stash, has another name on the branch, so that the edit comes to that name.
fn moved(dir: &Path, to: &str) {
    if let Some((folder, _)) = to.rsplit_once('/') {
        std::fs::create_dir_all(dir.join(folder)).unwrap();
    }
    git_ok(dir, &["mv", "a.txt", to]);
    commit_since(dir);
}

fn edited(dir: &Path, name: &str) {
    write(dir, name, &lines("the branch's"));
    commit_since(dir);
}

fn added(dir: &Path, name: &str) {
    write(dir, name, "the branch's\n");
    commit_since(dir);
}

/// Takes a tracked file and the folder that it leaves empty off the disk.
fn off_the_disk(dir: &Path, name: &str) {
    std::fs::remove_file(dir.join(name)).unwrap();
    if let Some((folder, _)) = name.rsplit_once('/') {
        std::fs::remove_dir(dir.join(folder)).unwrap();
    }
}

fn only_a_txt_is_inside(dir: &Path) {
    git_ok(dir, &["sparse-checkout", "set", "--no-cone", "/a.txt"]);
}

/// Nine lines and `last`: long enough that an edited copy under another name is known for the same file.
fn lines(last: &str) -> String {
    (1..10).map(|n| format!("line {n}\n")).chain([format!("{last}\n")]).collect()
}

/// Two copies of a repository with a stash of the edit of `a.txt` and of the untracked files `new`.
fn stashed_with(new: &[&str], ignorecase: bool, later: Later) -> Sides {
    stashed_over(&[], new, ignorecase, later)
}

/// The same, where the untracked files are in the place of the tracked files `old`.
fn stashed_over(old: &[&str], new: &[&str], ignorecase: bool, later: Later) -> Sides {
    sides("stash-one-name", true, &|dir| {
        git_ok(dir, &["config", "core.ignorecase", if ignorecase { "true" } else { "false" }]);
        for name in old.iter().chain(&["a.txt"]) {
            write(dir, name, &lines("last"));
        }
        git_ok(dir, &["add", "-A"]);
        git_dated_ok(dir, T0 + 500, &["commit", "-q", "-m", "before"]);
        old.iter().for_each(|name| off_the_disk(dir, name));
        write(dir, "a.txt", &lines("the stash's"));
        for name in new {
            write(dir, name, "untracked\n");
        }
        git_dated_ok(dir, T0 + 600, &["stash", "push", "-q", "-u"]);
        later(dir);
    })
}

/// What the person sees of a checkout: the files, the status and how many stashes there are.
fn seen(dir: &Path) -> String {
    let stashes = git_ok(dir, &["stash", "list"]).lines().count();
    let marks = git_ok(dir, &["ls-files", "-v"]);
    format!("{marks}{}{}{stashes} stashes", git_ok(dir, &["status", "--porcelain", "-uall"]), worktree_files(dir))
}

/// A known difference from Git: where the branch has a file at the name that an untracked file of the stash needs for a
/// folder, or the other way round, nothing is written, and both names are said. Git writes its half of the files and stops then,
/// with the stash kept.
#[test]
fn an_untracked_file_whose_name_the_branch_uses_in_another_way_is_refused_before_the_first_write() {
    // what is stashed as untracked, what has happened since, the two names, and the status that Git leaves
    type Row<'a> = (&'a str, &'a [&'a str], Later, [&'a str; 2], &'a str);
    let rows: &[Row] = &[
        ("a moved file", &["f/x"], |d| moved(d, "f"), ["f/x", "f"], " M f\n"),
        ("and a file besides", &["f/x", "z"], |d| moved(d, "f"), ["f/x", "f"], " M f\n"),
        ("the moved file is gone", &["f/x"], |d| (moved(d, "f"), off_the_disk(d, "f")).1, ["f/x", "f"], " M f\n"),
        ("deeper", &["sub/f/x/y"], |d| moved(d, "sub/f"), ["sub/f/x/y", "sub/f"], " M sub/f\n"),
        ("a file moved into the folder", &["f"], |d| moved(d, "f/x"), ["f", "f/x"], " M f/x\n"),
        (
            "a file moved into the folder is gone",
            &["f"],
            |d| (moved(d, "f/x"), off_the_disk(d, "f/x")).1,
            ["f", "f/x"],
            " M f/x\n",
        ),
        ("a new file", &["f/x"], |d| added(d, "f"), ["f/x", "f"], " M a.txt\n"),
        ("a new file in the folder", &["f"], |d| added(d, "f/x"), ["f", "f/x"], " M a.txt\n"),
        (
            "a moved file in conflict",
            &["f/x"],
            |d| {
                write(d, "a.txt", &lines("the branch's"));
                moved(d, "f");
            },
            ["f/x", "f"],
            "UU f\n",
        ),
        ("outside a sparse checkout", &["f/x"], |d| (moved(d, "f"), only_a_txt_is_inside(d)).1, ["f/x", "f"], " M f\n"),
        (
            "outside a sparse checkout, a file moved into the folder",
            &["f"],
            |d| (moved(d, "f/x"), only_a_txt_is_inside(d)).1,
            ["f", "f/x"],
            " M f/x\n",
        ),
        (
            "outside a sparse checkout, and in conflict",
            &["f"],
            |d| {
                write(d, "a.txt", &lines("the branch's"));
                moved(d, "f/x");
                only_a_txt_is_inside(d);
            },
            ["f", "f/x"],
            "UU f/x\n",
        ),
        #[cfg(unix)]
        (
            "a new link",
            &["f/x"],
            |d| {
                std::os::unix::fs::symlink("sub", d.join("f")).unwrap();
                commit_since(d);
            },
            ["f/x", "f"],
            " M a.txt\n",
        ),
    ];
    for (what, new, later, [untracked, path], by_git) in rows {
        for drop in [false, true] {
            let s = stashed_with(new, false, *later);
            let how = if drop { "pop" } else { "apply" };
            let git = git_try_env(&s.command, &dated(T0 + 800), &["stash", how, "--index"]);
            assert!(!git.ok() && git.text().contains("could not restore untracked files"), "{what}: {}", git.text());
            assert_eq!(git_ok(&s.command, &["status", "--porcelain", "-uall"]), *by_git, "{what}: Git's status");
            assert_eq!(git_ok(&s.command, &["stash", "list"]).lines().count(), 1, "{what}: Git's list");
            refused_with_both_names(what, &s.native, untracked, path, drop);
        }
    }
    // the stash has an untracked file in the place of a tracked one that the branch has changed since. Where the tracked one is
    // not on the disk, Git finds room for the untracked one: the file `f` shows as deleted then, and `f/x` is in conflict
    type Over<'a> = (&'a str, [&'a str; 2], Later, &'a str);
    let rows: [Over; 5] = [
        ("a changed file of the folder", ["f", "f/x"], |d| edited(d, "f/x"), "M  a.txt\nUD f/x\n"),
        (
            "a changed file of the folder, gone",
            ["f", "f/x"],
            |d| (edited(d, "f/x"), off_the_disk(d, "f/x")).1,
            "M  a.txt\nUD f/x\n?? f\n",
        ),
        (
            "a changed file of the folder, outside",
            ["f", "f/x"],
            |d| (edited(d, "f/x"), only_a_txt_is_inside(d)).1,
            "M  a.txt\nUD f/x\n",
        ),
        ("a changed file", ["f/x", "f"], |d| edited(d, "f"), " M a.txt\n"),
        (
            "a changed file, outside",
            ["f/x", "f"],
            |d| (edited(d, "f"), only_a_txt_is_inside(d)).1,
            " M a.txt\n D f\n?? f/x\n",
        ),
    ];
    for (what, [untracked, path], later, by_git) in rows {
        for drop in [false, true] {
            let s = stashed_over(&[path], &[untracked], false, later);
            let how = if drop { "pop" } else { "apply" };
            let git = git_try_env(&s.command, &dated(T0 + 800), &["stash", how, "--index"]);
            let (is_there, is_done) = (by_git.contains(&format!("?? {untracked}\n")), by_git.contains(" D f\n"));
            let stopped = git.text().contains("could not restore untracked files");
            assert_eq!((stopped, git.ok()), (!is_there, is_done), "{what}: {}", git.text());
            assert_eq!(git_ok(&s.command, &["status", "--porcelain", "-uall"]), by_git, "{what}: Git's status");
            let left = usize::from(!(drop && is_done));
            assert_eq!(git_ok(&s.command, &["stash", "list"]).lines().count(), left, "{what}: Git's list");
            if is_there && !is_done {
                let ours = native_dated(T0 + 800);
                let entry = ours.stashes(&location(&s.native)).unwrap().remove(0);
                let done = ours.apply_stash(&location(&s.native), &entry, drop, &Cancel::new()).expect(what);
                assert!(!done.dropped && done.conflicts == [path], "{what}: {done:?}");
                assert_eq!(seen(&s.native), seen(&s.command), "{what}, {how}");
            } else {
                refused_with_both_names(what, &s.native, untracked, path, drop);
            }
        }
    }
}

/// The apply of the newest stash names both and changes nothing.
fn refused_with_both_names(what: &str, d: &Path, untracked: &str, path: &str, drop: bool) {
    let error = refused_with_nothing_changed(what, d, drop);
    let named = error.contains(&format!("the untracked file '{untracked}' of the stash needs"))
        && error.contains(&format!("'{path}'. Nothing was changed. "));
    assert!(named && !error.contains("capitals"), "{what}: {error}");
}

/// What the apply of the newest stash says. It changes nothing.
fn refused_with_nothing_changed(what: &str, d: &Path, drop: bool) -> String {
    let root = d.parent().unwrap();
    let git = native_dated(T0 + 800);
    let entry = git.stashes(&location(d)).unwrap().remove(0);
    let before = (dump::dump(d, root), seen(d));
    let error = git.apply_stash(&location(d), &entry, drop, &Cancel::new()).expect_err(what).to_string();
    assert_eq!((dump::dump(d, root), seen(d)), before, "{what}: something was changed");
    error
}

/// With `core.ignorecase` both ways of writing are one name. (Git writes both files where the disk can hold them.)
#[test]
fn with_ignorecase_a_name_in_other_capitals_is_the_same_name_for_a_stash() {
    let rows: [(&str, &str, Later, &str); 6] = [
        ("a new file", "f/x", |d| added(d, "F"), "F"),
        ("a new file in the folder", "f", |d| added(d, "F/x"), "F/x"),
        ("a moved file", "f/x", |d| moved(d, "F"), "F"),
        ("a file moved into the folder", "f", |d| moved(d, "F/x"), "F/x"),
        ("a new file, deeper", "new/é/x", |d| added(d, "NEW/É"), "NEW/É"),
        ("a new file in the folder, deeper", "new/é", |d| added(d, "NEW/É/x/y"), "NEW/É/x/y"),
    ];
    for (what, untracked, later, path) in rows {
        for drop in [false, true] {
            let s = stashed_with(&[untracked], true, later);
            // (Git takes only A to Z for the same letters. A disk that has one name for `é` and `É` shows the branch's folder
            // where the file belongs, and it counts as one that nobody tracks)
            if untracked == "new/é" && s.native.join(untracked).exists() {
                let error = refused_with_nothing_changed(what, &s.native, drop);
                assert!(error.contains("new/é already exists, no checkout"), "{what}: {error}");
            } else {
                refused_with_both_names(what, &s.native, untracked, path, drop);
            }
        }
    }
}

/// What is not on the disk is not in the way: the stash comes back as with Git.
#[test]
fn a_name_that_nothing_on_the_disk_has_is_free_for_a_stash() {
    let capitals = || {
        let sb = Sandbox::new("stash-capitals");
        std::fs::create_dir_all(sb.path("a")).unwrap();
        !sb.path("A").exists()
    };
    let rows: [(&str, &str, Later, bool); 7] = [
        ("a new file, gone", "f/x", |d| (added(d, "f"), off_the_disk(d, "f")).1, true),
        ("a new file in the folder, gone", "f", |d| (added(d, "f/x"), off_the_disk(d, "f/x")).1, true),
        ("a new file outside", "f/x", |d| (added(d, "f"), only_a_txt_is_inside(d)).1, true),
        ("a new file in the folder, outside", "f", |d| (added(d, "f/x"), only_a_txt_is_inside(d)).1, true),
        (
            "a submodule",
            "f/x",
            |d| {
                let id = "3".repeat(head_id(d).len());
                git_ok(d, &["update-index", "--add", "--cacheinfo", &format!("160000,{id},f")]);
                git_dated_ok(d, T0 + 700, &["commit", "-q", "-m", "since"]);
                std::fs::create_dir_all(d.join("f")).unwrap();
            },
            true,
        ),
        ("other capitals", "f/x", |d| moved(d, "F"), capitals()),
        ("other capitals in the folder", "f", |d| moved(d, "F/x"), capitals()),
    ];
    for (what, untracked, later, _) in rows.into_iter().filter(|(.., runs)| *runs) {
        for drop in [false, true] {
            let s = stashed_with(&[untracked], false, later);
            let how = if drop { "pop" } else { "apply" };
            let git = git_try_env(&s.command, &dated(T0 + 800), &["stash", how, "--index"]);
            assert!(git.ok(), "{what}: {}", git.text());
            let ours = native_dated(T0 + 800);
            let entry = ours.stashes(&location(&s.native)).unwrap().remove(0);
            let done = ours.apply_stash(&location(&s.native), &entry, drop, &Cancel::new());
            assert!(done.as_ref().is_ok_and(|done| done.dropped == drop), "{what}: {done:?}");
            assert_eq!(seen(&s.native), seen(&s.command), "{what}, {how}");
        }
    }
}

/// A stash of an untracked folder in the place of a tracked file does not say that the file is deleted (Git leaves it in the
/// tree). Where the branch has no file of that name any more, there is nothing to delete and no conflict. A stash that says
/// so itself is in conflict with a branch that moved the file.
#[test]
fn a_moved_file_is_in_conflict_only_with_a_stash_that_deletes_it() {
    let stashes: [(&str, Later, bool); 4] = [
        (
            "a folder in its place",
            |d| {
                off_the_disk(d, "a.txt");
                write(d, "a.txt/x", "untracked\n");
            },
            false,
        ),
        (
            "edited and staged, then a folder in its place",
            |d| {
                write(d, "a.txt", &lines("the stash's"));
                git_ok(d, &["add", "a.txt"]);
                off_the_disk(d, "a.txt");
                write(d, "a.txt/x", "untracked\n");
            },
            false,
        ),
        ("deleted", |d| off_the_disk(d, "a.txt"), true),
        (
            "deleted, and an untracked file besides",
            |d| {
                off_the_disk(d, "a.txt");
                write(d, "z", "untracked\n");
            },
            true,
        ),
    ];
    let branches: [(&str, Later, bool); 3] = [
        (
            "moved and edited",
            |d| {
                write(d, "a.txt", &lines("the branch's"));
                moved(d, "h");
            },
            true,
        ),
        ("moved", |d| moved(d, "h"), true),
        (
            "deleted",
            |d| {
                off_the_disk(d, "a.txt");
                commit_since(d);
            },
            false,
        ),
    ];
    for (stash, before, deletes) in stashes {
        for (branch, later, keeps) in branches {
            for drop in [false, true] {
                let what = format!("stash: {stash}, branch: {branch}, drop {drop}");
                let s = sides("stash-moved", true, &|dir| {
                    write(dir, "a.txt", &lines("last"));
                    git_ok(dir, &["add", "-A"]);
                    git_dated_ok(dir, T0 + 500, &["commit", "-q", "-m", "before"]);
                    before(dir);
                    git_dated_ok(dir, T0 + 600, &["stash", "push", "-q", "-u"]);
                    later(dir);
                });
                let how = if drop { "pop" } else { "apply" };
                let git = git_try_env(&s.command, &dated(T0 + 800), &["stash", how, "--index"]);
                let is_staged = stash.starts_with("edited");
                assert!(is_staged || git.ok() != (deletes && keeps), "{what}: {}", git.text());
                let ours = native_dated(T0 + 800);
                let entry = ours.stashes(&location(&s.native)).unwrap().remove(0);
                let before = seen(&s.native);
                let done = ours.apply_stash(&location(&s.native), &entry, drop, &Cancel::new());
                evidence("a moved file", format!("{what}: {}\n{}ours {done:?}", git.text(), seen(&s.command)));
                match done {
                    Ok(done) => {
                        assert_eq!(done.dropped, drop && git.ok(), "{what}");
                        assert_eq!(seen(&s.native), seen(&s.command), "{what}");
                    }
                    Err(error) => {
                        assert!(is_staged && !git.ok(), "{what}: {error:#}");
                        assert_eq!(seen(&s.native), before, "{what}: something was changed");
                    }
                }
            }
        }
    }
}

/// The same for the changes that a merge had put aside, which are no entry of the list.
#[test]
fn what_a_merge_had_put_aside_does_not_come_back_over_a_name_for_two() {
    let s = stashed_with(&["f/x"], false, |d| moved(d, "f"));
    let d = &s.native;
    let id = git_ok(d, &["rev-parse", "stash@{0}"]).trim().to_string();
    let before = dump::dump(d, &s.native_root);
    let error = sgd_core::native_write::apply_autostash(&native_dated(T0 + 800), &location(d), &id).unwrap_err();
    assert!(error.to_string().contains("the untracked file 'f/x' of the stash needs a folder"), "{error:#}");
    assert_eq!(dump::dump(d, &s.native_root), before, "something was changed");
}

/// A stash whose two halves hold different contents of one path (not made by Git, but by a program that builds one) is
/// refused: neither is more right than the other.
#[test]
fn a_stash_with_two_contents_of_one_path_is_refused_with_nothing_changed() {
    let s = sides("stash-two", true, &|dir| {
        put_h(dir, "file", "head");
        git_ok(dir, &["add", "-A"]);
        git_dated_ok(dir, T0, &["commit", "-q", "-m", "h"]);
        git_ok(dir, &["rm", "-q", "--cached", "h"]);
        write(dir, "h", "mine\n");
        git_dated_ok(dir, T0 + 600, &["stash", "push", "-q", "-u"]);
        let id = |name: &str| git_ok(dir, &["rev-parse", name]).trim().to_string();
        let parents = ["stash^1", "stash^2", "stash^3"].map(id);
        let mut arguments = vec!["commit-tree".to_string(), id("stash^1^{tree}"), "-m".into(), "two".into()];
        write(dir, "h", "another\n");
        git_ok(dir, &["add", "h"]);
        arguments[1] = git_ok(dir, &["write-tree"]).trim().to_string();
        git_ok(dir, &["reset", "-q", "--hard"]);
        arguments.extend(parents.iter().flat_map(|parent| ["-p".to_string(), parent.clone()]));
        let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
        let made = git_dated_ok(dir, T0 + 600, &arguments).trim().to_string();
        git_ok(dir, &["stash", "drop", "-q"]);
        git_ok(dir, &["stash", "store", "-m", "two", &made]);
    });
    let d = &s.native;
    let state = || (git_ok(d, &["ls-files", "-s"]), git_ok(d, &["status", "--porcelain", "-uall"]), h_of(d));
    let before = state();
    let git = native_dated(T0 + 800);
    let entry = git.stashes(&location(d)).unwrap().remove(0);
    let error = git.apply_stash(&location(d), &entry, true, &Cancel::new()).expect_err("two contents").to_string();
    assert!(error.contains("twice, tracked and untracked"), "{error}");
    assert_eq!(state(), before, "{error}");
    assert_eq!(git.stashes(&location(d)).unwrap().len(), 1);
}

/// An index that holds a file and a folder of one name (another program wrote it): Git writes no tree of it, and a
/// tree that silently lost one of the two must not be committed or stashed here either.
#[test]
fn an_index_with_a_file_and_a_folder_of_one_name_is_never_written_as_a_tree() {
    let s = sides("stash-both", true, &|dir| {
        write(dir, "sub/h", "file\n");
        write(dir, "sub/h0x", "below\n");
        git_ok(dir, &["add", "-A"]);
        let place = dir.join(".git/index");
        let mut bytes = std::fs::read(&place).unwrap();
        let at = bytes.windows(8).position(|w| w == b"sub/h0x\0").expect("the entry");
        bytes[at + 5] = b'/';
        let sha256 = git_try_env(dir, &[], &["rev-parse", "--show-object-format"]).stdout.trim() == "sha256";
        let end = bytes.len() - if sha256 { 32 } else { 20 };
        // (zeros for the checksum: `index.skipHash` writes it so, and every Git reads it)
        bytes[end..].fill(0);
        std::fs::write(&place, bytes).unwrap();
    });
    let out = git_try_env(&s.command, &[], &["write-tree"]);
    assert!(!out.ok() && out.text().contains("You have both sub/h and sub/h/x"), "{}", out.text());
    let head = git_try_env(&s.native, &[], &["rev-parse", "HEAD"]).text();
    let commit = native_dated(T0 + 600)
        .commit(&location(&s.native), "both", None, None, &Cancel::new())
        .expect_err("a commit of both")
        .to_string();
    assert!(commit.contains("You have both sub/h and sub/h/"), "{commit}");
    native_dated(T0 + 600).stash(&location(&s.native), None, false, &Cancel::new()).expect_err("a stash of both");
    assert_eq!(git_try_env(&s.native, &[], &["rev-parse", "HEAD"]).text(), head);
    assert!(!git_try_env(&s.native, &[], &["rev-parse", "-q", "--verify", "refs/stash"]).ok());
}

/// Where capitals do not count, `h` and the folder `H` are one place on the disk: Git makes a stash of both, which such
/// a disk cannot hold. Refused by name with nothing changed.
#[test]
fn a_file_and_a_folder_in_other_capitals_are_one_place_where_capitals_do_not_count() {
    let (_sb, dir) = native_only("stash-swap-capitals", &|dir| {
        write(dir, "h", "head\n");
        git_ok(dir, &["add", "-A"]);
        let out = git_try_env(dir, &dated(T0), &["commit", "-q", "-m", "h"]);
        assert!(out.ok(), "{}", out.text());
        let blob = git_try_env(dir, &[], &["rev-parse", "HEAD:h"]).stdout.trim().to_string();
        git_ok(dir, &["rm", "-q", "--cached", "h"]);
        git_ok(dir, &["update-index", "--add", "--cacheinfo", &format!("100644,{blob},H/x")]);
        git_ok(dir, &["config", "core.ignorecase", "true"]);
    });
    let before = tree_of(&dir);
    let error =
        native_dated(T0 + 600).stash(&location(&dir), None, false, &Cancel::new()).expect_err("a stash of both");
    assert!(error.to_string().contains("h is on the disk and H/x is staged"), "{error}");
    assert_eq!(tree_of(&dir), before);
}

/// A staged move whose old name is on the disk again: both names are in Git's stash. The status pairs the two names, and
/// the old one must not be forgotten.
#[test]
fn a_moved_file_whose_old_name_is_written_again_is_stashed_as_git_does() {
    for (label, again) in [("another content", "other\n"), ("the same content", "one\ntwo\nthree\n")] {
        for moved in ["kept", "edited", "gone"] {
            for untracked in [false, true] {
                let s = sides("stash-moved", true, &|dir| {
                    git_ok(dir, &["mv", "a.txt", "moved.txt"]);
                    write(dir, "a.txt", again);
                    match moved {
                        "edited" => write(dir, "moved.txt", "one\ntwo\nthree\nfour\n"),
                        "gone" => std::fs::remove_file(dir.join("moved.txt")).unwrap(),
                        _ => {}
                    }
                });
                push_both(
                    &s,
                    &format!("{label}, the moved file {moved}, untracked {untracked}"),
                    None,
                    untracked,
                    false,
                );
            }
        }
    }
}

/// An untracked folder that is a repository of its own stays as it is, and the rest is stashed; when it is all there is, the
/// stash is empty.
#[test]
fn a_repository_in_an_untracked_folder_is_left_alone_and_the_rest_is_stashed() {
    for (what, folder, committed, others) in [
        ("alone", "inner", true, &[][..]),
        ("beside a change", "inner", true, &["a.txt"]),
        ("beside a new file", "inner", true, &["n.txt"]),
        ("without a commit", "inner", false, &["a.txt", "n.txt"]),
        ("in a new folder", "new/inner", true, &["new/n", "a.txt"]),
    ] {
        let setup = |d: &Path| {
            let inner = d.join(folder);
            write(&inner, "x", "x\n");
            git_ok(&inner, &["init", "-q", "--initial-branch=main"]);
            if committed {
                git_ok(&inner, &["add", "x"]);
                assert!(git_try_env(&inner, &dated(T0), &["commit", "-q", "-m", "inner"]).ok());
            }
            for path in others {
                write(d, path, "changed\n");
            }
        };
        let s = sides("sp_nested", true, &setup);
        push_both(&s, what, Some("m"), true, false);
        let folders = git_ok(&s.native, &["status", "--porcelain", "-uall"]);
        assert_eq!(folders, format!("?? {folder}/\n"), "{what}");
        assert_eq!(std::fs::read_to_string(s.native.join(folder).join("x")).unwrap(), "x\n", "{what}");
        let s = sides("sp_nested_tracked_only", true, &setup);
        push_both(&s, what, None, false, false);
    }
}
