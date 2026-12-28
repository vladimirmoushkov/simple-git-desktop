//! A removal accepts a file that is on the disk under another spelling of capitals when the disk does not tell
//! capitals apart (what `git rm` and `git worktree remove` do); a write still refuses.

#![cfg(any(windows, target_os = "macos"))]

use super::support::*;
use sgd_core::native_write::checkout_guards::changes_for;
use sgd_core::native_write::worktree_guard::{MoveRequest, Wording, prove_move};
use sgd_core::native_write::worktree_writer;

#[test]
fn a_removal_takes_a_file_whose_capitals_changed_on_the_disk_like_git_rm() {
    let sb = Sandbox::new("g2fix11_case");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["config", "core.ignorecase", "true"]);
        std::fs::rename(d.join("a.txt"), d.join("a.tmp")).unwrap();
        std::fs::rename(d.join("a.tmp"), d.join("A.TXT")).unwrap();
    });
    git_ok(&pair.git, &["rm", "-q", "a.txt", "b.txt"]);
    let repo = git2::Repository::open(&pair.native).unwrap();
    let head = repo.head().unwrap().peel_to_tree().unwrap();
    let empty = repo.find_tree(repo.treebuilder(None).unwrap().write().unwrap()).unwrap();
    let changes = changes_for(&repo, Some(&head), &empty, "remove a worktree").unwrap();
    let git = native();
    let location = pair.location();
    let request = MoveRequest {
        git: &git,
        location: &location,
        operation: "remove a worktree",
        wording: Wording::REMOVE_WORKTREE,
        changes: &changes,
        reading: sgd_core::native_write::worktree_guard::Reading::new(&sgd_core::Cancel::new()),
    };
    let mut index = repo.index().unwrap();
    let token = prove_move(&request, &repo, &index).expect("the removal is accepted");
    let applied = worktree_writer::apply(token, &repo, &mut index).expect("the removal runs");
    assert!(applied.notices.is_empty(), "{:?}", applied.notices);
    assert_eq!(worktree_files(&pair.git), worktree_files(&pair.native));
    let left: Vec<String> = std::fs::read_dir(&pair.native)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n != ".git")
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

/// The same spelling difference in a folder's name, and a write still refused.
#[test]
fn a_removal_below_a_folder_with_other_capitals_is_taken_and_a_write_is_not() {
    let sb = Sandbox::new("g2fix11_case_folder");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["config", "core.ignorecase", "true"]);
        write(d, "docs/page.txt", "p\n");
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0 + 300, &["commit", "-q", "-m", "docs"]);
        std::fs::rename(d.join("docs"), d.join("docs.tmp")).unwrap();
        std::fs::rename(d.join("docs.tmp"), d.join("Docs")).unwrap();
    });
    git_ok(&pair.git, &["rm", "-q", "docs/page.txt"]);
    let repo = git2::Repository::open(&pair.native).unwrap();
    let id = repo.head().unwrap().peel_to_tree().unwrap().get_path(std::path::Path::new("docs/page.txt")).unwrap().id();
    let git = native();
    let location = pair.location();
    let removal = vec![sgd_core::native_write::checkout_guards::Change {
        path: "docs/page.txt".into(),
        old: Some((id, 0o100644)),
        new: None,
    }];
    let request = MoveRequest {
        git: &git,
        location: &location,
        operation: "remove a worktree",
        wording: Wording::REMOVE_WORKTREE,
        changes: &removal,
        reading: sgd_core::native_write::worktree_guard::Reading::new(&sgd_core::Cancel::new()),
    };
    let mut index = repo.index().unwrap();
    let token = prove_move(&request, &repo, &index).expect("the removal is accepted");
    worktree_writer::apply(token, &repo, &mut index).expect("the removal runs");
    assert!(!pair.native.join("Docs/page.txt").exists());
    // a write at a name that differs only in capitals is still refused
    let rewrite = vec![sgd_core::native_write::checkout_guards::Change {
        path: "docs/page.txt".into(),
        old: None,
        new: Some((id, 0o100644)),
    }];
    std::fs::create_dir_all(pair.native.join("Docs")).unwrap();
    std::fs::write(pair.native.join("Docs/page.txt"), "x\n").unwrap();
    let request = MoveRequest { changes: &rewrite, ..request };
    let error = match prove_move(&request, &repo, &repo.index().unwrap()) {
        Ok(_) => panic!("a write over another spelling must be refused"),
        Err(error) => error.to_string(),
    };
    assert!(error.contains("spelled differently"), "{error}");
}
