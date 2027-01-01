//! Reviewer A's round-3 findings on stash push, apply and pop and on "take ours / theirs", each against Git as the
//! oracle: the same repository twice, the command side done by Git, the other by this engine, and the whole of both
//! (Git folder files, status, index) must be the same.

#[path = "common/mod.rs"]
mod common;
#[path = "t5c_support/dump.rs"]
mod dump;
#[path = "common/git_does.rs"]
mod git_does;
#[path = "native_local_writes/support.rs"]
mod support;

use git_does::{Plain, Writes as _};
use sgd_core::{Cancel, ConflictSide, Git, StashEntry};
use std::path::{Path, PathBuf};
use support::*;

fn oracle(time: i64) -> Plain {
    let mut variables = base_variables();
    variables.extend(dated(time));
    Plain::with(variables)
}

fn native_dates_only(time: i64) -> Git {
    let date = format!("{time} +0000");
    native_with(&[("GIT_AUTHOR_DATE", date.as_str()), ("GIT_COMMITTER_DATE", date.as_str())])
}

fn fixture(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(dir, &["config", "user.name", COMMITTER.0]);
    git_ok(dir, &["config", "user.email", COMMITTER.1]);
    git_ok(dir, &["config", "core.autocrlf", "false"]);
    if cfg!(windows) {
        // With SHA-256 names Git's own `stash apply --index` asks whether "<id>^2^..<id>^2" is a file, and with the folder
        // before it that is longer than Windows takes: Git stops there ("Filename too long")
        git_ok(dir, &["config", "core.longpaths", "true"]);
    }
    write(dir, ".gitignore", "*.log\n");
    write(dir, "a.txt", "one\ntwo\nthree\n");
    write(dir, "b.txt", "bee\n");
    write(dir, "sub/c.txt", "see\n");
    write(dir, "sp ace/d e.txt", "dee\n");
    git_ok(dir, &["add", "."]);
    git_dated_ok(dir, T0, &["commit", "-q", "-m", "first"]);
}

struct Sides {
    #[allow(dead_code)] // owns the folders: dropping it deletes them
    sb: Sandbox,
    command: PathBuf,
    native: PathBuf,
    command_root: PathBuf,
    native_root: PathBuf,
}

fn sides(name: &str, setup: &dyn Fn(&Path)) -> Sides {
    let sb = Sandbox::new(name);
    let (command_root, native_root) = (sb.path("command"), sb.path("native"));
    let (command, native) = (command_root.join("repo"), native_root.join("repo"));
    for dir in [&command, &native] {
        fixture(dir);
        setup(dir);
    }
    Sides { sb, command, native, command_root, native_root }
}

/// The first difference of the two sides (the Git folders, every file, the status, the index), or "SAME".
fn compare(s: &Sides) -> String {
    let plain = |text: String| -> String {
        text.lines().filter(|line| !line.starts_with("ext TREE")).collect::<Vec<_>>().join("\n")
    };
    let (c, n) = (plain(dump::dump(&s.command, &s.command_root)), plain(dump::dump(&s.native, &s.native_root)));
    let mut out = String::new();
    if c != n {
        let (cl, nl): (Vec<&str>, Vec<&str>) = (c.lines().collect(), n.lines().collect());
        let at = cl.iter().zip(nl.iter()).position(|(a, b)| a != b).unwrap_or(cl.len().min(nl.len()));
        let from = at.saturating_sub(2);
        out.push_str(&format!(
            "DUMP DIFFERS at line {at}\n  --- git\n  {}\n  --- ours\n  {}\n",
            cl[from..(at + 6).min(cl.len())].join("\n  "),
            nl[from..(at + 6).min(nl.len())].join("\n  ")
        ));
    }
    let status = |dir: &Path| git_try(dir, &["status", "--porcelain=v2", "--untracked-files=all"]).stdout;
    let (sc, sn) = (status(&s.command), status(&s.native));
    if sc != sn {
        out.push_str(&format!("STATUS DIFFERS\n  git: {}\n  ours: {}\n", sc.trim(), sn.trim()));
    }
    let stage = |dir: &Path| git_try(dir, &["ls-files", "--stage"]).stdout;
    let (ic, inn) = (stage(&s.command), stage(&s.native));
    if ic != inn {
        out.push_str(&format!("INDEX DIFFERS\n  git: {}\n  ours: {}\n", ic.trim(), inn.trim()));
    }
    if out.is_empty() { "SAME".to_string() } else { out }
}

