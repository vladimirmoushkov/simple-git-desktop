//! A push that arrived, and a repository that cannot note it: `refs/remotes/origin/main` is locked, its folder is read-only,
//! the disk is full. Git writes an `error:` line and ends well. So does the engine: the push is no failure, and what is not
//! noted is said beside it, because the person would go on seeing the commits as not pushed. The next fetch puts it right.

mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::{Cancel, Git, Progress};
use std::path::{Path, PathBuf};
use std::time::Duration;
use support::*;

const NOTE: &str = ".git/refs/remotes/origin/main";

/// A server and a clone of it on `main`, which is one commit ahead.
struct Side {
    server: PathBuf,
    clone: PathBuf,
}

impl Side {
    fn new(sandbox: &Sandbox, name: &str) -> Side {
        let (server, clone) = (sandbox.path(&format!("{name}.git")), sandbox.path(name));
        std::fs::create_dir_all(&clone).unwrap();
        git_ok(&clone, &["init", "-q", "--initial-branch=main"]);
        for (key, value) in [("user.name", COMMITTER.0), ("user.email", COMMITTER.1), ("core.logAllRefUpdates", "true")]
        {
            git_ok(&clone, &["config", key, value]);
        }
        let side = Side { server, clone };
        side.commit("one", T0);
        git_ok(&side.clone, &["init", "-q", "--bare", "--initial-branch=main", side.server.to_str().unwrap()]);
        git_ok(&side.clone, &["remote", "add", "origin", &format!("../{name}.git")]);
        git_ok(&side.clone, &["push", "-q", "--set-upstream", "origin", "main"]);
        side.commit("two", T0 + 60);
        side
    }

    fn commit(&self, text: &str, time: i64) {
        write(&self.clone, "a.txt", text);
        git_ok(&self.clone, &["add", "a.txt"]);
        git_dated_ok(&self.clone, time, &["commit", "-q", "-m", text]);
    }

    fn here(&self) -> String {
        head_id(&self.clone)
    }

    fn there(&self, branch: &str) -> String {
        git_ok(&self.server, &["rev-parse", branch]).trim().to_string()
    }

    /// What the clone has noted of the server's `main`; none when it cannot be read.
    fn noted(&self) -> Option<String> {
        let out = git_try(&self.clone, &["rev-parse", "--verify", "-q", "refs/remotes/origin/main^{commit}"]);
        out.ok().then(|| out.stdout.trim().to_string())
    }

    fn push(&self, git: &Git, branch: &str, first: Option<&str>) -> Vec<String> {
        let at = location(&self.clone);
        git.push_noticing(&at, branch, first, None, &Cancel::new(), None).unwrap_or_else(|error| panic!("{error:#}"))
    }
}

type Change = fn(&Path);

/// What stands in the way: how it comes, what Git and we say of it, and how it goes.
const WAYS: &[(&str, Change, &str, Change)] = &[
    (
        "locked",
        |clone| std::fs::write(clone.join(format!("{NOTE}.lock")), "").unwrap(),
        "origin/main (refs/remotes/origin/main.lock exists)",
        |clone| std::fs::remove_file(clone.join(format!("{NOTE}.lock"))).unwrap(),
    ),
    (
        "damaged",
        |clone| std::fs::write(clone.join(NOTE), "nothing\n").unwrap(),
        "refs/remotes/origin/main cannot be read",
        |clone| std::fs::remove_file(clone.join(NOTE)).unwrap(),
    ),
    #[cfg(unix)]
    ("a folder that is read-only", |clone| set_mode(clone, 0o555), "Permission denied", |clone| set_mode(clone, 0o755)),
    // (a file of the system that takes nothing, in the place of the reflog)
    #[cfg(target_os = "linux")]
    (
        "a full disk",
        |clone| {
            let log = clone.join(".git/logs/refs/remotes/origin/main");
            std::fs::remove_file(&log).unwrap();
            std::os::unix::fs::symlink("/dev/full", log).unwrap();
        },
        "No space left on device",
        |clone| std::fs::remove_file(clone.join(".git/logs/refs/remotes/origin/main")).unwrap(),
    ),
];

