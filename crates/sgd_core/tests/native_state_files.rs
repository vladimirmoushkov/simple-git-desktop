//! A state file that another program holds when an operation is over: the operation is done, the file and what follows are
//! named, and Abort (or the next write) ends the display without taking anything back.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use sgd_core::native_write::set_failpoint;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use support::*;

/// `main` and `side` (two commits) leave a base; with `conflict` both change `a.txt`.
fn repository(name: &str, conflict: bool) -> (Sandbox, PathBuf) {
    let sandbox = Sandbox::new(name);
    let dir = sandbox.path("r");
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(&dir, &["config", "user.name", "Robin Example"]);
    git_ok(&dir, &["config", "user.email", "robin@example.com"]);
    let commit = |file: &str, text: &str, time: i64| {
        write(&dir, file, text);
        git_ok(&dir, &["add", "."]);
        git_dated_ok(&dir, T0 + time, &["commit", "-q", "-m", file]);
    };
    commit("a.txt", "base\n", 0);
    git_ok(&dir, &["switch", "-q", "-c", "side"]);
    commit("b.txt", "side\n", 100);
    commit(if conflict { "a.txt" } else { "c.txt" }, "side\n", 200);
    git_ok(&dir, &["switch", "-q", "main"]);
    commit(if conflict { "a.txt" } else { "m.txt" }, "main\n", 300);
    (sandbox, dir)
}

/// The removal of the state files `held` fails.
fn hold(held: &'static [&'static str]) {
    set_failpoint(Some(Box::new(move |step| {
        step.strip_prefix("state-file:").is_some_and(|name| held.contains(&name)).then_some(false)
    })));
}

fn in_progress(dir: &std::path::Path) -> Option<String> {
    native().status(&location(dir)).unwrap().operation
}

#[test]
fn what_stays_of_a_finished_merge_is_named_and_abort_keeps_the_merge() {
    let cases: [(&[&str], bool); 4] =
        [(&["MERGE_HEAD"], true), (&["MERGE_MSG"], false), (&["MERGE_MODE"], false), (&["MERGE_RR"], false)];
    for (held, shows) in cases {
        let case = format!("{held:?}");
        let (_sandbox, dir) = repository("state_files_merge", true);
        let (git, place, cancel) = (native_dated(T0 + 900), location(&dir), Cancel::new());
        git_ok(&dir, &["config", "rerere.enabled", "true"]);
        git_try(&dir, &["merge", "side"]);
        write(&dir, "a.txt", "both\n");
        git_ok(&dir, &["add", "a.txt"]);
        let seen = git.status(&place).unwrap();
        hold(held);
        let notes = git.commit_as_seen(&place, "joined", None, &seen, None, &cancel);
        set_failpoint(None);
        let notes = notes.unwrap_or_else(|error| panic!("{case}: {error:#}")).join("\n");
        assert!(notes.contains("The merge is done, but ") && notes.contains(held[0]), "{case}: {notes}");
        let made = head_id(&dir);
        assert_eq!(git_ok(&dir, &["rev-list", "--count", "--merges", "main"]).trim(), "1", "{case}");
        assert_eq!(in_progress(&dir).is_some(), shows, "{case}");
        assert_eq!(notes.contains("still shows as in progress"), shows, "{case}: {notes}");
        assert_eq!(notes.contains("run `git rerere clear` in a terminal"), held == ["MERGE_RR"], "{case}: {notes}");
        if shows {
            write(&dir, "b.txt", "mine since\n");
            let lost = git.count_lost_with_merge(&place).unwrap();
            assert!(lost.is_empty(), "{case}: {lost:?}");
            git.abort_merge(&place, &lost, None, &cancel).unwrap_or_else(|error| panic!("{case}: {error:#}"));
            assert_eq!(read(&dir, "b.txt"), "mine since\n", "{case}");
        }
        assert_eq!((head_id(&dir), in_progress(&dir)), (made, None), "{case}");
    }
}

