//! HEAD says `topic`, and the branch is `Topic`, in `packed-refs` alone: where the disk has one file for both names, HEAD leads
//! nowhere, and Git 2.56.1 begins a second branch there with the next commit, which then answers for `Topic` as well. Refused
//! here, with the way out. Runs on every disk, and prints what Git does beside it.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::native_write::{create_branch, rename_branch};
use sgd_core::*;
use std::path::{Path, PathBuf};
use support::*;

#[test]
fn where_capitals_do_not_count() {
    common::again_on_both_disks_that_ignore_capitals(&[]);
}

fn has_one_file() -> bool {
    let sb = Sandbox::new("second_probe");
    std::fs::write(sb.path("a"), "").unwrap();
    sb.path("A").exists()
}

/// `main`, and `Topic` one commit further, checked out; `side` beside it, and `origin/topic`. All packed. `more`: something is
/// staged and something is not.
fn make(sb: &Sandbox, format: &str) -> PathBuf {
    let dir = sb.path("repo");
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main", &format!("--ref-format={format}")]);
    git_ok(&dir, &["config", "user.name", COMMITTER.0]);
    git_ok(&dir, &["config", "user.email", COMMITTER.1]);
    write(&dir, "a.txt", "a\n");
    write(&dir, "b.txt", "b\n");
    git_ok(&dir, &["add", "."]);
    git_dated_ok(&dir, T0, &["commit", "-q", "-m", "one"]);
    git_ok(&dir, &["branch", "side"]);
    git_ok(&dir, &["switch", "-q", "-c", "Topic"]);
    write(&dir, "a.txt", "two\n");
    git_dated_ok(&dir, T0 + 1, &["commit", "-q", "-a", "-m", "two"]);
    git_ok(&dir, &["config", "remote.origin.url", sb.path("server.git").to_str().unwrap()]);
    git_ok(&dir, &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
    git_ok(&dir, &["update-ref", "refs/remotes/origin/topic", "main"]);
    git_ok(&dir, &["pack-refs", "--all"]);
    write(&dir, "a.txt", "three\n");
    git_ok(&dir, &["add", "a.txt"]);
    write(&dir, "b.txt", "not staged\n");
    dir
}

fn point_head(dir: &Path, name: &str) {
    if dir.join(".git/reftable").exists() {
        git_ok(dir, &["symbolic-ref", "HEAD", &format!("refs/heads/{name}")]);
    } else {
        std::fs::write(dir.join(".git/HEAD"), format!("ref: refs/heads/{name}\n")).unwrap();
    }
}

fn refs(dir: &Path) -> Vec<String> {
    let text = git_ok(dir, &["for-each-ref", "--format=%(refname) %(objectname)", "refs/heads"]);
    text.lines().map(str::to_string).collect()
}

/// All that a refusal leaves as it was.
#[derive(Debug, PartialEq)]
struct State {
    refs: Vec<String>,
    head: String,
    status: String,
    index: Vec<u8>,
    files: [String; 2],
}

fn state(dir: &Path) -> State {
    let index = std::fs::read(dir.join(".git/index")).unwrap();
    State {
        refs: refs(dir),
        head: git_ok(dir, &["symbolic-ref", "HEAD"]),
        status: git_ok(dir, &["--no-optional-locks", "diff", "--cached", "Topic"]),
        index,
        files: ["a.txt", "b.txt"].map(|name| std::fs::read_to_string(dir.join(name)).unwrap()),
    }
}

const WRITES: [&str; 9] =
    ["commit", "squash", "merge", "cherry-pick", "undo", "stash", "new branch", "rename topic", "pull"];

fn act(git: &Git, dir: &Path, what: &str) -> Result<(), String> {
    let (at, cancel) = (location(dir), Cancel::new());
    let id = |name: &str| git_ok(dir, &["rev-parse", name]).trim().to_string();
    match what {
        "commit" => git.commit(&at, "more", None, None, &cancel),
        "squash" => {
            let both = [id("Topic"), id("main")];
            git.squash_commits(&at, "topic", &id("Topic"), &both, "more", None)
        }
        "merge" => git.merge_branch(&at, "topic", &id("Topic"), "side", None, &cancel),
        "cherry-pick" => git.cherry_pick(&at, &[id("side")], &CherryPickOptions::default(), None, &cancel).map(drop),
        "undo" => git.undo_commit(&at, "topic", &id("Topic")).map(drop),
        "stash" => git.stash(&at, None, false, &cancel).map(drop),
        "new branch" => create_branch(git, &at, "new", &cancel),
        "rename topic" => rename_branch(git, &at, "topic", "other", &cancel),
        "pull" => git.pull(&at, None),
        _ => unreachable!(),
    }
    .map_err(|error| format!("{error:#}"))
}

#[test]
fn nothing_begins_a_second_branch_beside_the_stored_one() {
    if !has_one_file() {
        common::not_run("a HEAD whose branch is packed in other capitals: this disk has two files for two names");
        return;
    }
    let mut wrong = Vec::new();
    for what in WRITES {
        let sb = Sandbox::new("second_writes");
        let dir = make(&sb, "files");
        point_head(&dir, "topic");
        let before = state(&dir);
        let done = act(&native_dated(T0 + 100), &dir, what);
        println!("SECOND {what}: {done:?}");
        let names_it = done.as_ref().is_err_and(|error| {
            error.contains("'topic'") && error.contains("switch to 'Topic'") && error.contains("nothing was changed")
        });
        if !names_it || state(&dir) != before {
            wrong.push(format!("{what}: {done:?}\n  {before:?}\n  {:?}", state(&dir)));
        }
    }
    let sb = Sandbox::new("second_git");
    let dir = make(&sb, "files");
    point_head(&dir, "topic");
    let git = git_dated_try(&dir, T0 + 100, &["commit", "-q", "-m", "more"]);
    println!("SECOND commit by Git: {} {} {:?}", git.ok(), git.text(), refs(&dir));
    assert!(wrong.is_empty(), "{} wrong\n{}", wrong.len(), wrong.join("\n"));
}

/// The way out: what is staged and what is not stay as they are, and the commit goes on `Topic`.
#[test]
fn a_switch_to_the_stored_name_leads_out() {
    if !has_one_file() {
        common::not_run("the way out to the stored name: this disk has two files for two names");
        return;
    }
    let sb = Sandbox::new("second_out");
    let dir = make(&sb, "files");
    let tip = git_ok(&dir, &["rev-parse", "Topic"]);
    point_head(&dir, "topic");
    let before = state(&dir);
    let (git, at) = (native_dated(T0 + 100), location(&dir));
    git.switch(&at, "Topic", None, &Cancel::new()).unwrap();
    let now = state(&dir);
    assert_eq!(now.head, "refs/heads/Topic\n");
    assert_eq!((&now.refs, &now.status, &now.files), (&before.refs, &before.status, &before.files));
    act(&git, &dir, "commit").unwrap();
    assert_eq!(git_ok(&dir, &["rev-parse", "Topic^"]), tip);
    assert_eq!(refs(&dir).len(), 3);
}

/// Nothing that makes a branch, or gives one its name, leads there.
#[test]
fn no_new_branch_takes_the_place_of_a_packed_one() {
    if !has_one_file() {
        common::not_run("a new branch beside a packed one in other capitals: this disk has two files for two names");
        return;
    }
    let mut wrong = Vec::new();
    for what in ["create", "create below", "rename", "rename the unborn", "switch to the remote's", "worktree"] {
        let run = |is_ours: bool| {
            let sb = Sandbox::new("second_new");
            let dir = make(&sb, "files");
            git_ok(&dir, &["reset", "-q", "--hard", "Topic"]);
            git_ok(&dir, &["switch", "-q", "main"]);
            git_ok(&dir, &["branch", "D/x", "Topic"]);
            git_ok(&dir, &["pack-refs", "--all"]);
            if what == "rename the unborn" {
                point_head(&dir, "begun");
            }
            let before = state(&dir);
            let third = sb.path("third");
            let (git, at, cancel) = (native_dated(T0 + 100), location(&dir), Cancel::new());
            let done = if is_ours {
                match what {
                    "create" => create_branch(&git, &at, "topic", &cancel),
                    "create below" => create_branch(&git, &at, "d/x", &cancel),
                    "rename" => rename_branch(&git, &at, "side", "topic", &cancel),
                    "rename the unborn" => rename_branch(&git, &at, "begun", "topic", &cancel),
                    "switch to the remote's" => git.switch(&at, "topic", None, &cancel).map(drop),
                    _ => git.add_worktree(&at, &third, "topic", Some("main"), None, &cancel),
                }
                .map_err(|error| format!("{error:#}"))
            } else {
                let args: &[&str] = match what {
                    "create" => &["switch", "-q", "-c", "topic"],
                    "create below" => &["switch", "-q", "-c", "d/x"],
                    "rename" => &["branch", "-m", "side", "topic"],
                    "rename the unborn" => &["branch", "-m", "begun", "topic"],
                    "switch to the remote's" => &["switch", "-q", "topic"],
                    _ => &["worktree", "add", "-q", "-b", "topic", third.to_str().unwrap(), "main"],
                };
                let out = git_dated_try(&dir, T0 + 100, args);
                if out.ok() { Ok(()) } else { Err(out.text()) }
            };
            (done, state(&dir) == before && !third.exists(), refs(&dir))
        };
        let (ours, git) = (run(true), run(false));
        println!("NEW {what}\n  ours {ours:?}\n  Git  {git:?}");
        let stored = if what == "create below" { "'D/x'" } else { "'Topic'" };
        if !ours.1 || !ours.0.as_ref().is_err_and(|e| e.contains(stored) && e.contains("cannot have a file of its own"))
        {
            wrong.push(format!("{what}: {ours:?}"));
        }
    }
    assert!(wrong.is_empty(), "{} wrong\n{}", wrong.len(), wrong.join("\n"));
}

/// What a server has under both names comes here under both, in `packed-refs`: a clone, a fetch, and a fetch that writes branches
/// beside a packed `Topic`. (Git 2.56.1 refuses the first two where the disk has one file for both, and is printed beside.)
#[test]
fn a_clone_and_a_fetch_keep_both_names_of_the_server() {
    let mut wrong = Vec::new();
    for what in ["clone", "fetch", "fetch into branches"] {
        let run = |is_ours: bool| {
            let sb = Sandbox::new("second_fetch");
            let dir = make(&sb, "files");
            let server = sb.path("server.git");
            git_ok(&dir, &["clone", "-q", "--bare", ".", server.to_str().unwrap()]);
            let id = |name: &str| git_ok(&dir, &["rev-parse", name]).trim().to_string();
            let (stored, other) = (id("Topic"), id("main"));
            let packed = server.join("packed-refs");
            let text = std::fs::read_to_string(&packed).unwrap();
            std::fs::write(&packed, format!("{text}{other} refs/heads/topic\n")).unwrap();
            git_ok(&dir, &["switch", "-q", "--force", "main"]);
            git_ok(&dir, &["update-ref", "-d", "refs/remotes/origin/topic"]);
            if what == "fetch into branches" {
                git_ok(&dir, &["config", "remote.origin.fetch", "+refs/heads/*:refs/heads/*"]);
                git_ok(&dir, &["switch", "-q", "--detach"]);
            }
            let (git, cancel) = (native_dated(T0 + 100), Cancel::new());
            let new = sb.path("new");
            let url = server.to_str().unwrap();
            let done = match (what, is_ours) {
                ("clone", true) => {
                    git.clone_repository(url, &new, &cancel, None).map(drop).map_err(|e| format!("{e:#}"))
                }
                (_, true) => git.fetch(&location(&dir), &cancel, None).map_err(|e| format!("{e:#}")),
                (_, false) => {
                    let args: &[&str] = match what {
                        "clone" => &["clone", "-q", url, new.to_str().unwrap()],
                        _ => &["fetch", "-q"],
                    };
                    let out = git_dated_try(&dir, T0 + 100, args);
                    if out.ok() { Ok(()) } else { Err(out.text()) }
                }
            };
            let place = if what == "fetch into branches" { "refs/heads" } else { "refs/remotes/origin" };
            let at = if what == "clone" { &new } else { &dir };
            let list = git_try(at, &["for-each-ref", "--format=%(refname) %(objectname)", place]).stdout;
            let both = [format!("{place}/Topic {stored}"), format!("{place}/topic {other}")];
            (done.is_ok() && both.iter().all(|line| list.lines().any(|l| l == line)), done, list)
        };
        let (ours, git) = (run(true), run(false));
        println!("BOTH {what}\n  ours {ours:?}\n  Git  {git:?}");
        if !ours.0 {
            wrong.push(format!("{what}: {ours:?}"));
        }
    }
    assert!(wrong.is_empty(), "{} wrong\n{}", wrong.len(), wrong.join("\n"));
}

/// A HEAD whose branch has no commit yet, and one with a branch of its own beside `Topic`, go on as in Git: also on a disk with
/// two files, and with reftables.
#[test]
fn a_first_commit_is_made_where_no_other_branch_has_the_place() {
    for (format, name, is_own) in [("files", "begun", false), ("files", "topic", true), ("reftable", "topic", false)] {
        if format == "files" && is_own && has_one_file() {
            continue;
        }
        let run = |is_ours: bool| {
            let sb = Sandbox::new("second_own");
            let dir = make(&sb, format);
            if is_own {
                git_ok(&dir, &["branch", "topic", "main"]);
            }
            point_head(&dir, name);
            if is_ours && format == "reftable" {
                // (not written yet, but not for the name)
                let refused = act(&native_dated(T0 + 100), &dir, "commit").unwrap_err();
                assert!(refused.contains("reftable") && !refused.contains("Topic"), "{refused}");
            }
            if is_ours && format != "reftable" {
                act(&native_dated(T0 + 100), &dir, "commit").unwrap();
            } else {
                git_dated_ok(&dir, T0 + 100, &["commit", "-q", "-m", "more"]);
            }
            refs(&dir)
        };
        let (ours, git) = (run(true), run(false));
        assert_eq!(ours, git, "{format} {name} {is_own}");
        assert_eq!(ours.len(), 4, "{ours:?}");
    }
}