#[cfg(unix)]
fn set_mode(clone: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let folder = clone.join(".git/refs/remotes/origin");
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn a_push_that_cannot_be_noted_here_goes_well_and_says_so() {
    allow_folders();
    let mut wrong = Vec::new();
    for (way, comes, words, goes) in WAYS {
        let sandbox = Sandbox::new("push_notes");
        let (theirs, ours) = (Side::new(&sandbox, "git"), Side::new(&sandbox, "ours"));
        comes(&theirs.clone);
        let out = git_try(&theirs.clone, &["push", "origin", "main"]);
        evidence("push notes", format!("{way}: Git {}", scrub(&out.text())));
        assert!(
            out.ok() && out.stderr.contains("error: update_ref failed for ref 'refs/remotes/origin/main'"),
            "{way}"
        );
        assert_eq!(theirs.there("main"), theirs.here(), "{way}");

        comes(&ours.clone);
        let before = ours.noted();
        let said = ours.push(&native(), "main", None);
        evidence("push notes", format!("{way}: ours {}", scrub(&said.join(" | "))));
        assert_eq!(ours.there("main"), ours.here(), "{way}");
        assert_eq!((ours.noted(), theirs.noted()), (before.clone(), before), "{way}: it is not ours to repair");
        let is_right = said.len() == 1
            && said[0].starts_with("The push arrived, but this repository could not note it for origin/main (")
            && said[0].contains(words)
            && said[0].ends_with("). Fetch when that is over; until then the commits are shown as not pushed")
            && !said[0].contains(['\n', '\u{0}']);
        if !is_right {
            wrong.push(format!("{way}: {said:?}"));
        }
        goes(&theirs.clone);
        // the same push again: there is nothing to send, and it is still not noted
        if ours.push(&native(), "main", None) != said {
            wrong.push(format!("{way}: the second push says something else"));
        }
        goes(&ours.clone);
        native().fetch(&location(&ours.clone), &Cancel::new(), None).unwrap();
        assert_eq!(ours.noted(), Some(ours.here()), "{way}: a fetch puts it right");
        // now it is noted, and a lock is no news
        comes(&ours.clone);
        let said = ours.push(&native(), "main", None);
        if *way != "damaged" && !said.is_empty() {
            wrong.push(format!("{way}: nothing is left open, and it says {said:?}"));
        }
        goes(&ours.clone);
        assert_eq!(ours.push(&native(), "main", None), Vec::<String>::new(), "{way}");
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The lock of a program that is done a moment later is waited for.
#[test]
fn a_lock_that_goes_away_is_waited_for() {
    allow_folders();
    let sandbox = Sandbox::new("push_notes_wait");
    let side = Side::new(&sandbox, "ours");
    let lock = side.clone.join(format!("{NOTE}.lock"));
    std::fs::write(&lock, "").unwrap();
    let at = location(&side.clone);
    // (it goes 300 ms after the push began to send)
    let begun = std::sync::Once::new();
    let progress = |progress: Progress| {
        if progress.phase == "Writing objects" {
            let lock = lock.clone();
            begun.call_once(|| {
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(300));
                    std::fs::remove_file(lock).unwrap();
                });
            });
        }
    };
    let said = native().push_noticing(&at, "main", None, Some(&progress), &Cancel::new(), None).unwrap();
    assert!(begun.is_completed());
    assert_eq!((said, side.noted()), (Vec::new(), Some(side.here())));
}

/// Two settings and the reference, as a branch is published.
#[test]
fn a_published_branch_says_it_too() {
    allow_folders();
    let sandbox = Sandbox::new("push_notes_publish");
    let side = Side::new(&sandbox, "ours");
    git_ok(&side.clone, &["branch", "-q", "topic"]);
    let git = side.clone.join(".git");
    let locks = [git.join("config.lock"), git.join("refs/remotes/origin/topic.lock")];
    for lock in &locks {
        std::fs::write(lock, "").unwrap();
    }
    let said = side.push(&native(), "topic", Some("origin"));
    evidence("push notes", format!("publish: {said:?}"));
    assert_eq!(
        said,
        [
            "The push arrived, but this repository could not note it for origin/topic (refs/remotes/origin/topic.lock \
             exists). Fetch when that is over; until then the commits are shown as not pushed",
            "topic was pushed, but its upstream was not saved: another program is using this repository (config.lock \
             exists). Publish it again to save it",
        ]
    );
    assert_eq!(side.there("topic"), side.here());
    for lock in &locks {
        std::fs::remove_file(lock).unwrap();
    }
    assert_eq!(side.push(&native(), "topic", Some("origin")), Vec::<String>::new());
    assert_eq!(git_ok(&side.clone, &["rev-parse", "--abbrev-ref", "topic@{upstream}"]).trim(), "origin/topic");
}

