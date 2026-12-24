//! Two things Git looks at before a push and the engine has to look at too, with Git as the twin: whether a worktree of a
//! local target has the branch checked out (`receive.denyCurrentBranch`), and whether submodules are to be pushed first
//! (`submodule.recurse`). Git and the engine each push into a repository of their own.

mod common;

use common::{Sandbox, native, run};
use sgd_core::{Cancel, network_refused};
use std::path::{Path, PathBuf};
use std::process::Output;

fn git(folder: &Path, args: &[&str]) -> Output {
    common::command().current_dir(folder).args(args).output().unwrap()
}

fn text(path: &Path) -> String {
    path.to_str().unwrap().replace('\\', "/")
}

/// A bare repository with the branches `main` (checked out in the worktree `one`), `other` (in `two`), `gone` (in a worktree
/// whose folder is missing), `moving` (a rebase of it is stopped in `three`) and `free`; and a clone whose branches of the
/// same names, and `new`, are one commit ahead.
fn target(sandbox: &Sandbox, name: &str) -> (PathBuf, PathBuf) {
    let bare = sandbox.path(&[&format!("{name}.git")]);
    let work = sandbox.init(&format!("{name}-work"));
    sandbox.write(&work, "a.txt", "a\n");
    sandbox.commit(&work, "one");
    sandbox.write(&work, "a.txt", "b\n");
    sandbox.commit(&work, "two");
    run(&work, &["branch", "-M", "main"]);
    std::fs::create_dir(&bare).unwrap();
    run(&bare, &["init", "--quiet", "--bare", "-b", "main"]);
    for branch in ["main", "other", "gone", "moving", "free"] {
        run(&bare, &["fetch", "--quiet", &text(&work), &format!("main:{branch}")]);
    }
    for (folder, branch) in [("one", "main"), ("two", "other"), ("lost", "gone"), ("three", "moving")] {
        let folder = sandbox.path(&[&format!("{name}-{folder}")]);
        run(&bare, &["worktree", "add", "--quiet", &text(&folder), branch]);
    }
    std::fs::remove_dir_all(sandbox.path(&[&format!("{name}-lost")])).unwrap();
    let three = sandbox.path(&[&format!("{name}-three")]);
    git(&three, &["rebase", "--quiet", "--exec", "false", "HEAD~1"]);
    assert!(git(&three, &["symbolic-ref", "-q", "HEAD"]).stdout.is_empty(), "the rebase is not stopped");
    sandbox.write(&work, "a.txt", "c\n");
    sandbox.commit(&work, "three");
    for branch in ["other", "gone", "moving", "free", "new"] {
        run(&work, &["branch", branch]);
    }
    (bare, work)
}

