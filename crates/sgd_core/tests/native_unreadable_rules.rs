//! A `.gitignore` or `.gitattributes` that cannot be read: Git warns and goes on as if it were empty, and so does the
//! engine; it is no reason to refuse anything.
#![cfg(unix)]

#[path = "common/mod.rs"]
mod common;

use common::{Sandbox, run};
use sgd_core::Cancel;
use std::os::unix::fs::PermissionsExt as _;

#[test]
fn an_ignore_file_that_cannot_be_read_is_passed_over_as_git_passes_it() {
    let sandbox = Sandbox::new("unreadable_rules");
    let path = sandbox.init("repo");
    sandbox.write(&path, "folder/a.txt", "one\n");
    sandbox.commit(&path, "first");
    sandbox.write(&path, "folder/new.log", "new\n");
    sandbox.write(&path, "folder/.gitignore", "*.log\n");
    sandbox.write(&path, "folder/.gitattributes", "*.txt text\n");
    sandbox.write(&path, "folder/a.txt", "two\n");
    let close = |name: &str| {
        std::fs::set_permissions(path.join(name), std::fs::Permissions::from_mode(0o000)).unwrap();
    };
    close("folder/.gitignore");
    close("folder/.gitattributes");
    if std::fs::read(path.join("folder/.gitignore")).is_ok() {
        panic!("not run: this account reads a file without a permission bit");
    }
    let git = common::native(Vec::new());
    let location = git.open(&path).expect("open");
    let mut ours: Vec<String> = git.status(&location).expect("status").changes.into_iter().map(|c| c.path).collect();
    ours.sort();
    let theirs = run(&path, &["status", "--porcelain", "--untracked-files=all"]);
    let mut theirs: Vec<String> = theirs.lines().map(|line| line[3..].to_string()).collect();
    theirs.sort();
    assert_eq!(ours, theirs);
    assert!(theirs.contains(&"folder/a.txt".to_string()), "{theirs:?}");
    let error = git.commit(&location, "nothing staged", None, None, &Cancel::new()).unwrap_err();
    assert!(sgd_core::unsupported(&error).is_none(), "{error:#}");
    let repository = git2::Repository::open(&path).unwrap();
    assert!(!repository.status_should_ignore(std::path::Path::new("folder/new.log")).unwrap());
    let mut options = git2::DiffOptions::new();
    options.include_untracked(true).recurse_untracked_dirs(true);
    repository.diff_index_to_workdir(None, Some(&mut options)).expect("the walk goes on");
    assert!(git.cli_attempts().is_empty());
}