fn shown<T: std::fmt::Debug>(r: &anyhow::Result<T>) -> String {
    match r {
        Ok(v) => format!("Ok({v:?})"),
        Err(e) => format!("Err({:#})", e).replace('\n', " / "),
    }
}

#[allow(dead_code)]
fn say(topic: &str, text: impl std::fmt::Display) {
    eprintln!("RVS {topic}: {text}");
}

/// Both sides ended the same way and left the same repository.
fn judge(what: &str, git_ok: bool, ours_ok: bool, s: &Sides) {
    assert_eq!(git_ok, ours_ok, "{what}: Git ok {git_ok}, ours ok {ours_ok}");
    assert_eq!(compare(s), "SAME", "{what}");
}

fn push_pair(label: &str, setup: &dyn Fn(&Path), message: Option<&str>, untracked: bool) -> Sides {
    let s = sides(&format!("rvs_push_{}", label.replace(' ', "_")), setup);
    let e = oracle(T0 + 600).stash(&location(&s.command), message, untracked, &Cancel::new());
    let ours_git = native_dated(T0 + 600);
    let a = ours_git.stash(&location(&s.native), message, untracked, &Cancel::new());
    say(&format!("push {label}"), format!("git {} | ours {}", shown(&e), shown(&a)));
    judge(&format!("push {label}"), e.is_ok(), a.is_ok(), &s);
    s
}

fn stashed(dir: &Path, edit: &dyn Fn(&Path), untracked: bool) {
    edit(dir);
    let mut args = vec!["stash", "push", "-q"];
    if untracked {
        args.push("--include-untracked");
    }
    git_dated_ok(dir, T0 + 300, &args);
}

fn first(dir: &Path) -> StashEntry {
    native().stashes(&location(dir)).unwrap().remove(0)
}

fn apply_pair(label: &str, setup: &dyn Fn(&Path), drop: bool) -> Sides {
    let s = sides(&format!("rvs_apply_{}", label.replace(' ', "_")), setup);
    let (ce, ne) = (first(&s.command), first(&s.native));
    let e = oracle(T0 + 900).apply_stash(&location(&s.command), &ce, drop, &Cancel::new());
    let ours = native_dated(T0 + 900);
    let a = ours.apply_stash(&location(&s.native), &ne, drop, &Cancel::new());
    say(&format!("apply {label}"), format!("git {} | ours {}", shown(&e), shown(&a)));
    judge(&format!("apply {label}"), e.is_ok(), a.is_ok(), &s);
    s
}

fn staged_edit(d: &Path) {
    write(d, "b.txt", "BEE\n");
    git_ok(d, &["add", "b.txt"]);
    write(d, "a.txt", "one\nTWO\nthree\n");
}

fn conflicted(d: &Path, ours: &dyn Fn(&Path), theirs: &dyn Fn(&Path)) {
    git_ok(d, &["switch", "-q", "-c", "theirs"]);
    theirs(d);
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, T0 + 60, &["commit", "-q", "-m", "theirs"]);
    git_ok(d, &["switch", "-q", "main"]);
    ours(d);
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, T0 + 120, &["commit", "-q", "-m", "ours"]);
    let merged = git_dated_try(d, T0 + 180, &["merge", "theirs"]);
    assert!(!merged.ok(), "the fixture must conflict: {}", merged.text());
}

fn take_pair(label: &str, setup: &dyn Fn(&Path), path: &str, side: ConflictSide) -> Sides {
    let s = sides(&format!("rvs_take_{}", label.replace(' ', "_")), setup);
    let e = oracle(T0 + 800).take_conflict_side(&location(&s.command), path, side, &Cancel::new());
    let ours = native_dated(T0 + 800);
    let a = ours.take_conflict_side(&location(&s.native), path, side, &Cancel::new());
    say(&format!("take {label} {side:?}"), format!("git {} | ours {}", shown(&e), shown(&a)));
    judge(&format!("take {label} {side:?}"), e.is_ok(), a.is_ok(), &s);
    s
}

