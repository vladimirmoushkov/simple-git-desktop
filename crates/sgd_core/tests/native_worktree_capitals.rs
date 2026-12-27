//! Worktrees whose folders differ only in capitals. With `core.ignorecase` on (a repository that came from Windows or macOS) and
//! a disk that has two folders for `wt` and `WT`, Git 2.56.1 takes one of the two for either name. Here it is the one that was
//! named, and the other one is untouched. Runs on every disk: where there is one folder for both names, either finds it.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::*;
use std::path::{Path, PathBuf};
use support::*;

#[test]
fn where_capitals_do_not_count() {
    common::again_on_both_disks_that_ignore_capitals(&[]);
}

fn has_two_folders() -> bool {
    let sb = Sandbox::new("wt_capitals_probe");
    std::fs::create_dir_all(sb.path("a")).unwrap();
    !sb.path("A").exists()
}

/// Every file below `folder`, with its bytes.
fn whole(folder: &Path) -> Vec<(String, Vec<u8>)> {
    let mut found = Vec::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for path in std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()) {
            if path.is_dir() {
                folders.push(path)
            } else {
                found.push((path.display().to_string(), std::fs::read(&path).unwrap()))
            }
        }
    }
    found.sort();
    found
}

/// A repository with worktrees in the folders `names`, made while capitals counted.
fn make(sb: &Sandbox, names: &[&str]) -> (PathBuf, PathBuf) {
    let (dir, places) = (sb.path("repo"), sb.path("places"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(&places).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(&dir, &["config", "user.name", COMMITTER.0]);
    git_ok(&dir, &["config", "user.email", COMMITTER.1]);
    write(&dir, ".gitignore", "*.log\n");
    git_ok(&dir, &["add", "."]);
    git_dated_ok(&dir, T0, &["commit", "-q", "-m", "one"]);
    for name in names {
        git_ok(&dir, &["worktree", "add", "-q", "--detach", places.join(name).to_str().unwrap()]);
    }
    git_ok(&dir, &["config", "core.ignorecase", "true"]);
    (dir, places)
}

fn listed(git: &Git, dir: &Path, name: &str) -> Worktree {
    let all = git.worktrees(&location(dir)).unwrap();
    all.iter().find(|w| w.name() == name).unwrap_or_else(|| panic!("no {name} in {all:?}")).clone()
}

fn act(git: &Git, dir: &Path, act: &str, it: &Worktree, to: &Path) -> anyhow::Result<()> {
    let at = location(dir);
    match act {
        "remove" => git.remove_worktree(&at, it),
        "remove with force" => git.remove_worktree_with(&at, it, 1),
        "move" => git.move_worktree(&at, it, to),
        "lock" => git.lock_worktree(&at, it, Some("why")),
        "unlock" => git.unlock_worktree(&at, it),
        _ => unreachable!(),
    }
}

const ACTS: [&str; 5] = ["remove", "remove with force", "move", "lock", "unlock"];

#[test]
fn of_two_worktrees_only_the_named_one() {
    if !has_two_folders() {
        common::not_run("two worktrees whose folders differ in capitals: this disk has one folder for both");
        return;
    }
    for order in [["wt", "WT"], ["WT", "wt"]] {
        for what in ACTS {
            for named in ["wt", "WT"] {
                let other = if named == "wt" { "WT" } else { "wt" };
                let run = |is_ours: bool| {
                    let sb = Sandbox::new("wt_capitals");
                    let (dir, places) = make(&sb, &order);
                    write(&places.join(other), "work.txt", "not saved anywhere\n");
                    write(&places.join(other), "kept.log", "ignored\n");
                    if what == "remove with force" {
                        write(&places.join(named), "work.txt", "goes\n");
                    }
                    if what == "unlock" {
                        for name in order {
                            std::fs::write(dir.join(".git/worktrees").join(name).join("locked"), "why\n").unwrap();
                        }
                    }
                    let git = native_dated(T0 + 100);
                    let it = listed(&git, &dir, named);
                    let (folder, entry) = (places.join(other), dir.join(".git/worktrees").join(other));
                    let before = (whole(&folder), whole(&entry));
                    let to = sb.path("moved");
                    let done = if is_ours {
                        act(&git, &dir, what, &it, &to).map_err(|error| format!("{error:#}"))
                    } else {
                        let (path, to) = (places.join(named).display().to_string(), to.display().to_string());
                        let args: Vec<&str> = match what {
                            "remove with force" => vec!["worktree", "remove", "--force", &path],
                            "move" => vec!["worktree", "move", &path, &to],
                            "lock" => vec!["worktree", "lock", "--reason", "why", &path],
                            _ => vec!["worktree", what, &path],
                        };
                        let out = git_try(&dir, &args);
                        if out.ok() { Ok(()) } else { Err(out.text()) }
                    };
                    let is_untouched = folder.is_dir() && entry.is_dir() && (whole(&folder), whole(&entry)) == before;
                    let entry = dir.join(".git/worktrees").join(named);
                    let is_done = match what {
                        "remove" | "remove with force" => !places.join(named).exists() && !entry.exists(),
                        "move" => !places.join(named).exists() && to.join(".git").is_file(),
                        "lock" => entry.join("locked").is_file(),
                        _ => entry.is_dir() && !entry.join("locked").exists(),
                    };
                    (done, is_done, is_untouched)
                };
                let (ours, git) = (run(true), run(false));
                println!(
                    "WORKTREES made {order:?}, {what} {named} (result, done, other untouched)\n  ours {ours:?}\n  Git  {git:?}"
                );
                assert_eq!(ours, (Ok(()), true, true), "made {order:?}, {what} {named}");
            }
        }
    }
}

/// Neither folder is there any more: a third spelling fits both, so nothing is done; with one of the two it finds that one.
#[test]
fn a_spelling_that_fits_two_worktrees_is_refused() {
    let two = has_two_folders();
    let git = native_dated(T0 + 100);
    for names in [vec!["wt", "WT"], vec!["wt"], vec!["WT"]] {
        if names.len() == 2 && !two {
            continue;
        }
        for what in ["remove", "remove with force", "lock"] {
            let sb = Sandbox::new("wt_capitals_third");
            let (dir, places) = make(&sb, &names);
            let mut it = listed(&git, &dir, names[0]);
            it.path = it.path.with_file_name("Wt");
            for name in &names {
                std::fs::remove_dir_all(places.join(name)).unwrap();
            }
            let before = whole(&dir.join(".git/worktrees"));
            let done = act(&git, &dir, what, &it, &places).map_err(|error| format!("{error:#}"));
            println!("WORKTREES {names:?}, gone, {what} Wt: {done:?}");
            if names.len() == 2 {
                let error = done.unwrap_err();
                assert!(
                    error.contains("/wt'") && error.contains("/WT'") && error.contains("nothing was changed"),
                    "{error}"
                );
                assert_eq!(whole(&dir.join(".git/worktrees")), before, "{what}");
            } else {
                done.unwrap();
                let entry = dir.join(".git/worktrees").join(names[0]);
                assert_eq!(entry.join("locked").is_file(), what == "lock");
                assert_eq!(entry.is_dir(), what == "lock");
            }
        }
    }
}

/// The folder is there under one spelling and typed in another: found where the disk has one folder for both. Where it has two,
/// there is no worktree in the typed one.
#[test]
fn a_typed_spelling_finds_the_one_folder() {
    let two = has_two_folders();
    let git = native_dated(T0 + 100);
    for what in ACTS {
        let sb = Sandbox::new("wt_capitals_typed");
        let (dir, places) = make(&sb, &["Work"]);
        let mut it = listed(&git, &dir, "Work");
        it.path = it.path.with_file_name("work");
        if two {
            std::fs::create_dir_all(places.join("work")).unwrap();
        }
        if what == "unlock" {
            std::fs::write(dir.join(".git/worktrees/Work/locked"), "why\n").unwrap();
        }
        let done = act(&git, &dir, what, &it, &sb.path("moved")).map_err(|error| format!("{error:#}"));
        println!("WORKTREES Work, two folders {two}, {what} work: {done:?}");
        if two {
            assert!(done.unwrap_err().contains("is not a working tree"), "{what}");
            assert!(places.join("Work/.git").is_file(), "{what}");
        } else {
            done.unwrap();
        }
    }
}

/// A new worktree is not made in a spelling of a folder that another one has registered.
#[test]
fn a_new_worktree_beside_other_capitals_is_refused() {
    let git = native_dated(T0 + 100);
    for is_there in [true, false] {
        let run = |is_ours: bool| {
            let sb = Sandbox::new("wt_capitals_add");
            let (dir, places) = make(&sb, &["wt"]);
            if !is_there {
                std::fs::remove_dir_all(places.join("wt")).unwrap();
            }
            let new = places.join("WT");
            let done = if is_ours {
                let done = git.add_worktree(&location(&dir), &new, "new", Some("main"), None, &Cancel::new());
                done.map_err(|error| format!("{error:#}"))
            } else {
                let out = git_try(&dir, &["worktree", "add", "-b", "new", new.to_str().unwrap(), "main"]);
                if out.ok() { Ok(()) } else { Err(out.text()) }
            };
            (done.map_err(|error| error.contains("already")), places.join("wt/.git").is_file())
        };
        let (ours, theirs) = (run(true), run(false));
        println!("WORKTREES wt (there: {is_there}), add WT\n  ours {ours:?}\n  Git  {theirs:?}");
        assert_eq!(ours, theirs);
        assert_eq!(ours, (Err(true), is_there));
    }
}
