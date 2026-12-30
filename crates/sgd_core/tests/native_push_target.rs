//! A push of a branch that follows a branch of another name, or whose push settings name another remote: what
//! `Git::push_plan` says to ask about, and the places `Git::push_to_noticing` can send it, beside `git push`.

mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::{Cancel, PushPlan, PushQuestion, PushTarget};
use std::path::PathBuf;
use support::*;

/// A server, a second one (`fork`), and a checkout on `feature`, which follows the server's `main` and is one commit ahead.
struct Side {
    root: PathBuf,
    work: PathBuf,
}

impl Side {
    fn new(sandbox: &Sandbox, name: &str) -> Side {
        let root = sandbox.path(name);
        let work = root.join("work");
        std::fs::create_dir_all(&work).unwrap();
        git_ok(&work, &["init", "-q", "--initial-branch=main"]);
        for (key, value) in [("user.name", COMMITTER.0), ("user.email", COMMITTER.1), ("core.logAllRefUpdates", "true")]
        {
            git_ok(&work, &["config", key, value]);
        }
        let side = Side { root, work };
        side.commit("base", T0);
        for server in ["server", "fork"] {
            git_ok(&side.work, &["init", "-q", "--bare", "--initial-branch=main", &format!("../{server}.git")]);
        }
        side.git(&["remote", "add", "origin", "../server.git"]);
        side.git(&["push", "-q", "origin", "main"]);
        side.git(&["switch", "-q", "-c", "feature", "--track", "origin/main"]);
        side.commit("mine", T0 + 60);
        side
    }

    fn git(&self, args: &[&str]) -> String {
        git_ok(&self.work, args)
    }

    fn commit(&self, text: &str, time: i64) {
        write(&self.work, "a.txt", text);
        self.git(&["add", "a.txt"]);
        git_dated_ok(&self.work, time, &["commit", "-q", "-m", text]);
    }

    fn server(&self, name: &str) -> String {
        git_ok(&self.root.join(format!("{name}.git")), &["for-each-ref", "--format=%(refname) %(objectname)"])
    }

    /// Everything a push can change, on both ends.
    fn state(&self) -> String {
        // (`log -g --all` orders by time, which two runs do not share)
        let mut reflogs: Vec<String> =
            self.git(&["log", "-g", "--all", "--format=%gD %H %gs"]).lines().map(str::to_string).collect();
        reflogs.sort();
        let settings = git_try(&self.work, &["config", "--local", "--get-regexp", "^branch\\."]).stdout;
        format!(
            "server:\n{}fork:\n{}here:\n{}reflogs:\n{}\nsettings:\n{settings}",
            self.server("server"),
            self.server("fork"),
            self.git(&["for-each-ref", "--format=%(refname) %(objectname)"]),
            reflogs.join("\n"),
        )
    }

    fn plan(&self) -> PushPlan {
        native().push_plan(&location(&self.work), "feature").unwrap()
    }

    fn push(&self, target: PushTarget<'_>) -> Result<(), String> {
        let at = location(&self.work);
        native_dated(T0 + 120)
            .push_to_noticing(&at, "feature", target, None, &Cancel::new(), None)
            .map(|said| assert!(said.is_empty(), "{said:?}"))
            .map_err(|error| format!("{error:#}"))
    }
}

/// The same checkout twice: one for Git, one for the engine.
fn twins(sandbox: &Sandbox, arrange: impl Fn(&Side)) -> (Side, Side) {
    let (theirs, ours) = (Side::new(sandbox, "theirs"), Side::new(sandbox, "ours"));
    arrange(&theirs);
    arrange(&ours);
    assert_eq!(theirs.state(), ours.state(), "the premise");
    (theirs, ours)
}

fn asks(remote: &str, reference: &str, settings_remote: Option<(&str, bool)>) -> Option<PushQuestion> {
    Some(PushQuestion {
        remote: remote.to_string(),
        reference: reference.to_string(),
        settings_remote: settings_remote.map(|(name, configured)| (name.to_string(), configured)),
    })
}