#[test]
fn what_stays_of_a_finished_pick_is_named_and_abort_keeps_the_commits() {
    for (held, shows) in [(&["todo"] as &[&str], true), (&["head"], false), (&["sequencer"], false)] {
        let case = format!("{held:?}");
        let (_sandbox, dir) = repository("state_files_picks", true);
        let (git, place, cancel) = (native_dated(T0 + 900), location(&dir), Cancel::new());
        let ids = [branch_id(&dir, "side").unwrap(), git_ok(&dir, &["rev-parse", "side~1"]).trim().to_string()];
        let stopped = git.cherry_pick(&place, &ids, &Default::default(), None, &cancel).unwrap();
        assert!(stopped.stop.is_some(), "{stopped:?}");
        write(&dir, "a.txt", "both\n");
        git_ok(&dir, &["add", "a.txt"]);
        hold(held);
        let done = git.continue_cherry_pick(&place, None, &cancel);
        set_failpoint(None);
        let done = done.unwrap_or_else(|error| panic!("{case}: {error:#}"));
        let notes = done.notices.join("\n");
        assert!(
            done.stop.is_none() && notes.contains("The cherry-pick is done, but the leftover sequencer"),
            "{case}: {done:?}"
        );
        assert_eq!(notes.contains("still shows as in progress"), shows, "{case}: {notes}");
        assert_eq!(in_progress(&dir).is_some(), shows, "{case}");
        let made = head_id(&dir);
        if shows {
            git.abort_cherry_pick_noticing(&place, None, &cancel).unwrap_or_else(|error| panic!("{case}: {error:#}"));
        }
        assert_eq!((head_id(&dir), in_progress(&dir)), (made, None), "{case}");
        // the next cherry-pick of several goes on, whatever is left of the folder
        git_ok(&dir, &["reset", "-q", "--hard", "HEAD~2"]);
        let before = head_id(&dir);
        let next =
            git.cherry_pick(&place, &[ids[1].clone(), ids[0].clone()], &Default::default(), None, &cancel).unwrap();
        assert!(next.stop.is_some(), "{case}: {next:?}");
        git.abort_cherry_pick(&place, None, &cancel).unwrap();
        assert_eq!((head_id(&dir), in_progress(&dir)), (before, None), "{case}");
    }
}

/// The list stays and so does what tells Abort that the commits were made by the pick: an Abort would take them back.
#[test]
fn a_finished_pick_that_abort_would_undo_says_not_to_choose_it() {
    let (_sandbox, dir) = repository("state_files_abort_would_undo", true);
    let (git, place, cancel) = (native_dated(T0 + 900), location(&dir), Cancel::new());
    let ids = [branch_id(&dir, "side").unwrap(), git_ok(&dir, &["rev-parse", "side~1"]).trim().to_string()];
    let stopped = git.cherry_pick(&place, &ids, &Default::default(), None, &cancel).unwrap();
    assert!(stopped.stop.is_some(), "{stopped:?}");
    write(&dir, "a.txt", "both\n");
    git_ok(&dir, &["add", "a.txt"]);
    hold(&["todo", "abort-safety"]);
    let done = git.continue_cherry_pick(&place, None, &cancel);
    set_failpoint(None);
    let notes = done.unwrap().notices.join("\n");
    assert!(notes.contains("Do not choose Abort: it would take the commits back."), "{notes}");
    assert!(notes.contains("delete the folder ") && notes.contains("sequencer"), "{notes}");
}