#[test]
fn a_push_into_a_repository_with_worktrees_ends_as_gits_does() {
    let sandbox = Sandbox::new("push_worktrees");
    let engine = native(Vec::new());
    let (theirs, their_work) = target(&sandbox, "theirs");
    let (ours, our_work) = target(&sandbox, "ours");
    // (the ids of the two sides differ)
    let refs = |bare: &Path, work: &Path| {
        let list = run(bare, &["for-each-ref", "--format=%(refname) %(objectname)"]);
        let id = |name: &str| run(work, &["rev-parse", name]).trim().to_string();
        list.replace(&id("main"), "three").replace(&id("main~1"), "two")
    };
    let (mut failures, mut pushed) = (Vec::new(), 0);
    // the repository itself, a worktree of it, and that worktree's folder in the repository
    for (place, inside) in [("", ""), ("one", ""), ("", "worktrees/{}-two")] {
        let at = |bare: &Path, name: &str| match (place, inside) {
            ("", "") => text(bare),
            ("", inside) => format!("{}/{}", text(bare), inside.replace("{}", name)),
            (place, _) => text(&sandbox.path(&[&format!("{name}-{place}")])),
        };
        let (their_address, our_address) = (at(&theirs, "theirs"), at(&ours, "ours"));
        for work in [&their_work, &our_work] {
            git(work, &["remote", "remove", "origin"]);
        }
        run(&their_work, &["remote", "add", "origin", &their_address]);
        run(&our_work, &["remote", "add", "origin", &our_address]);
        for branch in ["main", "other", "gone", "moving", "free", "new"] {
            let what = format!("{branch} to {our_address}");
            let reference = format!("refs/heads/{branch}");
            for (bare, work) in [(&theirs, &their_work), (&ours, &our_work)] {
                if branch == "new" {
                    run(bare, &["update-ref", "-d", &reference]);
                } else if branch == "free" {
                    run(bare, &["update-ref", &reference, run(work, &["rev-parse", "main~1"]).trim()]);
                }
            }
            let gits = git(&their_work, &["push", "--quiet", "origin", branch]);
            let location = engine.open(&our_work).unwrap();
            let result = engine.push(&location, branch, Some("origin"), None);
            if gits.status.success() != result.is_ok() || refs(&theirs, &their_work) != refs(&ours, &our_work) {
                failures.push(format!("{what}: Git {gits:?}, the engine {result:?}"));
            }
            match result {
                Ok(()) => pushed += 1,
                Err(error) => {
                    let line = format!(" ! [remote rejected] {branch} -> {branch} (branch is currently checked out)");
                    let gits = String::from_utf8_lossy(&gits.stderr).into_owned();
                    if !gits.contains(&line) || !format!("{error:#}").contains(&line) {
                        failures.push(format!("{what}: Git said {gits}, the engine {error:#}"));
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert_eq!(pushed, 6, "`free` and `new`, to each of three addresses");
}

/// The branch is checked out in the target, and already where it is to go: Git says "Everything up-to-date".
#[test]
fn a_push_with_nothing_to_update_is_no_refusal() {
    let sandbox = Sandbox::new("push_worktrees_same");
    let (bare, work) = target(&sandbox, "same");
    run(&work, &["reset", "--quiet", "--hard", "HEAD~1"]);
    run(&work, &["remote", "add", "origin", &text(&bare)]);
    assert!(git(&work, &["push", "--quiet", "origin", "main"]).status.success());
    let engine = native(Vec::new());
    engine.push(&engine.open(&work).unwrap(), "main", Some("origin"), None).unwrap();
}

/// A repository with a working tree stays refused, by whichever of its worktrees it is named.
#[test]
fn a_worktree_of_a_repository_with_a_working_tree_is_refused() {
    let sandbox = Sandbox::new("push_worktrees_plain");
    let plain = sandbox.init("plain");
    sandbox.write(&plain, "a.txt", "a\n");
    sandbox.commit(&plain, "one");
    let linked = sandbox.path(&["linked"]);
    run(&plain, &["worktree", "add", "--quiet", "--detach", &text(&linked)]);
    let work = sandbox.init("work");
    sandbox.write(&work, "b.txt", "b\n");
    sandbox.commit(&work, "two");
    run(&work, &["branch", "free"]);
    let engine = native(Vec::new());
    let before = run(&plain, &["for-each-ref"]);
    for (name, target) in [("a", &plain), ("b", &linked)] {
        run(&work, &["remote", "add", name, &text(target)]);
        let error = engine.push(&engine.open(&work).unwrap(), "free", Some(name), None).unwrap_err();
        assert_eq!(network_refused(&error).unwrap_or_else(|| panic!("{error:#}")).setting, "local push");
    }
    assert_eq!(run(&plain, &["for-each-ref"]), before);
}

/// A repository with the submodule `sub`, both pushed; then a commit in the submodule that is not pushed, recorded on
/// `changes`; `plain` has a commit that leaves the submodule alone.
fn with_submodule(sandbox: &Sandbox, name: &str, settings: &str) -> (PathBuf, PathBuf, PathBuf) {
    let bare = |kind: &str| {
        let folder = sandbox.path(&[&format!("{name}-{kind}.git")]);
        std::fs::create_dir(&folder).unwrap();
        run(&folder, &["init", "--quiet", "--bare", "-b", "main"]);
        folder
    };
    let (sub_remote, remote) = (bare("sub"), bare("super"));
    let seed = sandbox.init(&format!("{name}-seed"));
    sandbox.write(&seed, "s.txt", "s\n");
    sandbox.commit(&seed, "sub one");
    run(&seed, &["push", "--quiet", &text(&sub_remote), "HEAD:main"]);
    let work = sandbox.init(&format!("{name}-work"));
    let file = ["-c", "protocol.file.allow=always"];
    run(&work, &[&file[..], &["submodule", "--quiet", "add", &text(&sub_remote), "sub"]].concat());
    sandbox.commit(&work, "with a submodule");
    run(&work, &["branch", "-M", "main"]);
    run(&work, &["remote", "add", "origin", &text(&remote)]);
    run(&work, &["push", "--quiet", "origin", "main"]);
    run(&work, &["switch", "--quiet", "-c", "plain"]);
    sandbox.write(&work, "p.txt", "p\n");
    sandbox.commit(&work, "plain");
    run(&work, &["switch", "--quiet", "-c", "changes", "main"]);
    let sub = work.join("sub");
    // (Git pushes the branch of the same name there)
    run(&sub, &["switch", "--quiet", "-c", "changes"]);
    sandbox.write(&sub, "s.txt", "unpushed\n");
    sandbox.commit(&sub, "sub two");
    sandbox.commit(&work, "records it");
    let config = work.join(".git").join("config");
    let old = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, old + settings).unwrap();
    (work, remote, sub_remote)
}

#[test]
fn a_push_for_which_git_pushes_the_submodules_is_refused_by_name() {
    const ON: &str = "[submodule]\nrecurse = true\n";
    const NO: &str = "[push]\nrecurseSubmodules = no\n";
    // the settings, the branch, whether Git pushes the submodule
    let cases = [
        (ON.to_string(), "changes", true),
        (ON.to_string(), "plain", false),
        (format!("{ON}{NO}"), "changes", false),
        (format!("{NO}{ON}"), "changes", true),
        (format!("{ON}[submodule]\nrecurse = false\n"), "changes", false),
        (String::new(), "changes", false),
    ];
    let engine = native(Vec::new());
    for (number, (settings, branch, recurses)) in cases.iter().enumerate() {
        let sandbox = Sandbox::new("push_submodules");
        let case = format!("{number}: {settings:?} {branch}");
        let refs = |bare: &Path| run(bare, &["for-each-ref"]);
        let (their_work, their_remote, their_sub) = with_submodule(&sandbox, "theirs", settings);
        let (sub_before, reference) = (refs(&their_sub), format!("refs/heads/{branch}"));
        let gits = git(&their_work, &["push", "--quiet", "origin", branch]);
        assert!(gits.status.success(), "{case}: {gits:?}");
        assert!(refs(&their_remote).contains(&reference), "{case}");
        assert_eq!(refs(&their_sub) != sub_before, *recurses, "{case}: what Git does");

        let (work, remote, sub) = with_submodule(&sandbox, "ours", settings);
        let (sub_before, before) = (refs(&sub), refs(&remote));
        let result =
            engine.push_with_progress(&engine.open(&work).unwrap(), branch, Some("origin"), None, &Cancel::new(), None);
        assert_eq!(refs(&sub), sub_before, "{case}");
        if *recurses {
            let error = result.expect_err(&case);
            let refused = network_refused(&error).unwrap_or_else(|| panic!("{case}: {error:#}"));
            assert_eq!(refused.setting, "submodule.recurse");
            assert!(refused.message.contains("'sub'"), "{}", refused.message);
            assert_eq!(refs(&remote), before, "{case}");
        } else {
            result.unwrap_or_else(|error| panic!("{case}: {error:#}"));
            assert!(refs(&remote).contains(&reference), "{case}");
        }
    }
}

/// The same with SHA-256 names.
#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