#[test]
fn another_name_asks_unless_git_is_told_to_push_to_the_upstream() {
    let words = ["", "simple", "upstream", "tracking", "current", "nothing", "matching", "bogus", "SIMPLE", "Upstream"];
    for (index, word) in words.iter().enumerate() {
        let sandbox = Sandbox::new(&format!("target_default_{index}"));
        let (theirs, ours) = twins(&sandbox, |_| {});
        // (after the two were compared: beside a word it does not know Git reads nothing)
        for side in [&theirs, &ours] {
            if !word.is_empty() {
                side.git(&["config", "push.default", word]);
            }
        }
        let before = theirs.server("server");
        let by_git = git_try(&theirs.work, &["push", "-q"]);
        let to_the_upstream = matches!(*word, "upstream" | "tracking");
        assert_eq!(by_git.ok() && theirs.server("server") != before, to_the_upstream || *word == "current", "{word}");
        let expected = if to_the_upstream { None } else { asks("origin", "refs/heads/main", None) };
        assert_eq!(ours.plan().ask, expected, "{word}");
    }
}

#[test]
fn a_value_git_does_not_know_counts_where_a_later_one_is_good() {
    let sandbox = Sandbox::new("target_two_words");
    let (theirs, ours) = twins(&sandbox, |_| {});
    for side in [&theirs, &ours] {
        let settings = side.work.join(".git/config");
        let text = std::fs::read_to_string(&settings).unwrap();
        std::fs::write(settings, format!("{text}[push]\n\tdefault = bogus\n\tdefault = upstream\n")).unwrap();
    }
    assert!(!git_try(&theirs.work, &["push", "-q"]).ok());
    assert!(ours.plan().ask.is_some());
}

#[test]
fn the_name_is_compared_exactly_and_the_same_name_is_not_asked_about() {
    let sandbox = Sandbox::new("target_names");
    let side = Side::new(&sandbox, "ours");
    side.git(&["config", "branch.feature.merge", "refs/heads/Feature"]);
    side.git(&["config", "core.ignorecase", "true"]);
    assert_eq!(side.plan().ask, asks("origin", "refs/heads/Feature", None));
    side.git(&["config", "branch.feature.merge", "refs/heads/feature"]);
    assert_eq!(side.plan().ask, None);
    // (Git refuses a bad word there too; the app pushes as it did)
    side.git(&["config", "push.default", "bogus"]);
    assert_eq!(side.plan().ask, None);
    side.git(&["remote", "rename", "origin", "a/b"]);
    side.git(&["config", "branch.feature.merge", "refs/heads/main"]);
    assert_eq!(side.plan().ask, asks("a/b", "refs/heads/main", None));
    for reference in ["refs/tags/t", "refs/heads/sub/feature"] {
        side.git(&["config", "branch.feature.merge", reference]);
        assert_eq!(side.plan().ask, asks("a/b", reference, None), "{reference}");
    }
    side.git(&["config", "branch.feature.remote", "."]);
    side.git(&["config", "branch.feature.merge", "refs/heads/main"]);
    assert_eq!(side.plan().ask, asks(".", "refs/heads/main", None));
}

#[test]
fn another_remote_in_the_push_settings_asks_also_when_the_names_are_the_same() {
    let sandbox = Sandbox::new("target_fork");
    let side = Side::new(&sandbox, "ours");
    side.git(&["remote", "add", "fork", "../fork.git"]);
    for key in ["remote.pushDefault", "branch.feature.pushRemote"] {
        side.git(&["config", key, "fork"]);
        let plan = side.plan();
        assert_eq!(plan.ask, asks("origin", "refs/heads/main", Some(("fork", true))), "{key}");
        assert_eq!(plan.preferred_remote.as_deref(), Some("fork"), "{key}");
        side.git(&["config", "push.default", "upstream"]);
        side.git(&["config", "branch.feature.merge", "refs/heads/feature"]);
        assert_eq!(side.plan().ask, asks("origin", "refs/heads/feature", Some(("fork", true))), "{key}");
        side.git(&["config", "branch.feature.merge", "refs/heads/main"]);
        side.git(&["config", "--unset", "push.default"]);
        side.git(&["config", "--unset", key]);
    }
    for value in ["../fork.git", "nowhere"] {
        side.git(&["config", "remote.pushDefault", value]);
        let plan = side.plan();
        assert_eq!(plan.ask, asks("origin", "refs/heads/main", Some((value, false))), "{value}");
        assert_eq!(plan.preferred_remote, None, "{value}");
    }
    // the branch's own setting counts before the one for all
    side.git(&["config", "branch.feature.pushRemote", "origin"]);
    assert_eq!(side.plan().ask, asks("origin", "refs/heads/main", None));
    // a branch that follows nothing: only the offered remote
    side.git(&["config", "branch.feature.pushRemote", "fork"]);
    side.git(&["branch", "-q", "--unset-upstream"]);
    assert_eq!(side.plan(), PushPlan { ask: None, preferred_remote: Some("fork".to_string()) });
}