/// Git 2.56.1 says "could not remove '.git/sequencer'" and fails then, with the files and HEAD taken back.
#[test]
fn what_stays_of_an_aborted_pick_is_named_and_the_next_abort_ends_it() {
    let held: [(&[&str], &str, bool); 5] = [
        (&["todo"], "sequencer/todo", true),
        (&["todo", "abort-safety"], "sequencer/todo, sequencer/abort-safety", true),
        (&["head"], "sequencer/head", false),
        (&["sequencer"], "sequencer", false),
        (&["MERGE_MSG"], "MERGE_MSG", false),
    ];
    for (held, named, shows) in held {
        // (`moved`: the person made a commit since, which Abort keeps)
        for moved in [false, true] {
            if moved && held == ["MERGE_MSG"] {
                continue;
            }
            let case = format!("{held:?} moved {moved}");
            let (_sandbox, dir) = repository("state_files_abort", true);
            let (git, place, cancel) = (native_dated(T0 + 900), location(&dir), Cancel::new());
            let ids = [git_ok(&dir, &["rev-parse", "side~1"]).trim().to_string(), branch_id(&dir, "side").unwrap()];
            let mut then = head_id(&dir);
            let stopped = git.cherry_pick(&place, &ids, &Default::default(), None, &cancel).unwrap();
            assert!(stopped.stop.is_some() && head_id(&dir) != then, "{case}: {stopped:?}");
            if moved {
                git_ok(&dir, &["checkout", "-q", "--ours", "a.txt"]);
                git_ok(&dir, &["add", "a.txt"]);
                std::fs::remove_file(dir.join(".git/CHERRY_PICK_HEAD")).unwrap();
                git_dated_ok(&dir, T0 + 800, &["commit", "-q", "--allow-empty", "-m", "by hand"]);
                then = head_id(&dir);
            }
            hold(held);
            let notes = git.abort_cherry_pick_noticing(&place, None, &cancel);
            set_failpoint(None);
            let notes = notes.unwrap_or_else(|error| panic!("{case}: {error:#}")).join("\n");
            let wanted = format!("The abort of the cherry-pick is done, but the leftover {named} could not be removed");
            assert!(notes.contains(&wanted), "{case}: {notes}");
            assert_eq!(notes.contains("seem to have moved HEAD"), moved, "{case}: {notes}");
            assert_eq!(notes.contains("still shows as in progress"), shows, "{case}: {notes}");
            assert!(!notes.contains("take the commits back"), "{case}: {notes}");
            assert_eq!((head_id(&dir), in_progress(&dir).is_some()), (then.clone(), shows), "{case}");
            if shows {
                write(&dir, "b.txt", "mine since\n");
                git.abort_cherry_pick(&place, None, &cancel).unwrap_or_else(|error| panic!("{case}: {error:#}"));
                assert_eq!(read(&dir, "b.txt"), "mine since\n", "{case}");
            }
            assert_eq!((head_id(&dir), in_progress(&dir)), (then, None), "{case}");
        }
    }
}

/// Several commits are picked without committing, the message cannot be written, and neither can the list: what the person
/// reads fits what shows, and following it keeps everything.
#[test]
fn a_list_that_could_not_be_written_and_stays_is_told_with_the_way_out() {
    // (what fails, whether the cherry-pick was gone on with, what is said)
    let cases: [(&[&str], bool, &str); 4] = [
        (&["pick:sequencer-abort-safety"], false, "do not show as a cherry-pick. Commit them"),
        (&["pick:sequencer-abort-safety", "state-file:head"], false, "Commit them and delete the folder "),
        (
            &["pick:sequencer-abort-safety", "state-file:todo"],
            false,
            "Commit them first. The app still shows a cherry-pick after that: choose Abort then, it only clears",
        ),
        (
            &["pick:sequencer-todo"],
            true,
            "Commit them first. The app still shows a cherry-pick after that: choose Abort then, it only clears",
        ),
    ];
    for (fails, goes_on, said) in cases {
        let case = format!("{fails:?} {goes_on}");
        let (_sandbox, dir) = repository("state_files_list", true);
        git_ok(&dir, &["switch", "-q", "side"]);
        write(&dir, "a.txt", "side again\n");
        git_dated_ok(&dir, T0 + 400, &["commit", "-q", "-a", "-m", "again"]);
        git_ok(&dir, &["switch", "-q", "main"]);
        let (git, place, cancel) = (native_dated(T0 + 900), location(&dir), Cancel::new());
        let id = |name: &str| git_ok(&dir, &["rev-parse", name]).trim().to_string();
        let ids = [id("side~1"), id("side")];
        let how = sgd_core::CherryPickOptions { record_origin: false, no_commit: true, mainline: None };
        let resolve = |text: &str| {
            write(&dir, "a.txt", text);
            git_ok(&dir, &["add", "a.txt"]);
            git_dated_ok(&dir, T0 + 950, &["commit", "-q", "-m", text.trim()]);
        };
        if goes_on {
            let stopped = git.cherry_pick(&place, &ids, &how, None, &cancel).unwrap();
            assert!(stopped.stop.is_some(), "{case}: {stopped:?}");
            resolve("one\n");
        }
        // a folder in the place of the message, from the moment the files are written
        let _ = std::fs::remove_file(dir.join(".git/MERGE_MSG"));
        let message = dir.join(".git/MERGE_MSG/x");
        set_failpoint(Some(Box::new(move |step| {
            if step.starts_with("worktree:") {
                std::fs::create_dir_all(&message).unwrap();
            }
            fails.contains(&step).then_some(false)
        })));
        let result = match goes_on {
            true => git.continue_cherry_pick(&place, None, &cancel),
            false => git.cherry_pick(&place, &ids, &how, None, &cancel),
        };
        set_failpoint(None);
        let error = result.expect_err(&case).to_string();
        assert!(error.contains("in the files and staged") && error.contains(said), "{case}: {error}");
        let shows = said.contains("choose Abort");
        assert_eq!(in_progress(&dir).is_some(), shows, "{case}: {error}");
        assert_eq!(
            dir.join(".git/sequencer").exists(),
            !said.contains("do not show as a cherry-pick. Commit"),
            "{case}"
        );
        std::fs::remove_dir_all(dir.join(".git/MERGE_MSG")).unwrap();
        resolve("two\n");
        let made = head_id(&dir);
        if in_progress(&dir).is_some() {
            git.abort_cherry_pick(&place, None, &cancel).unwrap_or_else(|error| panic!("{case}: {error:#}"));
        }
        assert_eq!((head_id(&dir), in_progress(&dir), read(&dir, "a.txt")), (made, None, "two\n".into()), "{case}");
    }
}

