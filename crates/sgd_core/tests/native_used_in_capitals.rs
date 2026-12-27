//! A branch that HEAD names in other capitals than its file: `git checkout topic` leaves that where the disk has one file for
//! `Topic` and `topic`. The branch is in use then. Git 2.56.1 does not see that: it deletes the branch a person is on. Runs on
//! every disk, and prints what Git does beside it.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::native_write::{delete_branch, rename_branch, set_failpoint};
use sgd_core::*;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use support::*;

#[test]
fn where_capitals_do_not_count() {
    common::again_on_both_disks_that_ignore_capitals(&[]);
}

fn has_one_file() -> bool {
    let sb = Sandbox::new("used_probe");
    std::fs::write(sb.path("a"), "").unwrap();
    sb.path("A").exists()
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kept {
    Loose,
    Packed,
    Both,
}

const KEPT: [Kept; 3] = [Kept::Loose, Kept::Packed, Kept::Both];

/// `Topic` ahead of `main`, with a server that has it one commit further; checked out here, or in a second worktree.
fn make(sb: &Sandbox, kept: Kept, there: bool) -> (PathBuf, PathBuf) {
    let dir = sb.path("repo");
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(&dir, &["config", "user.name", COMMITTER.0]);
    git_ok(&dir, &["config", "user.email", COMMITTER.1]);
    write(&dir, "a.txt", "a\n");
    git_ok(&dir, &["add", "."]);
    git_dated_ok(&dir, T0, &["commit", "-q", "-m", "one"]);
    git_ok(&dir, &["branch", "Topic"]);
    let at = if there { sb.path("second") } else { dir.clone() };
    if there {
        git_ok(&dir, &["worktree", "add", "-q", at.to_str().unwrap(), "Topic"]);
    } else {
        git_ok(&dir, &["switch", "-q", "Topic"]);
    }
    git_dated_ok(&at, T0 + 1, &["commit", "-q", "--allow-empty", "-m", "two"]);
    if kept != Kept::Loose {
        git_ok(&dir, &["pack-refs", "--all"]);
    }
    if kept == Kept::Both {
        git_dated_ok(&at, T0 + 2, &["commit", "-q", "--allow-empty", "-m", "three"]);
    }
    let server = sb.path("server.git");
    git_ok(&dir, &["clone", "-q", "--bare", ".", server.to_str().unwrap()]);
    let tree = git_ok(&server, &["rev-parse", "Topic^{tree}"]);
    let more = git_dated_try(&server, T0 + 3, &["commit-tree", "-p", "Topic", "-m", "from the server", tree.trim()]);
    git_ok(&server, &["update-ref", "refs/heads/Topic", more.stdout.trim()]);
    git_ok(&dir, &["remote", "add", "origin", server.to_str().unwrap()]);
    (dir, at)
}

/// HEAD of the worktree in `at` says `name`.
fn point_head(dir: &Path, at: &Path, name: &str) {
    let head = if dir == at { dir.join(".git/HEAD") } else { dir.join(".git/worktrees/second/HEAD") };
    std::fs::write(head, format!("ref: refs/heads/{name}\n")).unwrap();
}

fn refs(dir: &Path) -> Vec<String> {
    let text = git_ok(dir, &["for-each-ref", "--format=%(refname) %(objectname)", "refs/heads"]);
    text.lines().map(str::to_string).collect()
}

/// The commits of HEAD; `None` when it leads nowhere.
fn head(at: &Path) -> Option<Vec<String>> {
    let log = git_try(at, &["log", "--format=%s", "HEAD"]);
    log.ok().then(|| log.stdout.lines().map(str::to_string).collect())
}

fn done_by_git(dir: &Path, args: &[&str]) -> Result<(), String> {
    let out = git_dated_try(dir, T0 + 100, args);
    if out.ok() { Ok(()) } else { Err(out.text()) }
}

const REFUSED: [&str; 4] = ["delete", "delete with force", "a second worktree", "fetch into it"];

fn act(git: &Git, sb: &Sandbox, dir: &Path, what: &str) -> Result<(), String> {
    let (at, cancel) = (location(dir), Cancel::new());
    match what {
        "delete" => delete_branch(git, &at, "Topic", false, &cancel).map(drop),
        "delete with force" => delete_branch(git, &at, "Topic", true, &cancel).map(drop),
        "a second worktree" => git.add_worktree(&at, &sb.path("third"), "Topic", None, None, &cancel),
        "fetch into it" => git.fetch(&at, &cancel, None),
        "switch" => git.switch(&at, "Topic", None, &cancel).map(drop),
        "rename" => rename_branch(git, &at, "Topic", "other", &cancel),
        "rename below itself" => rename_branch(git, &at, "Topic", "Topic/x", &cancel),
        "rename to other capitals" => rename_branch(git, &at, "Topic", "TOPIC", &cancel),
        _ => unreachable!(),
    }
    .map_err(|error| format!("{error:#}"))
}

fn act_by_git(sb: &Sandbox, dir: &Path, what: &str) -> Result<(), String> {
    let third = sb.path("third").display().to_string();
    let args: &[&str] = match what {
        "delete" => &["branch", "-d", "Topic"],
        "delete with force" => &["branch", "-D", "Topic"],
        "a second worktree" => &["worktree", "add", &third, "Topic"],
        "fetch into it" => &["fetch"],
        "switch" => &["switch", "Topic"],
        "rename" => &["branch", "-m", "Topic", "other"],
        "rename below itself" => &["branch", "-m", "Topic", "Topic/x"],
        "rename to other capitals" => &["branch", "-m", "Topic", "TOPIC"],
        _ => unreachable!(),
    };
    done_by_git(dir, args)
}

/// Every row of `test`; the failed ones are told together.
fn rows(test: impl Fn(Kept, bool) -> Vec<String>) {
    let mut wrong = Vec::new();
    for there in [false, true] {
        for kept in KEPT {
            wrong.extend(test(kept, there));
        }
    }
    assert!(wrong.is_empty(), "{} wrong\n{}", wrong.len(), wrong.join("\n"));
}

#[test]
fn a_branch_in_use_under_other_capitals_is_refused_by_its_stored_name() {
    if !has_one_file() {
        common::not_run("a branch that HEAD names in other capitals: this disk has two files for two names");
        return;
    }
    rows(|kept, there| {
        let mut wrong = Vec::new();
        // (in the worktree itself a switch to `Topic` is a switch like any other)
        for what in REFUSED.into_iter().chain(there.then_some("switch")) {
            let run = |is_ours: bool| {
                let sb = Sandbox::new("used_refused");
                let (dir, at) = make(&sb, kept, there);
                git_ok(&dir, &["config", "remote.origin.fetch", "+refs/heads/*:refs/heads/*"]);
                point_head(&dir, &at, "topic");
                let (before, there_before) = (refs(&dir), head(&at));
                let done = match is_ours {
                    true => act(&native_dated(T0 + 100), &sb, &dir, what),
                    false => act_by_git(&sb, &dir, what),
                };
                let is_as_before = refs(&dir) == before && head(&at) == there_before && !sb.path("third").exists();
                (done, is_as_before, format!("HEAD {:?} -> {:?}", there_before, head(&at)))
            };
            let (ours, git) = (run(true), run(false));
            println!("USED {what}, {kept:?}, in the second worktree {there}\n  ours {ours:?}\n  Git  {git:?}");
            let place = if there { "second" } else { "repo" };
            let is_right = ours.1
                && ours.0.as_ref().is_err_and(|error| {
                    error.contains("Topic'") && !error.contains("topic'") && error.contains(&format!("{place}'"))
                });
            if !is_right {
                wrong.push(format!("{what}, {kept:?}, {there}: {ours:?}"));
            }
        }
        wrong
    });
}

#[test]
fn a_rename_takes_a_head_in_other_capitals_along() {
    if !has_one_file() {
        common::not_run("a rename under a HEAD in other capitals: this disk has two files for two names");
        return;
    }
    rows(|kept, there| {
        let mut wrong = Vec::new();
        for (what, new) in
            [("rename", "other"), ("rename below itself", "Topic/x"), ("rename to other capitals", "TOPIC")]
        {
            let run = |is_ours: bool, name: &str| {
                let sb = Sandbox::new("used_rename");
                let (dir, at) = make(&sb, kept, there);
                let (commits, tip) = (head(&at), git_ok(&at, &["rev-parse", "HEAD"]).trim().to_string());
                point_head(&dir, &at, name);
                let done = match is_ours {
                    true => act(&native_dated(T0 + 100), &sb, &dir, what),
                    false => act_by_git(&sb, &dir, what),
                };
                let own = if there { dir.join(".git/worktrees/second") } else { dir.join(".git") };
                let text = std::fs::read_to_string(own.join("HEAD")).unwrap();
                let lines = |log: PathBuf| {
                    let text = std::fs::read_to_string(log).unwrap_or_default();
                    text.lines()
                        .map(|l| l.split_once('\t').map_or("no message", |(_, m)| m).to_string())
                        .collect::<Vec<_>>()
                };
                let logs = (lines(own.join("logs/HEAD")), lines(dir.join(".git/logs/refs/heads").join(new)));
                let is_right = done.is_ok()
                    && text == format!("ref: refs/heads/{new}\n")
                    && head(&at) == commits
                    && refs(&dir).iter().filter(|line| line.ends_with(&tip)).eq([&format!("refs/heads/{new} {tip}")])
                    && refs(&dir).len() == 2;
                (is_right, (done, text, refs(&dir), logs))
            };
            let (ours, plain, git) = (run(true, "topic"), run(true, "Topic"), run(false, "topic"));
            println!("USED {what}, {kept:?}, in the second worktree {there}\n  ours {ours:?}\n  Git  {git:?}");
            // (with all it leaves as when HEAD had the stored name)
            if !ours.0 || ours.1 != plain.1 {
                wrong.push(format!("{what}, {kept:?}, {there}: {ours:?}\n   as Topic: {plain:?}"));
            }
        }
        wrong
    });
}

/// Killed at any step: HEAD leads to the commit, except where it does not either when it had the stored name.
#[test]
fn a_rename_that_stops_leaves_head_as_with_the_stored_name() {
    if !has_one_file() {
        common::not_run("a killed rename under a HEAD in other capitals: this disk has two files for two names");
        return;
    }
    // (the first engine of the process writes a file for the settings, which is no step of the rename)
    let sb = Sandbox::new("used_first");
    let (dir, _) = make(&sb, Kept::Loose, false);
    native_dated(T0 + 100).open(&dir).unwrap();
    rows(|kept, there| {
        let mut wrong = Vec::new();
        for what in ["rename", "rename below itself", "rename to other capitals"] {
            let run = |name: &str, stop_at: usize| {
                let sb = Sandbox::new("used_killed");
                let (dir, at) = make(&sb, kept, there);
                let commits = head(&at);
                point_head(&dir, &at, name);
                let before = head(&at);
                let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
                let steps = seen.clone();
                set_failpoint(Some(Box::new(move |step| {
                    // (the one step that only a HEAD in other capitals has)
                    if step == "rename:stored-name" {
                        return None;
                    }
                    let mut steps = steps.lock().unwrap();
                    // (files that are written beside their place have a number of their own)
                    steps.push(step.trim_end_matches(|c: char| c.is_ascii_digit() || c == '-').to_string());
                    (steps.len() == stop_at).then_some(true)
                })));
                let ended = catch_unwind(AssertUnwindSafe(|| act(&native_dated(T0 + 100), &sb, &dir, what)));
                set_failpoint(None);
                let step = seen.lock().unwrap().get(stop_at - 1).cloned();
                let now = head(&at);
                // (where the branch is only packed, a HEAD that says `topic` leads nowhere from the start)
                let is_left = now == commits || before.is_none() && now == before;
                (step, ended.is_err(), now == commits, is_left)
            };
            for stop_at in 1.. {
                let (typed, stored) = (run("topic", stop_at), run("Topic", stop_at));
                let Some(step) = &stored.0 else { break };
                println!(
                    "KILLED {what}, {kept:?}, {there}, at {step}: HEAD leads to the commit {} (stored name {})",
                    typed.2, stored.2
                );
                if (&typed.0, typed.1) != (&stored.0, stored.1) || stored.2 && !typed.3 {
                    wrong.push(format!("{what}, {kept:?}, {there}, at {step}: {typed:?}, stored {stored:?}"));
                }
            }
        }
        wrong
    });
}

/// Killed right at the step that gives HEAD the stored name.
#[test]
fn head_leads_to_the_commit_at_the_step_that_gives_it_the_stored_name() {
    if !has_one_file() {
        common::not_run("the stored name for HEAD: this disk has two files for two names");
        return;
    }
    for dies in [true, false] {
        let sb = Sandbox::new("used_step");
        let (dir, at) = make(&sb, Kept::Loose, false);
        let (commits, before) = (head(&at), refs(&dir));
        point_head(&dir, &at, "topic");
        set_failpoint(Some(Box::new(move |step| (step == "rename:stored-name").then_some(dies))));
        let ended = catch_unwind(AssertUnwindSafe(|| act(&native_dated(T0 + 100), &sb, &dir, "rename")));
        set_failpoint(None);
        assert_eq!(ended.is_err(), dies);
        if let Ok(done) = ended {
            assert!(done.unwrap_err().contains("nothing was changed"));
            let text = std::fs::read_to_string(dir.join(".git/HEAD")).unwrap();
            assert_eq!(text, "ref: refs/heads/topic\n");
        }
        assert_eq!((head(&at), refs(&dir)), (commits, before));
    }
}

/// Every list knows the branch as in use, and as the current one, by its stored name.
#[test]
fn the_lists_have_the_branch_in_use_by_its_stored_name() {
    if !has_one_file() {
        common::not_run("lists with a HEAD in other capitals: this disk has two files for two names");
        return;
    }
    rows(|kept, there| {
        let mut wrong = Vec::new();
        for name in ["topic", "Topic"] {
            let sb = Sandbox::new("used_lists");
            let (dir, at) = make(&sb, kept, there);
            point_head(&dir, &at, name);
            let git = native_dated(T0 + 100);
            let inventory = git.read_inventory(&location(&at), None).unwrap();
            let folder = |path: &Option<PathBuf>| path.as_ref().map(|path| std::fs::canonicalize(path).unwrap());
            let own = Some(std::fs::canonicalize(&at).unwrap());
            let listed = inventory.branches.iter().find(|branch| branch.name == "Topic").unwrap();
            let tips = git.list_branch_tips(&location(&at)).unwrap();
            let tip = tips.iter().find(|tip| tip.reference == "refs/heads/Topic").unwrap();
            let shown = (inventory.current.as_deref(), folder(&listed.worktree_path), folder(&tip.worktree_path));
            if shown != (Some("Topic"), own.clone(), own) {
                wrong.push(format!("{name}, {kept:?}, {there}: {shown:?}"));
            }
        }
        wrong
    });
}

/// `topic` is a branch of its own beside `Topic`: each is only in use where HEAD has exactly its name.
#[test]
fn a_branch_of_its_own_in_other_capitals_is_no_use_of_the_other() {
    for kept in [Kept::Packed, Kept::Both] {
        for there in [false, true] {
            let sb = Sandbox::new("used_two");
            let (dir, at) = make(&sb, kept, there);
            let main = git_ok(&dir, &["rev-parse", "main"]).trim().to_string();
            // (both packed, or with a file of `Topic`; on a disk with two files that is the same)
            let packed = dir.join(".git/packed-refs");
            let text = std::fs::read_to_string(&packed).unwrap();
            std::fs::write(&packed, format!("{text}{main} refs/heads/topic\n")).unwrap();
            assert_eq!(refs(&dir).len(), 3, "{:?}", refs(&dir));
            if kept == Kept::Packed {
                for name in ["topic", "Topic"] {
                    point_head(&dir, &at, name);
                    let inventory = native_dated(T0 + 100).read_inventory(&location(&at), None).unwrap();
                    let in_use = |branch: &&BranchReference| branch.worktree_path.is_some() && branch.name != "main";
                    let names: Vec<&str> =
                        inventory.branches.iter().filter(in_use).map(|branch| branch.name.as_str()).collect();
                    assert_eq!((inventory.current.as_deref(), names), (Some(name), vec![name]));
                }
            }
            let git = native_dated(T0 + 100);
            let refused = act(&git, &sb, &dir, "delete with force").unwrap_err();
            assert!(refused.contains("'Topic' used by worktree"), "{refused}");
            delete_branch(&git, &location(&dir), "topic", true, &Cancel::new()).unwrap();
            assert_eq!(refs(&dir).len(), 2);
            assert!(head(&at).is_some());
            println!("USED two branches, {kept:?}, {there}: topic goes, Topic is in use");
        }
    }
}

/// What is written while HEAD says `topic`, and where.
#[test]
fn what_a_person_does_on_the_branch_is_written_as_git_writes_it() {
    if !has_one_file() {
        common::not_run("writes under a HEAD in other capitals: this disk has two files for two names");
        return;
    }
    let mut wrong = Vec::new();
    for kept in KEPT {
        for what in ["commit", "undo", "merge", "cherry-pick", "pull"] {
            let run = |is_ours: bool| {
                let sb = Sandbox::new("used_writes");
                let (dir, at) = make(&sb, kept, false);
                git_ok(&dir, &["branch", "side", "main"]);
                git_ok(&dir, &["switch", "-q", "side"]);
                write(&dir, "side.txt", "side\n");
                git_ok(&dir, &["add", "."]);
                git_dated_ok(&dir, T0 + 4, &["commit", "-q", "-m", "side"]);
                git_ok(&dir, &["switch", "-q", "Topic"]);
                git_ok(&dir, &["fetch", "-q"]);
                for (key, value) in [("remote", "origin"), ("merge", "refs/heads/Topic")] {
                    git_ok(&dir, &["config", &format!("branch.Topic.{key}"), value]);
                    git_ok(&dir, &["config", &format!("branch.topic.{key}"), value]);
                }
                let side = git_ok(&dir, &["rev-parse", "side"]).trim().to_string();
                let tip = git_ok(&dir, &["rev-parse", "HEAD"]).trim().to_string();
                write(&dir, "new.txt", "new\n");
                if what == "commit" {
                    git_ok(&dir, &["add", "."]);
                } else {
                    std::fs::remove_file(dir.join("new.txt")).unwrap();
                }
                point_head(&dir, &at, "topic");
                let (git, here, cancel) = (native_dated(T0 + 100), location(&dir), Cancel::new());
                let done = if is_ours {
                    match what {
                        "commit" => git.commit(&here, "more", None, None, &cancel),
                        "undo" => git.undo_commit(&here, "topic", &tip).map(drop),
                        "merge" => git.merge_branch(&here, "topic", &tip, "side", None, &cancel),
                        "cherry-pick" => {
                            git.cherry_pick(&here, &[side], &CherryPickOptions::default(), None, &cancel).map(drop)
                        }
                        _ => git.pull(&here, None),
                    }
                    .map_err(|error| format!("{error:#}"))
                } else {
                    let args: &[&str] = match what {
                        "commit" => &["commit", "-q", "-m", "more"],
                        "undo" => &["reset", "--soft", "HEAD^"],
                        "merge" => &["merge", "-q", "--no-edit", "side"],
                        "cherry-pick" => &["cherry-pick", &side],
                        _ => &["pull", "-q", "--ff-only"],
                    };
                    done_by_git(&dir, args)
                };
                let names: Vec<String> =
                    refs(&dir).iter().map(|line| line.split(' ').next().unwrap().to_string()).collect();
                (done.is_ok(), names, head(&at), done.err())
            };
            let (ours, git) = (run(true), run(false));
            println!("WRITES {what}, {kept:?}\n  ours {ours:?}\n  Git  {git:?}");
            // (where the branch is only packed, HEAD leads nowhere: Git begins a second branch there, ours refuses or does the same)
            let is_refused = !ours.0 && ours.1.len() == 3 && kept == Kept::Packed;
            if !is_refused && (ours.0, &ours.1) != (git.0, &git.1) {
                wrong.push(format!("{what}, {kept:?}\n  ours {ours:?}\n  Git  {git:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{} differ\n{}", wrong.len(), wrong.join("\n"));
}