/// A tracked `.gitattributes` that cannot be read counts as the index has it, as one that is not there does.
#[test]
fn a_tracked_attributes_file_that_cannot_be_read_counts_as_the_index_has_it() {
    for rule in ["*.txt text\n", "*.txt -text\n", "*.txt ident\n"] {
        let sandbox = Sandbox::new("unreadable_attributes");
        let make = |name: &str| {
            let path = sandbox.init(name);
            sandbox.write(&path, "sub/.gitattributes", rule);
            sandbox.write(&path, "sub/a.txt", "one\r\n");
            sandbox.write(&path, "sub/i.txt", "$Id$\n");
            sandbox.write(&path, "sub/same.txt", "same\n");
            sandbox.commit(&path, "first");
            sandbox.write(&path, "sub/a.txt", "one\r\ntwo\r\n");
            sandbox.write(&path, "sub/i.txt", "$Id: of the file $\n");
            sandbox.write(&path, "sub/new.txt", "new\r\n");
            let closed = std::fs::Permissions::from_mode(0o000);
            std::fs::set_permissions(path.join("sub/.gitattributes"), closed).unwrap();
            assert!(std::fs::read(path.join("sub/.gitattributes")).is_err(), "not run: this account reads it");
            path
        };
        let (theirs, ours) = (make("git"), make("native"));
        let rows = |path: &std::path::Path| run(path, &["status", "--porcelain", "--untracked-files=all"]);
        let git = common::native(Vec::new());
        let location = git.open(&ours).expect("open");
        let status = git.status(&location).expect("status");
        let shown: Vec<String> = status
            .changes
            .iter()
            .map(|c| if c.is_untracked { "??".into() } else { format!("{}{}", c.index_code, c.worktree_code) })
            .zip(&status.changes)
            .map(|(code, change)| format!("{} {}", code.replace('.', " "), change.path))
            .collect();
        // (a file that cannot be read has no row here, it is named)
        let theirs_shown = rows(&theirs);
        let (closed, others): (Vec<_>, Vec<_>) = theirs_shown.lines().partition(|row| row.ends_with(".gitattributes"));
        assert_eq!(closed, [" M sub/.gitattributes"]);
        assert_eq!(shown, others, "{rule:?}");
        let unread: Vec<&str> = status.unread.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(unread, ["sub/.gitattributes"], "{rule:?}");

        // the files of the folder one by one, then the closed file itself, which neither can stage
        let index = |path: &std::path::Path| run(path, &["ls-files", "-s"]);
        for name in ["sub/a.txt", "sub/i.txt", "sub/new.txt"] {
            run(&theirs, &["add", name]);
            let row: Vec<_> = status.changes.iter().filter(|change| change.path == name).cloned().collect();
            git.stage(&location, &row).unwrap_or_else(|error| panic!("{rule:?} {name}: {error:#}"));
            assert_eq!(index(&ours), index(&theirs), "{rule:?} {name}");
        }
        let refused = common::command().current_dir(&theirs).args(["add", "sub/.gitattributes"]).output().unwrap();
        assert!(!refused.status.success());
        let mut row: Vec<_> = status.changes.iter().filter(|change| change.path == "sub/a.txt").cloned().collect();
        row[0].path = "sub/.gitattributes".into();
        assert!(git.stage(&location, &row).is_err(), "{rule:?}");
        assert_eq!(index(&ours), index(&theirs), "{rule:?}");
        assert_eq!(rows(&ours), rows(&theirs), "{rule:?}");

        let refused = common::command().current_dir(&theirs).args(["stash"]).output().unwrap();
        assert!(!refused.status.success());
        assert!(git.stash(&location, None, false, &Cancel::new()).is_err(), "{rule:?}");
        assert_eq!(rows(&ours), rows(&theirs), "{rule:?}");
        assert_eq!(run(&ours, &["stash", "list"]), "", "{rule:?}");
        assert!(git.cli_attempts().is_empty());
    }
}

/// `git add <folder>` goes on past a folder that may not be opened, staged files in it stay as they are, and it only warns.
/// Here the rest is staged too, and the person is told what is not.
#[test]
fn a_folder_that_may_not_be_opened_is_named_and_the_rest_of_the_folder_is_staged() {
    let sandbox = Sandbox::new("closed_folder");
    let make = |name: &str| {
        let path = sandbox.init(name);
        sandbox.write(&path, "f/old/tracked.txt", "one\n");
        sandbox.write(&path, "f/a.txt", "one\n");
        sandbox.commit(&path, "first");
        path
    };
    let close = |path: &std::path::Path, mode: u32| {
        for folder in ["f/old", "f/shut"] {
            std::fs::set_permissions(path.join(folder), std::fs::Permissions::from_mode(mode)).unwrap();
        }
    };
    let (theirs, ours) = (make("git"), make("native"));
    let git = common::native(Vec::new());
    let location = git.open(&ours).expect("open");
    let change = |path: &std::path::Path| {
        sandbox.write(path, "f/a.txt", "two\n");
        sandbox.write(path, "f/new.txt", "new\n");
        sandbox.write(path, "f/shut/new.txt", "new\n");
    };
    change(&theirs);
    change(&ours);
    let mut row = vec![git.status(&location).expect("status").changes.remove(0)];
    row[0].path = "f".into();
    close(&theirs, 0o000);
    close(&ours, 0o000);
    assert!(std::fs::read_dir(ours.join("f/shut")).is_err(), "not run: this account opens it");
    let added = common::command().current_dir(&theirs).args(["add", "--", "f"]).output().unwrap();
    let result = git.stage(&location, &row);
    close(&theirs, 0o755);
    close(&ours, 0o755);
    assert!(added.status.success(), "{}", String::from_utf8_lossy(&added.stderr));
    let index = |path: &std::path::Path| run(path, &["ls-files", "-s"]);
    assert_eq!(index(&ours), index(&theirs));
    assert!(index(&ours).contains("f/new.txt") && !index(&ours).contains("f/shut"), "{}", index(&ours));
    let said = result.unwrap_err().to_string();
    assert!(said.contains("f/shut/") && said.contains("f/old/") && said.contains("not staged"), "{said}");
}
