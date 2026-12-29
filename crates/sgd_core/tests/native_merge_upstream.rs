//! Merging what is on the server (`MergeSource::RemoteTracking`) beside `git merge --ff --no-edit -- <name>`: two copies
//! of one history, the one merged by Git, the other by the engine; refs, index, files, reflogs, state files and the
//! commit's bytes must be the same. `<name>` is what a person types, or the reference's full name where Git takes the
//! short one for something else.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::{Cancel, MergeSource};
use std::path::Path;
use support::*;

const UPSTREAM: &str = "refs/remotes/origin/main";
const STATE: [&str; 6] = ["ORIG_HEAD", "MERGE_HEAD", "MERGE_MODE", "MERGE_MSG", "AUTO_MERGE", "SQUASH_MSG"];

/// Which files the two sides change.
#[derive(Clone, Copy, PartialEq)]
enum Sides {
    Apart,
    SameLine,
    /// Only the server's: a fast-forward.
    OnlyTheirs,
}

/// `main` of two copies: one commit of its own, and `refs/remotes/origin/main` one commit ahead of the base.
fn pair(sb: &Sandbox, sides: Sides, init: &[&str]) -> Pair {
    let pair = Pair { git: sb.path("git"), native: sb.path("native") };
    pair.both(|d| {
        std::fs::create_dir_all(d).unwrap();
        let mut args = vec!["init", "-q", "--initial-branch=main"];
        args.extend_from_slice(init);
        git_ok(d, &args);
        for (name, value) in [("user.name", COMMITTER.0), ("user.email", COMMITTER.1), ("core.autocrlf", "false")] {
            git_ok(d, &["config", name, value]);
        }
        write(d, "a.txt", "one\ntwo\nthree\n");
        commit(d, T0, "base");
        git_ok(d, &["switch", "-q", "-c", "theirs"]);
        match sides {
            Sides::SameLine => write(d, "a.txt", "one\nfrom the server\nthree\n"),
            _ => write(d, "server.txt", "server\n"),
        }
        commit(d, T0 + 100, "server work\n\nwith a body");
        git_ok(d, &["switch", "-q", "main"]);
        if sides != Sides::OnlyTheirs {
            match sides {
                Sides::SameLine => write(d, "a.txt", "one\nfrom here\nthree\n"),
                _ => write(d, "local.txt", "local\n"),
            }
            commit(d, T0 + 200, "local work");
        }
        git_ok(d, &["config", "remote.origin.url", "/no/such/place"]);
        git_ok(d, &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
        git_ok(d, &["update-ref", UPSTREAM, "theirs"]);
        git_ok(d, &["branch", "-q", "-D", "theirs"]);
        git_ok(d, &["config", "branch.main.remote", "origin"]);
        git_ok(d, &["config", "branch.main.merge", "refs/heads/main"]);
    });
    pair
}

fn commit(d: &Path, time: i64, message: &str) {
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, time, &["commit", "-q", "-m", message]);
}

fn branch_of(d: &Path) -> String {
    git_ok(d, &["symbolic-ref", "--short", "HEAD"]).trim().to_string()
}

fn states(d: &Path) -> String {
    STATE
        .iter()
        .filter_map(|name| {
            let text = std::fs::read(d.join(".git").join(name)).ok()?;
            Some(format!("[{name}] {}\n", String::from_utf8_lossy(&text)))
        })
        .collect()
}

/// Git merges `name` in its copy, the engine merges `reference` in the other; the engine's answer.
fn merge_both(what: &str, pair: &Pair, reference: &str, name: &str) -> (bool, anyhow::Result<()>) {
    let time = T0 + 300;
    let by_git = git_dated_try(&pair.git, time, &["merge", "--ff", "--no-edit", "--", name]);
    let head = head_id(&pair.native);
    let expected = git_ok(&pair.native, &["rev-parse", reference]);
    let source = MergeSource::RemoteTracking { reference, expected: expected.trim() };
    let ours = native_dated(time).merge_branch(
        &pair.location(),
        &branch_of(&pair.native),
        &head,
        source,
        None,
        &Cancel::new(),
    );
    assert_eq!(by_git.ok(), ours.is_ok(), "{what}: git {}, engine {ours:?}", by_git.text());
    compare(what, pair);
    (by_git.ok(), ours)
}

fn compare(what: &str, pair: &Pair) {
    assert_same(what, pair);
    assert_eq!(states(&pair.git), states(&pair.native), "{what}: the state files differ");
    let head = |d: &Path| git_ok(d, &["cat-file", "-p", "HEAD"]);
    assert_eq!(head(&pair.git), head(&pair.native), "{what}: the commit differs");
    assert!(lock_files(&pair.native).is_empty(), "{what}: lock files left");
}

fn message(d: &Path) -> String {
    git_ok(d, &["log", "-1", "--format=%B"])
}