const OF_A_SEQUENCE: [&str; 4] = ["todo", "abort-safety", "head", "opts"];

/// A folder link (a junction on Windows).
fn link_folder(link: &Path, target: &Path) {
    #[cfg(windows)]
    {
        // (`mklink` takes what follows a slash for a switch)
        let [link, target] = [link, target].map(|path| path.to_str().unwrap().replace('/', "\\"));
        let made =
            std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(link).arg(target).output().unwrap();
        assert!(made.status.success(), "{made:?}");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

fn all_in(folder: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut found = BTreeMap::new();
    let mut open = vec![folder.to_path_buf()];
    while let Some(next) = open.pop() {
        for entry in std::fs::read_dir(&next).unwrap() {
            let path = entry.unwrap().path();
            let is_folder = path.is_dir();
            found.insert(path.clone(), (!is_folder).then(|| std::fs::read(&path).unwrap()));
            if is_folder {
                open.push(path);
            }
        }
    }
    found
}

/// How the state files of the sequence come to be behind links.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Behind {
    /// `sequencer` is a link to a folder with them.
    Files,
    /// `sequencer` is a link to a folder with folders of their names.
    Folders,
    /// `sequencer` is a folder, and each of them a link to a folder.
    Entries,
}

fn put_behind_links(git_dir: &Path, outside: &Path, how: Behind, opts_too: bool) {
    let sequencer = git_dir.join("sequencer");
    if how == Behind::Files {
        std::fs::rename(&sequencer, outside).unwrap();
        if opts_too {
            let _ = std::fs::remove_file(outside.join("opts"));
            std::fs::create_dir_all(outside.join("opts")).unwrap();
            std::fs::write(outside.join("opts/x"), "keep").unwrap();
        }
    } else {
        if sequencer.exists() {
            std::fs::remove_dir_all(&sequencer).unwrap();
        }
        for name in OF_A_SEQUENCE {
            std::fs::create_dir_all(outside.join(name)).unwrap();
            std::fs::write(outside.join(name).join("x"), "keep").unwrap();
        }
    }
    std::fs::write(outside.join("mine"), "keep").unwrap();
    if how == Behind::Entries {
        std::fs::create_dir_all(&sequencer).unwrap();
        OF_A_SEQUENCE.iter().for_each(|name| link_folder(&sequencer.join(name), &outside.join(name)));
    } else {
        link_folder(&sequencer, outside);
    }
}

/// A known difference: Git 2.56.1 empties the folder behind such a link, with what is not its own, then says "could not remove
/// '.git/sequencer'" and fails.
#[test]
fn nothing_goes_behind_a_link_in_the_place_of_the_sequencer_folder() {
    let mut wrong = Vec::new();
    for what in ["continue", "skip", "abort", "abort, moved", "withdraw"] {
        for how in [Behind::Files, Behind::Folders, Behind::Entries] {
            // (an Abort that takes nothing back reads the files and has no step between; a list that was not begun has no files)
            if what == "abort, moved" && how != Behind::Files || what == "withdraw" && how != Behind::Folders {
                continue;
            }
            let case = format!("{what} {how:?}");
            let (sandbox, dir) = repository("state_files_links", true);
            let (git, place, cancel) = (native_dated(T0 + 900), location(&dir), Cancel::new());
            let ids = [git_ok(&dir, &["rev-parse", "side~1"]).trim().to_string(), branch_id(&dir, "side").unwrap()];
            let outside = sandbox.path("outside");
            let git_dir = dir.join(".git");
            if what != "withdraw" {
                let stopped = git.cherry_pick(&place, &ids, &Default::default(), None, &cancel).unwrap();
                assert!(stopped.stop.is_some(), "{case}: {stopped:?}");
            }
            if what == "continue" {
                write(&dir, "a.txt", "both\n");
                git_ok(&dir, &["add", "a.txt"]);
            }
            if what == "abort, moved" {
                git_ok(&dir, &["checkout", "-q", "--ours", "a.txt"]);
                git_ok(&dir, &["add", "a.txt"]);
                std::fs::remove_file(git_dir.join("CHERRY_PICK_HEAD")).unwrap();
                git_dated_ok(&dir, T0 + 800, &["commit", "-q", "--allow-empty", "-m", "by hand"]);
            }
            let was = Rc::new(RefCell::new(None));
            let at = match what {
                _ if how == Behind::Files => "",
                "continue" => "commit:object",
                "withdraw" => "pick:sequencer-opts",
                _ => "abort:settled",
            };
            if at.is_empty() {
                put_behind_links(&git_dir, &outside, how, what.starts_with("abort"));
                *was.borrow_mut() = Some(all_in(&outside));
            }
            let (note, behind, target) = (was.clone(), outside.clone(), git_dir.clone());
            set_failpoint(Some(Box::new(move |step| {
                if what == "withdraw" && step.starts_with("worktree:") {
                    std::fs::create_dir_all(target.join("MERGE_MSG/x")).unwrap();
                }
                if step == at && note.borrow().is_none() {
                    put_behind_links(&target, &behind, how, false);
                    *note.borrow_mut() = Some(all_in(&behind));
                }
                None
            })));
            let notes = match what {
                "continue" => git.continue_cherry_pick(&place, None, &cancel).map(|done| done.notices),
                "skip" => git.skip_cherry_pick(&place, None, &cancel).map(|done| done.notices),
                "withdraw" => {
                    let how = sgd_core::CherryPickOptions { record_origin: false, no_commit: true, mainline: None };
                    git.cherry_pick(&place, &ids, &how, None, &cancel).map(|done| done.notices)
                }
                _ => git.abort_cherry_pick_noticing(&place, None, &cancel),
            };
            set_failpoint(None);
            let was = was.borrow_mut().take().unwrap_or_else(|| panic!("{case}: no links: {notes:?}"));
            let is = all_in(&outside);
            if is != was {
                let gone: Vec<_> =
                    was.keys().filter(|path| !is.contains_key(*path)).filter_map(|p| p.file_name()).collect();
                wrong.push(format!("{case}: {gone:?} went outside, {} of {} are left", is.len(), was.len()));
                continue;
            }
            assert!(git_dir.join("sequencer").symlink_metadata().is_err(), "{case}: {notes:?}");
            if what == "withdraw" {
                let error = notes.expect_err(&case).to_string();
                assert!(error.contains("do not show as a cherry-pick. Commit them"), "{case}: {error}");
                continue;
            }
            let notes = notes.unwrap_or_else(|error| panic!("{case}: {error:#}")).join("\n");
            assert!(!notes.contains("could not be removed"), "{case}: {notes}");
            assert_eq!(in_progress(&dir), None, "{case}");
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Git starts no cherry-pick of several commits where `sequencer` is there; the app does, but writes nothing behind a link.
#[test]
fn several_commits_are_not_picked_through_a_link_in_the_place_of_the_sequencer_folder() {
    let (sandbox, dir) = repository("state_files_start", true);
    let outside = sandbox.path("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("opts"), "keep").unwrap();
    link_folder(&dir.join(".git/sequencer"), &outside);
    let (was, head) = (all_in(&outside), head_id(&dir));
    let ids = [git_ok(&dir, &["rev-parse", "side~1"]).trim().to_string(), branch_id(&dir, "side").unwrap()];
    let by_git = git_try(&dir, &["cherry-pick", &ids[0], &ids[1]]);
    assert!(!by_git.ok() && by_git.text().contains("could not create sequencer directory"), "{}", by_git.text());
    let error = native_dated(T0 + 900).cherry_pick(&location(&dir), &ids, &Default::default(), None, &Cancel::new());
    let error = error.expect_err("refused").to_string();
    assert!(error.contains("could not create sequencer directory") && error.contains("Remove the link"), "{error}");
    assert_eq!((all_in(&outside), head_id(&dir)), (was, head));
    assert_eq!(git_ok(&dir, &["status", "--porcelain"]), "");
}