#[test]
fn under_its_own_name_and_followed_is_git_push_u() {
    for (what, arrange) in [
        ("new", (|_| {}) as fn(&Side)),
        ("behind", |side| drop(side.git(&["push", "-q", "origin", "main:refs/heads/feature"]))),
        ("in_this_repository", |side| {
            side.git(&["config", "branch.feature.remote", "."]);
        }),
    ] {
        let sandbox = Sandbox::new(&format!("target_publish_{what}"));
        let (theirs, ours) = twins(&sandbox, arrange);
        git_dated_ok(&theirs.work, T0 + 120, &["push", "-q", "-u", "origin", "feature"]);
        ours.push(PushTarget::Named { remote: "origin", follow: true }).unwrap();
        assert_eq!(ours.state(), theirs.state(), "{what}");
    }
}

#[test]
fn a_branch_of_that_name_that_has_gone_elsewhere_rejects_it_and_the_upstream_stays() {
    let sandbox = Sandbox::new("target_publish_rejected");
    let (theirs, ours) = twins(&sandbox, |side| {
        side.git(&["switch", "-q", "-c", "other", "main"]);
        side.commit("theirs", T0 + 30);
        side.git(&["push", "-q", "origin", "other:refs/heads/feature"]);
        side.git(&["switch", "-q", "feature"]);
    });
    assert!(!git_try(&theirs.work, &["push", "-q", "-u", "origin", "feature"]).ok());
    let said = ours.push(PushTarget::Named { remote: "origin", follow: true }).unwrap_err();
    assert!(said.contains("rejected"), "{said}");
    assert_eq!(ours.state(), theirs.state());
}

#[test]
fn to_the_settings_remote_under_its_own_name_the_upstream_stays_as_with_git_push() {
    for key in ["remote.pushDefault", "branch.feature.pushRemote"] {
        let sandbox = Sandbox::new(&format!("target_to_fork_{}", key.replace('.', "_")));
        let (theirs, ours) = twins(&sandbox, |side| {
            side.git(&["remote", "add", "fork", "../fork.git"]);
            side.git(&["config", key, "fork"]);
        });
        git_dated_ok(&theirs.work, T0 + 120, &["push", "-q"]);
        ours.push(PushTarget::Named { remote: "fork", follow: false }).unwrap();
        assert_eq!(ours.state(), theirs.state(), "{key}");
    }
}

#[test]
fn to_the_upstream_shown_is_git_push_with_upstream_and_a_changed_one_gets_nothing() {
    let sandbox = Sandbox::new("target_shown");
    let (theirs, ours) = twins(&sandbox, |side| drop(side.git(&["config", "push.default", "upstream"])));
    git_dated_ok(&theirs.work, T0 + 120, &["push", "-q"]);
    ours.push(PushTarget::Shown { remote: "origin", reference: "refs/heads/main" }).unwrap();
    assert_eq!(ours.state(), theirs.state());

    ours.commit("more", T0 + 180);
    for (key, value) in [("branch.feature.merge", "refs/heads/other"), ("branch.feature.remote", ".")] {
        ours.git(&["config", key, value]);
        let before = ours.state();
        let said = ours.push(PushTarget::Shown { remote: "origin", reference: "refs/heads/main" }).unwrap_err();
        assert!(said.contains("changed meanwhile; nothing was sent"), "{said}");
        assert_eq!(ours.state(), before, "{key}");
    }
}