// ------------------------------------------------------------------------------------------------------------- S1

/// S1: a file taken out of the index with `git rm --cached` and still on the disk. Git saves its bytes in the stash
/// and `reset --hard` puts HEAD's file back; with --include-untracked the file is in the stash twice (its bytes in the
/// tree, and as an untracked file) and `clean` finds nothing left to remove.
#[test]
fn s1_a_file_removed_from_the_index_but_on_disk_is_stashed_as_git_does() {
    for untracked in [false, true] {
        push_pair(
            &format!("rm cached untracked {untracked}"),
            &|d| {
                git_ok(d, &["rm", "-q", "--cached", "a.txt"]);
                write(d, "b.txt", "bee changed\n");
            },
            None,
            untracked,
        );
    }
}

// ------------------------------------------------------------------------------------------------------------- S2

/// S2: the message in the reflog is cleaned as Git does it (runs of white space become one space, the
/// ends are trimmed), so a pasted line break never reaches the stash list.
#[test]
fn s2_a_message_is_cleaned_for_the_reflog_as_git_does() {
    for (at, message) in
        ["fix  two  spaces", "tab\there", "pasted\r\nline two", "first line\nsecond line", "inner \r\n\t mix  of   all"]
            .into_iter()
            .enumerate()
    {
        let s = push_pair(&format!("message {at}"), &|d| write(d, "a.txt", "changed\n"), Some(message), false);
        // the list reads, and a second push and a drop work on top of it
        let ours = native_dated(T0 + 700);
        let listed = ours.stashes(&location(&s.native)).unwrap();
        assert_eq!(listed.len(), 1, "{message:?}");
        write(&s.native, "b.txt", "second change\n");
        ours.stash(&location(&s.native), None, false, &Cancel::new()).unwrap();
        let listed = ours.stashes(&location(&s.native)).unwrap();
        assert_eq!(listed.len(), 2, "{message:?}");
        ours.drop_stash(&location(&s.native), &listed[0], &Cancel::new()).unwrap();
        assert_eq!(ours.stashes(&location(&s.native)).unwrap().len(), 1, "{message:?}");
    }
}

/// S2: a line of the stash list that has a carriage return in its message (an older engine wrote them raw) is read, and
/// pushes and drops keep it as it is.
#[test]
fn s2_a_stash_list_line_with_a_carriage_return_does_not_stop_later_pushes_and_drops() {
    let s = sides("rvs3_cr_line", &|d| {
        write(d, "a.txt", "changed\n");
        git_dated_ok(d, T0 + 300, &["stash", "push", "-q", "-m", "pasted"]);
        let log = d.join(".git/logs/refs/stash");
        let text = std::fs::read_to_string(&log).unwrap();
        std::fs::write(&log, text.replace("pasted\n", "pasted\r\n")).unwrap();
    });
    let ours = native_dated(T0 + 700);
    let location = location(&s.native);
    assert_eq!(ours.stashes(&location).unwrap().len(), 1);
    write(&s.native, "b.txt", "second change\n");
    ours.stash(&location, None, false, &Cancel::new()).unwrap();
    let listed = ours.stashes(&location).unwrap();
    assert_eq!(listed.len(), 2);
    ours.drop_stash(&location, &listed[1], &Cancel::new()).unwrap();
    assert_eq!(ours.stashes(&location).unwrap().len(), 1);
}

// ------------------------------------------------------------------------------------------------------------- S3

/// S3: bringing the staged state back resets the index first, and `git reset` leaves ORIG_HEAD at HEAD.
#[test]
fn s3_applying_a_staged_state_leaves_orig_head_at_head() {
    let s = apply_pair(
        "a later commit and a staged state on another file",
        &|d| {
            stashed(d, &staged_edit, false);
            write(d, "sub/c.txt", "later\n");
            git_dated_ok(d, T0 + 400, &["commit", "-q", "-am", "later"]);
        },
        false,
    );
    let (g, o) = (
        std::fs::read_to_string(s.command.join(".git/ORIG_HEAD")),
        std::fs::read_to_string(s.native.join(".git/ORIG_HEAD")),
    );
    assert_eq!(g.ok(), o.ok());
    apply_pair(
        "orig head",
        &|d| {
            stashed(d, &staged_edit, false);
            git_ok(d, &["update-ref", "ORIG_HEAD", "refs/stash"]);
        },
        false,
    );
    apply_pair("a pop with a staged state", &|d| stashed(d, &staged_edit, false), true);
}

