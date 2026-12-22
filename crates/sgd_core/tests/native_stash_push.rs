//! `Git::stash` (push) without Git against Git as the oracle: two copies of one disposable repository, the same call
//! in each, and afterwards the whole Git folder and every working file compared, the stash commits included (the
//! dates are fixed, so the commit ids are equal when the shapes are). Then the stops: a failure and a death at every
//! step, and what the person wrote while the stash was made, with the check that nothing is ever lost.

#[path = "common/mod.rs"]
mod common;
#[path = "t5c_support/dump.rs"]
mod dump;
#[path = "native_local_writes/support.rs"]
mod support;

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

fn oracle(time: i64) -> Git {
    let mut variables = base_variables();
    variables.extend(dated(time));
    Git::with_environment(common::git_executable(), variables)
}

/// The oracle and the engine with fixed dates and no names (Git then says `git stash`).
fn oracle_dates_only(time: i64) -> Git {
    let mut variables = base_variables();
    variables.push(("GIT_AUTHOR_DATE".into(), format!("{time} +0000")));
    variables.push(("GIT_COMMITTER_DATE".into(), format!("{time} +0000")));
    Git::with_environment(common::git_executable(), variables)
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
        (e, a) => panic!("{label}: the command route gave {e:?}, the built-in engine {a:?}"),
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
        assert_eq!(actual, StashPushResult { created: false, id: None });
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
                write(d, ".gitattributes", "*.bin filter=lfs\n");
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
    // a second push finishes, whatever is left
    let again = native_dated(T0 + 700).stash(&location, Some("again"), true, &Cancel::new());
    assert!(again.is_ok(), "{how} at {step}: the second push: {:?}", again.map_err(|e| format!("{e:#}")));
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
