//! Files and folders that Windows marks as it marks links and that lead nowhere, as those of OneDrive (`common/marked.rs`).
//! Nothing answers for the mark of these tests, so what has it cannot be opened: what they show is that it is not taken for a
//! link, and that whatever cannot be read is refused by name, with nothing lost. A real OneDrive reads such files.
#![cfg(windows)]

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use common::marked::{NOBODYS, mark};
use sgd_core::native_write::path_removal::remove_untracked;
use sgd_core::{Cancel, Git, RepositoryStatus};
use std::path::{Path, PathBuf};
use support::*;

/// The bit of the tags that a folder with files in it can have, as those of OneDrive do.
const WITH_FILES: u32 = 0x1000_0000;

/// `main` with a few files, and `other`, which changes one and adds one.
fn repository(sb: &Sandbox) -> PathBuf {
    let dir = sb.path("repo");
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(&dir, &["config", "user.name", COMMITTER.0]);
    git_ok(&dir, &["config", "user.email", COMMITTER.1]);
    git_ok(&dir, &["config", "core.autocrlf", "false"]);
    // (`text` below: without this Git writes the line ends of the system)
    git_ok(&dir, &["config", "core.eol", "lf"]);
    write(&dir, ".gitignore", "node_modules/\n*.log\n");
    write(&dir, ".gitattributes", "*.txt text\n");
    write(&dir, "a.txt", "a\n");
    write(&dir, "sub/b.txt", "b\n");
    git_ok(&dir, &["add", "."]);
    git_dated_ok(&dir, T0, &["commit", "-q", "-m", "first"]);
    git_ok(&dir, &["switch", "-q", "-c", "other"]);
    write(&dir, "a.txt", "of the other branch\n");
    write(&dir, "c.txt", "c\n");
    git_ok(&dir, &["add", "."]);
    git_dated_ok(&dir, T0 + 1, &["commit", "-q", "-m", "second"]);
    git_ok(&dir, &["switch", "-q", "main"]);
    dir
}

fn marked_file(dir: &Path, name: &str) {
    write(dir, name, "mine\n");
    mark(&dir.join(name), NOBODYS);
}

fn marked_folder(dir: &Path, name: &str) {
    std::fs::create_dir_all(dir.join(name)).unwrap();
    mark(&dir.join(name), NOBODYS);
}

fn is_there(dir: &Path, name: &str) -> bool {
    dir.join(name).symlink_metadata().is_ok()
}

fn status(git: &Git, dir: &Path) -> Result<RepositoryStatus, String> {
    git.status(&location(dir)).map_err(|error| format!("{error:#}"))
}

/// The paths of the status, and whether it says itself that it could not read `name`.
fn listed(git: &Git, dir: &Path, name: &str) -> (Vec<String>, bool) {
    match status(git, dir) {
        Err(error) => (Vec::new(), error.contains(name)),
        Ok(status) => {
            let names_it = status.refused.as_ref().is_some_and(|why| why.contains(name))
                || status.unread.iter().any(|unread| unread.path.contains(name));
            (status.changes.iter().map(|change| change.path.clone()).collect(), names_it)
        }
    }
}

fn listed_by_git(dir: &Path) -> Vec<String> {
    let text = git_ok(dir, &["status", "--porcelain", "--untracked-files=all"]);
    text.lines().map(|line| line[3..].trim_matches('"').to_string()).collect()
}

#[test]
fn a_marked_file_and_folder_are_no_links_for_the_status_and_staging() {
    let sb = Sandbox::new("marked_status");
    let dir = repository(&sb);
    marked_file(&dir, "new.txt");
    marked_folder(&dir, "cloud");
    let git = native();
    let (found, _) = listed(&git, &dir, "cloud");
    assert!(!found.contains(&"cloud".to_string()), "a folder is listed as a link: {found:?}");
    std::fs::remove_dir(dir.join("cloud")).unwrap();
    let (found, unread) = listed(&git, &dir, "new.txt");
    assert!(unread || found == listed_by_git(&dir), "{found:?}");
    let index = std::fs::read(dir.join(".git/index")).unwrap();
    if let Ok(status) = status(&git, &dir) {
        let new: Vec<_> = status.changes.into_iter().filter(|change| change.path == "new.txt").collect();
        if !new.is_empty() {
            let error = format!("{:#}", git.stage(&location(&dir), &new).expect_err("what cannot be read was staged"));
            assert!(error.contains("new.txt"), "{error}");
        }
    }
    assert_eq!(std::fs::read(dir.join(".git/index")).unwrap(), index);
    assert!(is_there(&dir, "new.txt"));
}