/// Nothing in the index is about untracked files, so the file stays as it is, with what only Git writes into it (here its
/// notes on untracked files). A stash that brings anything else changes it, as Git does.
#[test]
fn untracked_files_that_come_back_leave_the_index_as_it_is() {
    let index = |dir: &Path| std::fs::read(dir.join(".git/index")).unwrap();
    let notes = |dir: &Path| index(dir).windows(4).any(|window| window == b"UNTR");
    for (label, with_a_change, folder) in [("untracked", false, "new"), ("untracked_and_changed", true, "sub")] {
        let setup = |dir: &Path| {
            stashed(
                dir,
                &|dir| {
                    write(dir, &format!("{folder}/n.txt"), "new\n");
                    write(dir, "top.txt", "new\n");
                    if with_a_change {
                        write(dir, "a.txt", "one\ntwo\nfour\n");
                    }
                },
                true,
            );
            git_ok(dir, &["update-index", "--force-untracked-cache"]);
            git_ok(dir, &["status", "--porcelain"]);
            assert!(notes(dir), "fixture: Git notes the untracked files");
        };
        let s = sides(&format!("rvs_alone_{label}"), &setup);
        let before = index(&s.native);
        let entry = first(&s.native);
        native_dated(T0 + 900).apply_stash(&location(&s.native), &entry, false, &Cancel::new()).unwrap();
        assert_eq!(index(&s.native) == before, !with_a_change, "{label}");
        git_dated_ok(&s.command, T0 + 900, &["stash", "apply", "-q", "--index"]);
        let state = |dir: &Path| {
            let entries = git_ok(dir, &["ls-files", "--stage"]);
            (git_ok(dir, &["status", "--porcelain", "--untracked-files=all"]), entries)
        };
        assert_eq!(state(&s.native), state(&s.command), "{label}");
        assert!(!s.native.join(".git/index.lock").exists());
    }
}

// ------------------------------------------------------------------------------------------------------------- S4

/// S4: with `core.logAllRefUpdates=false` an existing HEAD log still gets Git's "reset: moving to HEAD" line.
#[test]
fn s4_an_existing_head_log_is_appended_to_when_logging_is_off() {
    push_pair(
        "logAllRefUpdates false",
        &|d| {
            git_ok(d, &["config", "core.logAllRefUpdates", "false"]);
            write(d, "a.txt", "changed\n");
        },
        None,
        false,
    );
    apply_pair(
        "logAllRefUpdates false, staged state",
        &|d| {
            stashed(d, &staged_edit, false);
            git_ok(d, &["config", "core.logAllRefUpdates", "false"]);
        },
        false,
    );
    // no log yet: Git makes none either
    let gone = |d: &Path| {
        git_ok(d, &["config", "core.logAllRefUpdates", "false"]);
        std::fs::remove_file(d.join(".git/logs/HEAD")).unwrap();
        write(d, "a.txt", "changed\n");
    };
    let s = push_pair("logAllRefUpdates false and no head log", &gone, None, false);
    assert_eq!(s.command.join(".git/logs/HEAD").exists(), s.native.join(".git/logs/HEAD").exists());
}

// ------------------------------------------------------------------------------------------------------------- S5

/// S5: the subject keeps its leading white space (Git trims the ends of the line that follow it, not the start).
#[test]
fn s5_the_head_subject_keeps_its_leading_spaces() {
    push_pair(
        "indented subject",
        &|d| {
            git_dated_ok(
                d,
                T0 + 10,
                &[
                    "commit",
                    "-q",
                    "--allow-empty",
                    "--cleanup=verbatim",
                    "-m",
                    "  indented\tsubject  with  spaces  \n\n  body",
                ],
            );
            write(d, "a.txt", "changed\n");
        },
        None,
        false,
    );
    push_pair(
        "blank lines before the subject",
        &|d| {
            git_dated_ok(
                d,
                T0 + 10,
                &["commit", "-q", "--allow-empty", "--cleanup=verbatim", "-m", "\n \n  first   \n  second  \n\nthird"],
            );
            write(d, "a.txt", "changed\n");
        },
        None,
        false,
    );
}