/// A branch that is replaced on the server. The same once more asks for the commit that the server had before: as with Git that
/// is no hindrance where the server has the new one already, with tags beside the branch and without. For any other commit it
/// is one.
#[test]
fn a_rewritten_branch_says_it_too_and_can_be_rewritten_again() {
    allow_folders();
    for with_tags in [false, true] {
        let sandbox = Sandbox::new("push_notes_rewrite");
        let (theirs, ours) = (Side::new(&sandbox, "git"), Side::new(&sandbox, "ours"));
        let lock = format!("{NOTE}.lock");
        let old = ours.here();
        assert_eq!(theirs.here(), old);
        for side in [&theirs, &ours] {
            git_ok(&side.clone, &["push", "-q", "origin", "main"]);
            git_ok(&side.clone, &["config", "push.followTags", if with_tags { "true" } else { "false" }]);
            git_dated_ok(&side.clone, T0 + 120, &["commit", "-q", "--amend", "-m", "two, in other words"]);
            write(&side.clone, &lock, "");
        }
        let (at, cancel) = (location(&ours.clone), Cancel::new());
        let engine = native();
        let rewrite = || sgd_core::RemoteRewrite {
            expected_remote_commit: old.clone(),
            ..engine.prepare_remote_rewrite(&at, "main", &ours.here(), &cancel).unwrap()
        };
        let first = rewrite();
        let by_git = || {
            let lease = format!("--force-with-lease=refs/heads/main:{old}");
            git_try(&theirs.clone, &["push", "--porcelain", &lease, "origin", "main:refs/heads/main"])
        };
        let tag = |name: &str| {
            for side in [&theirs, &ours] {
                git_dated_ok(&side.clone, T0 + 130, &["tag", "-a", "-m", name, name]);
            }
        };
        for (time, tagged) in [("the first", "v1"), ("the same again", "v2")] {
            tag(tagged);
            let out = by_git();
            assert!(out.ok() && out.stderr.contains("update_ref failed"), "{time}: {}", out.text());
            let said = engine.rewrite_remote_noticing(&at, &first, None, &cancel, None).unwrap();
            evidence("push notes", format!("rewrite, tags {with_tags}, {time}: {said:?}"));
            assert!(
                said.len() == 1 && said[0].contains("origin/main (refs/remotes/origin/main.lock exists)"),
                "{time}: {said:?}"
            );
        }
        for side in [&theirs, &ours] {
            std::fs::remove_file(side.clone.join(&lock)).unwrap();
        }
        tag("v3");
        assert!(by_git().ok());
        assert_eq!(
            engine.rewrite_remote_noticing(&at, &first, None, &cancel, None).unwrap(),
            Vec::<String>::new(),
            "without the lock"
        );
        for side in [&theirs, &ours] {
            assert_eq!((side.there("main"), side.noted()), (side.here(), Some(side.here())));
            git_dated_ok(&side.clone, T0 + 180, &["commit", "-q", "--amend", "-m", "two, in still other words"]);
        }
        tag("v4");
        let out = by_git();
        assert!(!out.ok() && out.text().contains("(stale info)"), "{}", out.text());
        let refused = engine.rewrite_remote_noticing(&at, &rewrite(), None, &cancel, None).unwrap_err();
        assert!(format!("{refused:#}").contains("(stale info)"), "{refused:#}");
        let tags = |side: &Side| git_ok(&side.server, &["tag", "--list"]);
        assert_eq!(tags(&ours), tags(&theirs));
        assert_eq!(tags(&ours).lines().count(), if with_tags { 4 } else { 0 });
        assert_eq!(ours.there("main"), ours.noted().unwrap(), "the other commit stayed here");
    }
}

/// Tags that go with the branch and are noted by a rule of the person: each has a reference of its own, and the first few are
/// named.
#[test]
fn of_many_references_the_first_few_are_named() {
    allow_folders();
    let sandbox = Sandbox::new("push_notes_many");
    let side = Side::new(&sandbox, "ours");
    git_ok(&side.clone, &["config", "--add", "remote.origin.fetch", "+refs/tags/*:refs/remotes/origin/tags/*"]);
    git_ok(&side.clone, &["config", "push.followTags", "true"]);
    let folder = side.clone.join(".git/refs/remotes/origin/tags");
    std::fs::create_dir_all(&folder).unwrap();
    for name in ["v1", "v2", "v3", "v4"] {
        git_dated_ok(&side.clone, T0 + 70, &["tag", "-a", "-m", name, name]);
        std::fs::write(folder.join(format!("{name}.lock")), "").unwrap();
    }
    let said = side.push(&native(), "main", None);
    evidence("push notes", format!("many: {said:?}"));
    let named =
        ["v1", "v2", "v3"].map(|name| format!("origin/tags/{name} (refs/remotes/origin/tags/{name}.lock exists)"));
    let wanted = format!(
        "The push arrived, but this repository could not note it for {} and 1 more. Fetch when that is over; until then the \
         commits are shown as not pushed",
        named.join(", ")
    );
    assert_eq!(said, [wanted]);
    assert_eq!(side.noted(), Some(side.here()), "the branch itself went");
    assert_eq!(git_ok(&side.server, &["tag", "--list"]).lines().count(), 4);
}