#[test]
fn a_clean_merge_of_the_upstream_is_gits() {
    for (what, settings, init) in [
        ("plain", &[][..], &[][..]),
        ("merge.log", &[("merge.log", "true")][..], &[][..]),
        ("sha256", &[("merge.log", "true")][..], &["--object-format=sha256"][..]),
    ] {
        let sb = Sandbox::new(&format!("up_clean_{}", what.replace('.', "_")));
        let pair = pair(&sb, Sides::Apart, init);
        pair.both(|d| {
            for (name, value) in settings {
                git_ok(d, &["config", name, value]);
            }
        });
        let (ok, _) = merge_both(what, &pair, UPSTREAM, "origin/main");
        assert!(ok, "{what}");
        assert!(message(&pair.native).starts_with("Merge remote-tracking branch 'origin/main'"), "{what}");
    }
}

#[test]
fn a_branch_of_another_name_and_packed_references() {
    let sb = Sandbox::new("up_feature");
    let pair = pair(&sb, Sides::Apart, &[]);
    pair.both(|d| {
        git_ok(d, &["switch", "-q", "-c", "feature"]);
        git_ok(d, &["branch", "-q", "-u", "origin/main"]);
        git_ok(d, &["pack-refs", "--all"]);
    });
    let (ok, _) = merge_both("feature", &pair, UPSTREAM, "origin/main");
    assert!(ok);
    assert!(message(&pair.native).contains("into feature"));
}

#[test]
fn a_fast_forward_and_nothing_to_merge_are_gits() {
    let sb = Sandbox::new("up_ff");
    let pair = pair(&sb, Sides::OnlyTheirs, &[]);
    assert!(merge_both("fast-forward", &pair, UPSTREAM, "origin/main").0);
    assert!(merge_both("up to date", &pair, UPSTREAM, "origin/main").0);
}

#[test]
fn a_conflict_stops_as_gits_and_names_the_upstream_in_the_markers() {
    for (what, style, taken) in [("merge", "merge", false), ("diff3", "diff3", false), ("long name", "merge", true)] {
        let sb = Sandbox::new(&format!("up_conflict_{}", what.replace(' ', "_")));
        let pair = pair(&sb, Sides::SameLine, &[]);
        pair.both(|d| {
            git_ok(d, &["config", "merge.conflictStyle", style]);
            if taken {
                git_ok(d, &["tag", "origin/main", "HEAD"]);
            }
        });
        let name = if taken { UPSTREAM } else { "origin/main" };
        let (ok, _) = merge_both(what, &pair, UPSTREAM, name);
        assert!(!ok, "{what}");
        assert!(read(&pair.native, "a.txt").contains(&format!(">>>>>>> {name}")), "{what}");
    }
}

/// Git takes `origin/main` for each of these: the long name is the only one of the remote's branch.
#[test]
fn where_something_else_has_the_name_the_long_one_is_used() {
    for (what, args) in [
        ("branch", &["branch", "origin/main", "HEAD"][..]),
        ("tag", &["tag", "origin/main", "HEAD"][..]),
        ("reference", &["update-ref", "refs/origin/main", "HEAD"][..]),
    ] {
        let sb = Sandbox::new(&format!("up_taken_{what}"));
        let pair = pair(&sb, Sides::Apart, &[]);
        pair.both(|d| {
            git_ok(d, args);
            git_ok(d, &["config", "merge.log", "true"]);
        });
        let (ok, _) = merge_both(what, &pair, UPSTREAM, UPSTREAM);
        assert!(ok, "{what}");
        assert!(message(&pair.native).starts_with(&format!("Merge remote-tracking branch '{UPSTREAM}'")), "{what}");
    }
}

#[test]
fn other_shapes_of_an_upstream_are_named_as_git_names_them() {
    for (what, reference, name, starts) in [
        ("slashes", "refs/remotes/up/stream/topic/x", "up/stream/topic/x", "Merge remote-tracking branch 'up/stream"),
        ("elsewhere", "refs/remotes/team/main", "team/main", "Merge remote-tracking branch 'team/main'"),
        ("outside", "refs/upstream/main", "upstream/main", "Merge commit 'upstream/main'"),
        ("symbolic", "refs/remotes/origin/HEAD", "origin/HEAD", "Merge remote-tracking branch 'origin/HEAD'"),
    ] {
        let sb = Sandbox::new(&format!("up_shape_{what}"));
        let pair = pair(&sb, Sides::Apart, &[]);
        pair.both(|d| {
            git_ok(d, &["config", "merge.log", "true"]);
            match what {
                "symbolic" => drop(git_ok(d, &["symbolic-ref", reference, UPSTREAM])),
                _ => drop(git_ok(d, &["update-ref", reference, UPSTREAM])),
            }
        });
        let (ok, _) = merge_both(what, &pair, reference, name);
        assert!(ok, "{what}");
        assert!(message(&pair.native).starts_with(starts), "{what}: {}", message(&pair.native));
    }
}