// ------------------------------------------------------------------------------------------------------------- S6

/// S6: a file added to the index and then deleted from the disk stays in the stash at its staged content.
#[test]
fn s6_a_file_added_and_then_deleted_is_stashed_at_its_staged_content() {
    push_pair(
        "added then deleted",
        &|d| {
            write(d, "n.txt", "new\n");
            git_ok(d, &["add", "n.txt"]);
            std::fs::remove_file(d.join("n.txt")).unwrap();
            write(d, "b.txt", "bee changed\n");
        },
        None,
        false,
    );
    apply_pair(
        "a stash holding an added and deleted file",
        &|d| {
            stashed(
                d,
                &|d| {
                    write(d, "n.txt", "new\n");
                    git_ok(d, &["add", "n.txt"]);
                    std::fs::remove_file(d.join("n.txt")).unwrap();
                    write(d, "b.txt", "bee changed\n");
                },
                false,
            )
        },
        false,
    );
}

// ------------------------------------------------------------------------------------------------------------- S7

/// S7: `clean -d` removes the untracked folders that hold nothing, with --include-untracked.
#[test]
fn s7_empty_untracked_folders_go_with_include_untracked() {
    let s = push_pair(
        "empty untracked folder",
        &|d| {
            std::fs::create_dir_all(d.join("emptydir/inner")).unwrap();
            std::fs::create_dir_all(d.join("keep")).unwrap();
            write(d, "keep/x.log", "ignored\n");
            write(d, "a.txt", "changed\n");
        },
        None,
        true,
    );
    for name in ["emptydir", "emptydir/inner", "keep", "keep/x.log"] {
        assert_eq!(s.command.join(name).exists(), s.native.join(name).exists(), "{name}");
    }
    // without --include-untracked they stay
    let s = push_pair(
        "empty untracked folder without -u",
        &|d| {
            std::fs::create_dir_all(d.join("emptydir/inner")).unwrap();
            write(d, "a.txt", "changed\n");
        },
        None,
        false,
    );
    assert_eq!(s.command.join("emptydir/inner").exists(), s.native.join("emptydir/inner").exists());
}

/// S7 speed: a folder that is ignored as a whole is never entered by the cleanup of the empty folders (an ignored
/// `node_modules` can hold fifty thousand files), while the untracked empty folders next to it still go.
#[test]
fn s7_the_cleanup_does_not_enter_an_ignored_folder() {
    let sb = Sandbox::new("s7_ignored_folder");
    let dir = sb.path("repo");
    fixture(&dir);
    write(&dir, ".gitignore", "node_modules/\n*.log\n");
    git_ok(&dir, &["add", ".gitignore"]);
    git_dated_ok(&dir, T0 + 10, &["commit", "-q", "-m", "ignore"]);
    for n in 0..20 {
        write(&dir, &format!("node_modules/pkg{n}/deep/f.js"), "x\n");
    }
    std::fs::create_dir_all(dir.join("node_modules/empty/inner")).unwrap();
    std::fs::create_dir_all(dir.join("emptydir/inner")).unwrap();
    write(&dir, "a.txt", "changed\n");
    let entered = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen = std::sync::Arc::clone(&entered);
    sgd_core::native_write::set_failpoint(Some(Box::new(move |at| {
        if let Some(folder) = at.strip_prefix("stash:folder:") {
            seen.lock().unwrap().push(folder.to_string());
        }
        None
    })));
    let git = native_dates_only(T0 + 100);
    let result = git.stash(&location(&dir), None, true, &Cancel::new());
    sgd_core::native_write::set_failpoint(None);
    result.expect("the push");
    let entered = entered.lock().unwrap().clone();
    assert!(entered.iter().all(|folder| !folder.starts_with("node_modules")), "entered: {entered:?}");
    assert!(
        entered.iter().any(|folder| folder == "emptydir"),
        "the untracked folders are still looked at: {entered:?}"
    );
    assert!(!dir.join("emptydir").exists(), "the empty untracked folder goes");
    assert!(dir.join("node_modules/empty/inner").exists(), "an ignored folder is left as it is");
}

