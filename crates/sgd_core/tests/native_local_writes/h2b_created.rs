//! H2b: the writer names what it created itself (`Applied::created` and `created_folders`, the same in `Stopped`), so
//! that a caller taking back a failed first checkout removes only that. A path whose create loses to a file another
//! program made in between is not named, with one writer or with several.

use super::support::*;
use sgd_core::native_write::checkout_guards::changes;
use sgd_core::native_write::set_failpoint;
use sgd_core::native_write::worktree_guard::{MoveRequest, Wording, prove_move};
use sgd_core::native_write::worktree_writer::{self, set_workers};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// A repository whose commit has `files` files in `folders` folders (`d0/f0.txt` ...), then emptied as a first
/// checkout finds it: no working files and an empty index (and `keep/k.txt`, whose folder is gone too).
fn emptied(sb: &Sandbox, files: usize, folders: usize) -> PathBuf {
    let d = sb.path("repo");
    std::fs::create_dir_all(&d).unwrap();
    git_ok(&d, &["init", "-q", "-b", "main"]);
    for file in 0..files {
        write(&d, &path_of(file, folders), &format!("file {file}\n"));
    }
    write(&d, "keep/k.txt", "kept folder\n");
    git_ok(&d, &["add", "-A"]);
    git_dated_ok(&d, 1_700_000_000, &["commit", "-q", "-m", "all"]);
    git_ok(&d, &["rm", "-r", "-q", "--cached", "."]);
    for folder in 0..folders {
        std::fs::remove_dir_all(d.join(format!("d{folder}"))).unwrap();
    }
    std::fs::remove_dir_all(d.join("keep")).unwrap();
    d
}

fn path_of(file: usize, folders: usize) -> String {
    format!("d{}/f{file}.txt", file % folders)
}

/// The paths below `d` of what the writer named, spelled with `/`.
fn relative(d: &Path, paths: &[PathBuf]) -> BTreeSet<String> {
    let top = std::fs::canonicalize(d).unwrap();
    paths
        .iter()
        .map(|path| {
            let full = std::fs::canonicalize(path).unwrap_or_else(|_| path.clone());
            full.strip_prefix(&top).unwrap_or(&full).to_string_lossy().replace('\\', "/")
        })
        .collect()
}

/// Proves and applies the first checkout of HEAD into the emptied repository.
fn first_checkout(d: &Path) -> Result<worktree_writer::Applied, worktree_writer::Stopped> {
    let git = native();
    let repo = git2::Repository::open(d).unwrap();
    let tree = repo.head().unwrap().peel_to_tree().unwrap();
    let moves = changes(&repo, None, &tree).unwrap();
    let mut index = repo.index().unwrap();
    assert_eq!(index.len(), 0, "the index starts empty");
    let opened = git.open(d).unwrap();
    let request = MoveRequest {
        git: &git,
        location: &opened,
        operation: "check out",
        wording: Wording::SWITCH,
        changes: &moves,
        reading: sgd_core::native_write::worktree_guard::Reading::new(&sgd_core::Cancel::new()),
    };
    let token = prove_move(&request, &repo, &index).expect("the proof passes");
    worktree_writer::apply(token, &repo, &mut index)
}

#[test]
fn a_create_that_loses_to_another_programs_file_is_not_named_as_created() {
    let sb = Sandbox::new("h2b_lost");
    let d = emptied(&sb, 40, 4);
    let theirs = d.join("d1").join("f5.txt");
    let made_by_them = theirs.clone();
    set_failpoint(Some(Box::new(move |name| {
        if name == "worktree:create:d1/f5.txt" {
            std::fs::write(&made_by_them, "theirs\n").unwrap();
        }
        None
    })));
    let applied = first_checkout(&d);
    set_failpoint(None);
    let applied = applied.expect("the checkout finishes");
    assert!(
        applied.notices.iter().any(|notice| notice.contains("d1/f5.txt") && notice.contains("another program")),
        "{:?}",
        applied.notices
    );
    assert_eq!(read(&d, "d1/f5.txt"), "theirs\n", "their file stays");
    let created = relative(&d, &applied.created);
    let expected: BTreeSet<String> =
        (0..40).map(|file| path_of(file, 4)).chain(["keep/k.txt".to_string()]).filter(|p| p != "d1/f5.txt").collect();
    assert_eq!(created, expected, "every file but theirs, and only those");
    let folders = relative(&d, &applied.created_folders);
    let expected: BTreeSet<String> = ["d0", "d1", "d2", "d3", "keep"].iter().map(|f| f.to_string()).collect();
    assert_eq!(folders, expected);
}

#[test]
fn several_writers_name_every_file_they_created_and_no_folder_that_was_there() {
    let sb = Sandbox::new("h2b_writers");
    let d = emptied(&sb, 400, 10);
    std::fs::create_dir(d.join("keep")).unwrap();
    set_workers(Some(8));
    let applied = first_checkout(&d);
    set_workers(None);
    let applied = applied.expect("the checkout finishes");
    assert!(applied.notices.is_empty(), "{:?}", applied.notices);
    assert_eq!(applied.created.len(), 401, "each file once");
    let created = relative(&d, &applied.created);
    let expected: BTreeSet<String> = (0..400).map(|file| path_of(file, 10)).chain(["keep/k.txt".to_string()]).collect();
    assert_eq!(created, expected);
    let folders = relative(&d, &applied.created_folders);
    assert_eq!(applied.created_folders.len(), 10, "each folder once: {folders:?}");
    assert!(!folders.contains("keep"), "a folder that was there is not named");
}

#[test]
fn a_stopped_move_names_what_it_created_before_it_stopped() {
    let sb = Sandbox::new("h2b_stopped");
    let d = emptied(&sb, 12, 3);
    set_failpoint(Some(Box::new(|name| (name == "worktree:index").then_some(false))));
    let outcome = first_checkout(&d);
    set_failpoint(None);
    let stopped = match outcome {
        Ok(_) => panic!("the injected failure stops the move"),
        Err(stopped) => stopped,
    };
    assert!(stopped.changed);
    let created = relative(&d, &stopped.created);
    let expected: BTreeSet<String> = (0..12).map(|file| path_of(file, 3)).chain(["keep/k.txt".to_string()]).collect();
    assert_eq!(created, expected);
    assert_eq!(relative(&d, &stopped.created_folders).len(), 4);
}