#[test]
fn what_stands_in_the_way_stops_it_as_git() {
    for (what, file, staged) in [("staged", "new.txt", true), ("untracked", "server.txt", false)] {
        let sb = Sandbox::new(&format!("up_way_{what}"));
        let pair = pair(&sb, Sides::Apart, &[]);
        pair.both(|d| {
            write(d, file, "mine\n");
            if staged {
                git_ok(d, &["add", file]);
            }
        });
        let time = T0 + 300;
        let by_git = git_dated_try(&pair.git, time, &["merge", "--ff", "--no-edit", "--", "origin/main"]);
        let expected = git_ok(&pair.native, &["rev-parse", UPSTREAM]);
        let source = MergeSource::RemoteTracking { reference: UPSTREAM, expected: expected.trim() };
        let head = head_id(&pair.native);
        let ours = native_dated(time).merge_branch(&pair.location(), "main", &head, source, None, &Cancel::new());
        assert!(!by_git.ok() && ours.is_err(), "{what}: {} / {ours:?}", by_git.text());
        assert_eq!(head_id(&pair.git), head_id(&pair.native), "{what}");
        assert_eq!(read(&pair.native, file), "mine\n", "{what}");
        assert_eq!(
            std::fs::read(pair.native.join(".git/ORIG_HEAD")).ok(),
            std::fs::read(pair.git.join(".git/ORIG_HEAD")).ok()
        );
        assert!(!pair.native.join(".git/MERGE_HEAD").exists(), "{what}");
    }
}

#[test]
fn unrelated_histories_are_refused_as_git_refuses_them() {
    let sb = Sandbox::new("up_unrelated");
    let pair = pair(&sb, Sides::Apart, &[]);
    pair.both(|d| {
        git_ok(d, &["switch", "-q", "--orphan", "alone"]);
        write(d, "z.txt", "z\n");
        commit(d, T0 + 250, "no common commit");
        git_ok(d, &["update-ref", UPSTREAM, "HEAD"]);
        git_ok(d, &["switch", "-q", "main"]);
        git_ok(d, &["branch", "-q", "-D", "alone"]);
    });
    let (ok, ours) = merge_both("unrelated", &pair, UPSTREAM, "origin/main");
    assert!(!ok);
    assert!(ours.unwrap_err().to_string().contains("unrelated histories"));
}

#[test]
fn a_rename_on_the_server_and_an_edit_here_come_together() {
    let sb = Sandbox::new("up_rename");
    let pair = pair(&sb, Sides::Apart, &[]);
    pair.both(|d| {
        git_ok(d, &["switch", "-q", "-c", "theirs", UPSTREAM]);
        git_ok(d, &["mv", "a.txt", "renamed.txt"]);
        commit(d, T0 + 150, "renamed on the server");
        git_ok(d, &["update-ref", UPSTREAM, "HEAD"]);
        git_ok(d, &["switch", "-q", "main"]);
        git_ok(d, &["branch", "-q", "-D", "theirs"]);
        write(d, "a.txt", "one\ntwo\nthree\nfour\n");
        commit(d, T0 + 250, "edited here");
    });
    assert!(merge_both("rename", &pair, UPSTREAM, "origin/main").0);
}

/// The person saw one commit in the question; another program fetched meanwhile.
#[test]
fn an_upstream_that_moved_since_the_question_is_refused_and_nothing_is_written() {
    let sb = Sandbox::new("up_moved");
    let pair = pair(&sb, Sides::Apart, &[]);
    let seen = head_id(&pair.native);
    let before = snapshot(&pair.native);
    let source = MergeSource::RemoteTracking { reference: UPSTREAM, expected: &seen };
    let head = head_id(&pair.native);
    let error =
        native().merge_branch(&pair.location(), "main", &head, source, None, &Cancel::new()).unwrap_err().to_string();
    assert!(error.contains("origin/main has changed"), "{error}");
    assert_eq!(snapshot(&pair.native), before);
    assert_eq!(states(&pair.native), "");
}

#[test]
fn the_hooks_are_asked_as_by_git() {
    for (what, sides) in [("clean", Sides::Apart), ("conflict", Sides::SameLine)] {
        let sb = Sandbox::new(&format!("up_hooks_{what}"));
        let pair = pair(&sb, sides, &[]);
        let logs = [sb.path("git.log"), sb.path("native.log")];
        for (dir, log) in [&pair.git, &pair.native].into_iter().zip(&logs) {
            for name in ["pre-merge-commit", "prepare-commit-msg", "commit-msg", "post-merge", "reference-transaction"]
            {
                let text = format!(
                    "#!/bin/sh\n{{ echo \"== {name} $*\"; if [ {name} = reference-transaction ]; then sed 's/^/stdin: /'; fi; }} >>\"{}\"\n",
                    log.display()
                );
                common::write_hook(dir.join(".git/hooks").join(name), text).unwrap();
            }
        }
        let _ = merge_both(what, &pair, UPSTREAM, "origin/main");
        let seen = |log: &Path| hook_view(&std::fs::read_to_string(log).unwrap_or_default());
        assert!(!seen(&logs[0]).is_empty(), "{what}");
        assert_eq!(seen(&logs[0]), seen(&logs[1]), "{what}");
    }
}