// ------------------------------------------------------------------------------------------------------------- S8

/// S8: "take ours / theirs" stages what `git add` makes of the file `git checkout` wrote: the cleaned bytes, and the
/// mode the configuration keeps.
#[test]
fn s8_a_side_is_staged_as_git_add_stages_the_checked_out_file() {
    let crlf_theirs = |d: &Path| {
        conflicted(d, &|d| write(d, "a.txt", "ours\nline\n"), &|d| write(d, "a.txt", "theirs\r\nline\r\n"));
        git_ok(d, &["config", "core.autocrlf", "true"]);
    };
    take_pair("crlf theirs autocrlf", &crlf_theirs, "a.txt", ConflictSide::Theirs);
    take_pair("crlf theirs autocrlf", &crlf_theirs, "a.txt", ConflictSide::Ours);
    let crlf_ours = |d: &Path| {
        conflicted(d, &|d| write(d, "a.txt", "ours\r\nline\r\n"), &|d| write(d, "a.txt", "theirs\nline\n"));
        write(d, ".git/info/attributes", "* text=auto\n");
    };
    take_pair("crlf ours text=auto", &crlf_ours, "a.txt", ConflictSide::Theirs);
    take_pair("crlf ours text=auto", &crlf_ours, "a.txt", ConflictSide::Ours);
    let text_attr = |d: &Path| {
        conflicted(d, &|d| write(d, "a.txt", "ours\r\nline\r\n"), &|d| write(d, "a.txt", "theirs\r\nline\r\n"));
        write(d, ".git/info/attributes", "*.txt text\n");
    };
    take_pair("crlf both text", &text_attr, "a.txt", ConflictSide::Ours);
    take_pair("crlf both text", &text_attr, "a.txt", ConflictSide::Theirs);
    let no_filemode = |d: &Path| {
        conflicted(d, &|d| write(d, "a.txt", "ours\n"), &|d| {
            write(d, "a.txt", "theirs\n");
            git_ok(d, &["add", "a.txt"]);
            git_ok(d, &["update-index", "--chmod=+x", "a.txt"]);
        });
        git_ok(d, &["config", "core.filemode", "false"]);
    };
    take_pair("executable theirs, filemode false", &no_filemode, "a.txt", ConflictSide::Theirs);
}

// ------------------------------------------------------------------------------------------------------------- S9

/// S9: a pop whose drop fails after the files are in place does not say that nothing was changed: it says the stash was
/// applied and kept, and why.
#[test]
fn s9_a_pop_whose_drop_fails_says_the_stash_was_applied_and_kept() {
    let s = sides("rvs3_pop_lock", &|d| stashed(d, &|d| write(d, "a.txt", "one\nTWO\nthree\n"), false));
    let entry = first(&s.native);
    let lock = s.native.join(".git/refs/stash.lock");
    let lock_at = lock.clone();
    sgd_core::native_write::set_failpoint(Some(Box::new(move |at| {
        if at == "stash-apply:index" {
            let _ = std::fs::write(&lock_at, "");
        }
        None
    })));
    let ours = native_dated(T0 + 900);
    let result = ours.apply_stash(&location(&s.native), &entry, true, &Cancel::new());
    sgd_core::native_write::set_failpoint(None);
    let text = format!("{:#}", result.as_ref().unwrap_err());
    assert!(!text.to_lowercase().contains("nothing was changed"), "{text}");
    assert!(text.contains("applied") && text.contains("kept"), "{text}");
    assert_eq!(std::fs::read_to_string(s.native.join("a.txt")).unwrap(), "one\nTWO\nthree\n");
    assert_eq!(git_try(&s.native, &["stash", "list"]).stdout.lines().count(), 1);
    assert!(lock.exists(), "somebody else's lock is not ours to remove");
}

