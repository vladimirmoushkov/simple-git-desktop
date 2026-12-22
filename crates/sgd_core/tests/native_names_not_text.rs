//! Folders and files whose names are not UTF-8 text: a repository that has such a folder is refused when it is opened, a
//! linked worktree in one does not hide the others, and a worktree that holds such files is removed as Git removes it.
//! (Linux only: the file systems of macOS and Windows have no such names.)
#![cfg(target_os = "linux")]

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use support::*;

/// `name` with a Latin-1 byte at its end.
fn latin(name: &Path) -> PathBuf {
    PathBuf::from(OsStr::from_bytes(&[name.as_os_str().as_bytes(), b"\xe9"].concat()))
}

fn base(d: &Path) {
    write(d, "a.txt", "1\n");
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, T0, &["commit", "-q", "-m", "one"]);
}

/// Git with a path among its arguments that is not text.
fn git_at(d: &Path, args: &[&str], path: &Path) {
    let out = common::command().current_dir(d).args(args).arg(path).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

fn new_repository(d: &Path) {
    std::fs::create_dir_all(d).unwrap();
    git_ok(d, &["init", "-q", "--initial-branch=main"]);
    git_ok(d, &["config", "user.name", "n"]);
    git_ok(d, &["config", "user.email", "e@example.com"]);
    base(d);
}

// -------------------------------------------------------------------------------------------------------------- open

/// The working folder, the Git folder and the shared Git folder: when the real path of one is not text, the open is
/// refused by name, whatever way led there. Git works in all of them.
#[test]
fn a_repository_whose_real_folder_is_not_text_is_refused_at_open() {
    let sb = Sandbox::new("not_text_open");
    let real = latin(&sb.path("real-"));
    new_repository(&real);
    let link = sb.path("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    // a linked worktree of it with a text path: its Git folder and the shared one are below `real`
    let worktree = sb.path("worktree");
    git_ok(&real, &["worktree", "add", "-q", "-b", "w", worktree.to_str().unwrap()]);
    // a repository whose Git folder alone has such a name
    let apart = sb.path("apart");
    std::fs::create_dir_all(&apart).unwrap();
    git_at(&apart, &["init", "-q", "--separate-git-dir"], &latin(&sb.path("git-")));
    std::fs::create_dir_all(real.join("sub")).unwrap();
    for (what, at, folder) in [
        ("itself", &real, "working folder"),
        ("a folder in it", &real.join("sub"), "working folder"),
        ("a link to it", &link, "working folder"),
        ("its linked worktree", &worktree, "Git folder"),
        ("a Git folder apart", &apart, "Git folder"),
    ] {
        assert!(git_try(at, &["status", "--short"]).ok(), "{what}: Git works there");
        let before = (snapshot(&real), git_files(&real));
        let error = native().open(at).expect_err(what);
        assert!(sgd_core::unsupported(&error).is_some(), "{what}: {error:#}");
        let text = error.to_string();
        assert!(text.contains(folder) && text.contains("is not UTF-8 text"), "{what}: {text}");
        assert_eq!((snapshot(&real), git_files(&real)), before, "{what}: something changed");
    }
}

/// Only the repository's own folders count: a folder inside a repository may have any name.
#[test]
fn a_repository_is_opened_from_a_folder_that_is_not_text() {
    let sb = Sandbox::new("not_text_below");
    let d = sb.path("repo");
    new_repository(&d);
    let below = latin(&d.join("sub-"));
    std::fs::create_dir_all(&below).unwrap();
    assert_eq!(native().open(&below).unwrap(), native().open(&d).unwrap());
    // and a folder that is not there is told by its own name
    let error = native().open(&latin(&sb.path("none-"))).unwrap_err().to_string();
    assert!(error.contains("does not exist"), "{error}");
}