#[test]
fn a_switch_never_takes_a_marked_file_of_the_person() {
    let sb = Sandbox::new("marked_switch");
    let dir = repository(&sb);
    let switch = || native().switch(&location(&dir), "other", None, &Cancel::new());
    marked_file(&dir, "c.txt");
    let error = format!("{:#}", switch().expect_err("it was overwritten"));
    assert!(error.contains("c.txt"), "{error}");
    assert!(is_there(&dir, "c.txt"));
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "a\n");
    std::fs::remove_file(dir.join("c.txt")).unwrap();
    // one that is as the commit has it can be replaced, or is named
    mark(&dir.join("a.txt"), NOBODYS);
    match switch() {
        Ok(()) => assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "of the other branch\n"),
        Err(error) => {
            let error = format!("{error:#}");
            assert!(error.contains("a.txt") && !error.contains("is a link"), "{error}");
            assert!(is_there(&dir, "a.txt") && !is_there(&dir, "c.txt"), "{error}");
            assert_eq!(git_ok(&dir, &["branch", "--show-current"]).trim(), "main");
        }
    }
}

#[test]
fn a_stash_with_new_files_leaves_what_it_cannot_read() {
    let sb = Sandbox::new("marked_stash");
    let dir = repository(&sb);
    write(&dir, "a.txt", "changed\n");
    write(&dir, "plain.txt", "mine\n");
    marked_file(&dir, "new.txt");
    let outcome = native().stash(&location(&dir), None, true, &Cancel::new());
    assert!(is_there(&dir, "new.txt"), "it is in no stash and gone: {outcome:?}");
    match outcome {
        // (it says so, and what it did take is in the stash)
        Ok(done) => assert!(format!("{done:?}").contains("new.txt"), "{done:?}"),
        Err(error) => {
            assert!(format!("{error:#}").contains("new.txt"), "{error:#}");
            assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "changed\n");
            assert!(is_there(&dir, "plain.txt"));
        }
    }
}

#[test]
fn deleting_new_files_says_what_it_left() {
    let sb = Sandbox::new("marked_delete");
    let dir = repository(&sb);
    marked_file(&dir, "new.txt");
    marked_folder(&dir, "cloud");
    marked_folder(&dir, "folder/cloud");
    write(&dir, "folder/plain.txt", "mine\n");
    write(&dir, "stays.txt", "mine\n");
    let names = ["new.txt", "cloud", "folder"];
    let done = remove_untracked(&dir, &names.map(String::from));
    for name in names {
        let is_told = done.notices.iter().any(|note| note.contains(name));
        assert_eq!(is_there(&dir, name), !done.removed.iter().any(|removed| removed == name), "{name}: {done:?}");
        assert!(!is_there(&dir, name) || is_told, "{name}: {done:?}");
    }
    assert!(is_there(&dir, "stays.txt"));
}

#[test]
fn a_worktree_with_a_marked_folder_goes_whole_or_not_at_all() {
    let sb = Sandbox::new("marked_worktree");
    let dir = repository(&sb);
    let side = sb.path("side");
    git_ok(&dir, &["worktree", "add", "-q", "-b", "side", side.to_str().unwrap()]);
    marked_folder(&side, "node_modules");
    let git = native();
    let trees = git.worktrees(&location(&dir)).unwrap();
    let tree = trees.iter().find(|tree| tree.branch.as_deref().is_some_and(|name| name.ends_with("side"))).unwrap();
    match git.remove_worktree(&location(&dir), tree) {
        Ok(()) => assert!(!side.exists()),
        Err(error) => {
            let error = format!("{error:#}");
            assert!(error.contains("node_modules"), "{error}");
            for name in ["a.txt", "sub/b.txt", ".git", "node_modules"] {
                assert!(is_there(&side, name), "{name} is gone: {error}");
            }
        }
    }
    // a file of the person's beside it: never
    if side.exists() {
        write(&side, "mine.txt", "mine\n");
        git.remove_worktree(&location(&dir), tree).expect_err("a new file was deleted");
        assert!(is_there(&side, "mine.txt") && is_there(&side, "a.txt"));
    }
}

/// Rules that cannot be read are not taken for none without a word, unless Git does the same.
#[test]
fn marked_rules_are_named_or_read_as_git_reads_them() {
    for name in [".gitignore", ".gitattributes"] {
        let sb = Sandbox::new("marked_rules");
        let dir = repository(&sb);
        write(&dir, "x.log", "ignored\n");
        write(&dir, "a.txt", "a\nand more\n");
        mark(&dir.join(name), NOBODYS);
        let (found, is_named) = listed(&native(), &dir, name);
        assert!(is_named || found == listed_by_git(&dir), "{name}: {found:?}");
    }
}

/// Whether Windows lets a folder with files have such a mark, and lists it then. Where it does, the repository in it opens.
#[test]
#[ignore = "says what this Windows does; for the probe"]
fn a_repository_in_a_marked_folder() {
    let sb = Sandbox::new("marked_open");
    let dir = repository(&sb);
    mark(&dir, NOBODYS | WITH_FILES);
    let list = std::fs::read_dir(&dir).map(|entries| entries.count());
    println!("listing the marked folder: {list:?}");
    println!("reading a file in it: {:?}", std::fs::read_to_string(dir.join("a.txt")));
    let opened = native().open(&dir);
    println!("opening it: {:?}", opened.as_ref().map_err(|error| format!("{error:#}")));
    if list.is_ok() {
        assert_eq!(listed(&native(), &dir, "repo").0, listed_by_git(&dir));
        opened.unwrap();
    }
}