// ------------------------------------------------------------------------------------------------------- N1, N2

/// A link named `ln` to `target`, put in the index and the commit without the file system.
fn cacheinfo_link(d: &Path, target: &str) {
    write(d, "target.tmp", target);
    let id = git_ok(d, &["hash-object", "-w", "target.tmp"]);
    std::fs::remove_file(d.join("target.tmp")).unwrap();
    git_ok(d, &["update-index", "--add", "--cacheinfo", &format!("120000,{},ln", id.trim())]);
}

fn exec_base(d: &Path) {
    git_ok(d, &["update-index", "--chmod=+x", "a.txt"]);
    git_dated_ok(d, T0 + 30, &["commit", "-q", "-m", "a.txt executable"]);
}

/// N1: with `core.filemode` or `core.symlinks` off (the Windows defaults), the mode of a taken side comes from the
/// conflict's entries (stage 2, else 1, else 3), not from the file on the disk.
#[test]
fn n1_a_taken_side_keeps_the_mode_git_takes_from_the_conflict_entries() {
    for filemode in ["false", "true"] {
        let setup_mode = |d: &Path| git_ok(d, &["config", "core.filemode", filemode]);
        // an executable file on our side
        let ours_exec = |d: &Path| {
            conflicted(
                d,
                &|d| {
                    write(d, "a.txt", "ours\n");
                    git_ok(d, &["add", "a.txt"]);
                    git_ok(d, &["update-index", "--chmod=+x", "a.txt"]);
                },
                &|d| write(d, "a.txt", "theirs\n"),
            );
            setup_mode(d);
        };
        for side in [ConflictSide::Ours, ConflictSide::Theirs] {
            take_pair(&format!("executable ours, filemode {filemode}"), &ours_exec, "a.txt", side);
        }
        // an executable base that our side deleted
        let deleted_here = |d: &Path| {
            exec_base(d);
            conflicted(d, &|d| std::fs::remove_file(d.join("a.txt")).unwrap(), &|d| write(d, "a.txt", "theirs\n"));
            setup_mode(d);
        };
        take_pair(
            &format!("executable base deleted here, filemode {filemode}"),
            &deleted_here,
            "a.txt",
            ConflictSide::Theirs,
        );
        // a script that is executable everywhere
        let everywhere = |d: &Path| {
            exec_base(d);
            conflicted(d, &|d| write(d, "a.txt", "ours\n"), &|d| write(d, "a.txt", "theirs\n"));
            setup_mode(d);
        };
        take_pair(&format!("executable everywhere, filemode {filemode}"), &everywhere, "a.txt", ConflictSide::Theirs);
        take_pair(&format!("executable everywhere, filemode {filemode}"), &everywhere, "a.txt", ConflictSide::Ours);
    }
}

/// N1: a link on one side and a file on the other, with `core.symlinks` off.
#[test]
fn n1_a_link_that_becomes_a_regular_file_keeps_the_type_git_gives_it() {
    for symlinks in ["false"] {
        let linked = |d: &Path| {
            git_ok(d, &["config", "core.symlinks", symlinks]);
            git_ok(d, &["switch", "-q", "-c", "theirs"]);
            write(d, "target.tmp", "a.txt");
            let id = git_ok(d, &["hash-object", "-w", "target.tmp"]);
            std::fs::remove_file(d.join("target.tmp")).unwrap();
            git_ok(d, &["update-index", "--add", "--cacheinfo", &format!("120000,{},ln", id.trim())]);
            git_dated_ok(d, T0 + 60, &["commit", "-q", "-m", "theirs links"]);
            git_ok(d, &["reset", "-q", "--hard"]);
            git_ok(d, &["switch", "-q", "main"]);
            write(d, "ln", "a regular file\n");
            git_ok(d, &["add", "ln"]);
            git_dated_ok(d, T0 + 120, &["commit", "-q", "-m", "ours file"]);
            let merged = git_dated_try(d, T0 + 180, &["merge", "theirs"]);
            assert!(!merged.ok(), "the fixture must conflict: {}", merged.text());
        };
        for side in [ConflictSide::Ours, ConflictSide::Theirs] {
            take_pair(&format!("link and file, symlinks {symlinks}"), &linked, "ln", side);
        }
        // a link on both sides (the targets differ), over a base that has a link as well
        let both = |d: &Path| {
            git_ok(d, &["config", "core.symlinks", symlinks]);
            cacheinfo_link(d, "a.txt");
            git_dated_ok(d, T0 + 30, &["commit", "-q", "-m", "base link"]);
            git_ok(d, &["reset", "-q", "--hard"]);
            git_ok(d, &["switch", "-q", "-c", "theirs"]);
            cacheinfo_link(d, "b.txt");
            git_dated_ok(d, T0 + 60, &["commit", "-q", "-m", "theirs link"]);
            git_ok(d, &["reset", "-q", "--hard"]);
            git_ok(d, &["switch", "-q", "main"]);
            cacheinfo_link(d, "c.txt");
            git_dated_ok(d, T0 + 120, &["commit", "-q", "-m", "ours link"]);
            git_ok(d, &["reset", "-q", "--hard"]);
            let merged = git_dated_try(d, T0 + 180, &["merge", "theirs"]);
            assert!(!merged.ok(), "the fixture must conflict: {}", merged.text());
        };
        for side in [ConflictSide::Ours, ConflictSide::Theirs] {
            take_pair(&format!("links on both sides, symlinks {symlinks}"), &both, "ln", side);
        }
    }
}

