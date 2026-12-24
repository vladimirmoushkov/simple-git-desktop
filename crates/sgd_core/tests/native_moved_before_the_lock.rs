//! A reference that another program makes or moves after the fetch has looked and before it writes. What was decided for the old
//! value is not written over the new one. Git's fetch refuses a branch that moved and overwrites a branch or a tag that
//! appeared; here all of them stay (a known difference). The other program is the `reference-transaction` hook, which runs just
//! between the look and the write, or, without a hook, the step before the write.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use sgd_core::native_write::set_failpoint;
use std::path::{Path, PathBuf};
use support::*;

const PLACES: [(&str, &str); 3] =
    [("appears", "refs/remotes/origin/new"), ("moves", "refs/remotes/origin/main"), ("tag appears", "refs/tags/t")];

/// A server with a new commit, a new branch and a new tag, and a clone of the state before; the commit that somebody else
/// puts in the clone.
fn behind(sandbox: &Sandbox) -> (PathBuf, String) {
    let (server, clone) = (sandbox.path("server"), sandbox.path("clone"));
    std::fs::create_dir_all(&server).unwrap();
    git_ok(&server, &["init", "-q", "--initial-branch=main"]);
    write(&server, "f", "one\n");
    git_ok(&server, &["add", "f"]);
    git_dated_ok(&server, T0, &["commit", "-q", "-m", "one"]);
    git_ok(server.parent().unwrap(), &["clone", "-q", "server", "clone"]);
    write(&server, "f", "two\n");
    git_dated_ok(&server, T0 + 60, &["commit", "-q", "-a", "-m", "two"]);
    git_ok(&server, &["branch", "new"]);
    git_ok(&server, &["tag", "t"]);
    let other = git_dated_ok(&clone, T0 + 90, &["commit-tree", "-m", "somebody else's", "HEAD^{tree}"]);
    (clone, other.trim().to_string())
}

/// A hook that writes the reference in the first `state` it hears of.
fn hook(clone: &Path, state: &str, name: &str, id: &str) {
    let file = clone.join(".git/hooks/reference-transaction");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let text = format!(
        "#!/bin/sh\nif [ \"$1\" = {state} ] && [ ! -e .git/done ]; then\n: > .git/done\nmkdir -p \"$(dirname .git/{name})\"\n\
         echo {id} > .git/{name}\nfi\nexit 0\n"
    );
    std::fs::write(&file, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn ours(clone: &Path, pull: bool) -> Result<(), String> {
    let (git, at) = (native(), location(clone));
    if pull {
        git.pull_with_progress(&at, None, &Cancel::new(), None).map(|_| ())
    } else {
        git.fetch(&at, &Cancel::new(), None)
    }
    .map_err(|error| format!("{error:#}"))
}

#[test]
fn what_appears_or_moves_while_the_hook_runs_is_not_overwritten() {
    for state in ["preparing", "prepared"] {
        for (what, name) in PLACES {
            for pull in [false, true] {
                let case = format!("{what}, in {state}, pull {pull}");
                let sandbox = Sandbox::new("moved_hook");
                let (clone, other) = behind(&sandbox);
                hook(&clone, state, name, &other);
                let error = ours(&clone, pull).expect_err(&case);
                assert!(clone.join(".git/done").exists(), "{case}: the hook wrote");
                assert!(error.contains(&format!("cannot lock ref '{name}'")), "{case}: {error}");
                assert_eq!(git_ok(&clone, &["rev-parse", name]).trim(), other, "{case}");
                if !pull {
                    // (all or nothing)
                    for (_, rest) in PLACES.iter().filter(|(_, place)| *place != name) {
                        let now = git_try(&clone, &["rev-parse", "--verify", "-q", rest]);
                        let old = git_ok(&clone, &["rev-parse", "main"]);
                        assert!(!now.ok() || now.stdout == old, "{case}: {rest} was written");
                    }
                }
            }
        }
    }
}

/// A lock file that a killed program left: Git and the engine stop, write nothing in an atomic fetch, leave the file, and say
/// that it exists.
#[test]
fn a_lock_file_that_was_left_stops_the_fetch_and_is_named() {
    for with_a_hook in [false, true] {
        for who in ["git", "fetch", "pull"] {
            let case = format!("{who}, hook {with_a_hook}");
            let sandbox = Sandbox::new("lock_left");
            let (clone, _) = behind(&sandbox);
            if with_a_hook {
                hook(&clone, "never", "refs/heads/none", "none");
            }
            let before = git_ok(&clone, &["for-each-ref"]);
            write(&clone, ".git/refs/remotes/origin/new.lock", "");
            let said = if who == "git" {
                let done = git_try(&clone, &["fetch", "--atomic"]);
                assert!(!done.ok(), "{case}");
                done.text()
            } else {
                ours(&clone, who == "pull").expect_err(&case)
            };
            assert!(said.contains("new.lock") && said.to_lowercase().contains("file exists"), "{case}: {said}");
            assert!(clone.join(".git/refs/remotes/origin/new.lock").exists(), "{case}");
            if who != "pull" {
                assert_eq!(git_ok(&clone, &["for-each-ref"]), before, "{case}");
            }
        }
    }
}

#[test]
fn git_refuses_the_branch_that_moved_and_overwrites_what_appeared() {
    if !git_announces_preparing() {
        return;
    }
    for (what, name) in PLACES {
        let sandbox = Sandbox::new("moved_git");
        let (clone, other) = behind(&sandbox);
        hook(&clone, "preparing", name, &other);
        let done = git_try(&clone, &["fetch", "--atomic"]);
        let kept = git_ok(&clone, &["rev-parse", name]).trim() == other;
        assert_eq!((done.ok(), kept), (what != "moves", what == "moves"), "{what}: {}", done.text());
    }
}

/// Without a hook the decision itself is made under the lock, with the value the reference has then: a branch that is no
/// ancestor and a tag are refused by a refspec without `+`.
#[test]
fn without_a_hook_what_appears_or_moves_before_the_lock_is_judged_as_it_is_then() {
    for (what, name) in PLACES {
        for pull in [false, true] {
            let case = format!("{what}, pull {pull}");
            let sandbox = Sandbox::new("moved_no_hook");
            let (clone, other) = behind(&sandbox);
            git_ok(&clone, &["config", "remote.origin.fetch", "refs/heads/*:refs/remotes/origin/*"]);
            let (file, id) = (clone.join(".git").join(name), other.clone());
            set_failpoint(Some(Box::new(move |step: &str| {
                if step == "fetch:references" {
                    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                    std::fs::write(&file, format!("{id}\n")).unwrap();
                }
                None
            })));
            let answer = ours(&clone, pull);
            set_failpoint(None);
            assert_eq!(git_ok(&clone, &["rev-parse", name]).trim(), other, "{case}: {answer:?}");
            answer.expect_err(&case);
        }
    }
}
