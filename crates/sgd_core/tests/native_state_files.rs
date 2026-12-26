//! A state file that another program holds when an operation is over: the operation is done, the file and what follows are
//! named, and Abort (or the next write) ends the display without taking anything back.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use sgd_core::native_write::set_failpoint;
use std::path::PathBuf;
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
    for (held, shows) in [(&["MERGE_HEAD"] as &[&str], true), (&["MERGE_MSG"], false), (&["MERGE_MODE"], false)] {
        let case = format!("{held:?}");
        let (_sandbox, dir) = repository("state_files_merge", true);
        let (git, place, cancel) = (native_dated(T0 + 900), location(&dir), Cancel::new());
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
        assert!(done.stop.is_none() && notes.contains("The cherry-pick is done, but sequencer"), "{case}: {done:?}");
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