/// N2: `eol=crlf` or the legacy `crlf` attribute (with `core.autocrlf`) make the file plain text, which `git add`
/// always normalizes, whatever CRLF the index holds.
#[test]
fn n2_an_eol_or_crlf_attribute_is_not_an_automatic_conversion() {
    for attributes in ["*.txt eol=crlf\n", "*.txt crlf\n", "*.txt eol=lf\n", "*.txt text=auto eol=crlf\n"] {
        let setup = |d: &Path| {
            conflicted(d, &|d| write(d, "a.txt", "ours\r\nline\r\n"), &|d| write(d, "a.txt", "theirs\nline\n"));
            git_ok(d, &["config", "core.autocrlf", "true"]);
            write(d, ".git/info/attributes", attributes);
        };
        for side in [ConflictSide::Ours, ConflictSide::Theirs] {
            take_pair(
                &format!("attributes {}", attributes.trim().replace(' ', "_").replace('*', "x")),
                &setup,
                "a.txt",
                side,
            );
        }
    }
}

/// A stash apply that has to merge a file for which a merge driver of the user's own is set: Git runs the driver; this
/// engine declines by name, changes nothing and keeps the stash.
#[test]
fn a_stash_a_custom_driver_would_merge_is_declined_and_changes_nothing() {
    let lines: String = (1..=8).map(|n| format!("line {n}\n")).collect();
    let s = sides("rvs_apply_driver", &|d| {
        write(d, "a.txt", &lines);
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0 + 60, &["commit", "-q", "-m", "lines"]);
        stashed(d, &|d| write(d, "a.txt", &lines.replace("line 2", "line two")), false);
        write(d, "a.txt", &lines.replace("line 7", "line seven"));
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0 + 400, &["commit", "-q", "-m", "seven"]);
        git_ok(d, &["config", "merge.mine.driver", "echo DRIVER > %A"]);
        git_ok(d, &["config", "merge.default", "mine"]);
    });
    let (ce, ne) = (first(&s.command), first(&s.native));
    let git = oracle(T0 + 900).apply_stash(&location(&s.command), &ce, true, &Cancel::new());
    assert!(git.is_ok(), "{git:?}");
    assert_eq!(read(&s.command, "a.txt"), "DRIVER\n", "Git runs the driver");
    let before = dump::dump(&s.native, &s.native_root);
    let ours = native_dated(T0 + 900).apply_stash(&location(&s.native), &ne, true, &Cancel::new());
    let error = ours.expect_err("declined");
    assert!(sgd_core::unsupported(&error).is_some(), "{error:#}");
    assert!(error.to_string().contains("'a.txt'") && error.to_string().contains("'mine'"), "{error}");
    let after = dump::dump(&s.native, &s.native_root);
    assert_eq!(before, after, "something changed");
}

#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
