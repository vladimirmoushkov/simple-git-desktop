//! What is appended to a file through a lock file: what was there comes first, and when that can't be taken over, the file
//! stays and the lock file goes. libgit2 writes the conflicts of a cherry-pick to the end of `MERGE_MSG` in this way.

#[path = "common/allocator.rs"]
mod allocator;
mod common;

use common::Sandbox;
use git2::{Oid, Repository, Signature};
use std::path::PathBuf;

/// What libgit2 reads at once.
const BUFFER: usize = 65_536;

/// A repository, and a commit whose message is `length` long and whose file conflicts with the checked-out one.
fn conflict(sandbox: &Sandbox, name: &str, length: usize) -> (PathBuf, Oid, String) {
    let work = sandbox.init(name);
    let repo = Repository::open(&work).unwrap();
    let who = Signature::now("T", "t@example.com").unwrap();
    let message: String =
        (0..).flat_map(|n: usize| format!("line {n}\n").into_bytes()).map(char::from).take(length).collect();
    let commit = |text: &str, parent: Option<Oid>, message: &str| {
        let blob = repo.blob(text.as_bytes()).unwrap();
        let mut tree = repo.treebuilder(None).unwrap();
        tree.insert("f", blob, 0o100644).unwrap();
        let tree = repo.find_tree(tree.write().unwrap()).unwrap();
        let parents: Vec<_> = parent.iter().map(|id| repo.find_commit(*id).unwrap()).collect();
        repo.commit(None, &who, &who, message, &tree, &parents.iter().collect::<Vec<_>>()).unwrap()
    };
    let base = commit("base\n", None, "base");
    let ours = commit("ours\n", Some(base), "ours");
    let theirs = commit("theirs\n", Some(base), &message);
    repo.reference("refs/heads/main", ours, true, "").unwrap();
    repo.set_head("refs/heads/main").unwrap();
    repo.checkout_head(Some(git2::build::CheckoutBuilder::new().force())).unwrap();
    (work, theirs, message)
}

fn pick(work: &PathBuf, id: Oid) -> Result<(), git2::Error> {
    let repo = Repository::open(work).unwrap();
    let commit = repo.find_commit(id).unwrap();
    repo.cherrypick(&commit, None)
}

#[test]
fn what_was_there_comes_first() {
    let sandbox = Sandbox::new("append");
    for length in [1, BUFFER - 1, BUFFER, BUFFER + 1, 3 * BUFFER + 7] {
        let (work, id, message) = conflict(&sandbox, &format!("work{length}"), length);
        pick(&work, id).unwrap();
        let written = std::fs::read_to_string(work.join(".git/MERGE_MSG")).unwrap();
        assert_eq!(written, format!("{message}\n#Conflicts:\n#\tf\n"), "{length}");
        assert!(!work.join(".git/MERGE_MSG.lock").exists());
    }
}

#[test]
fn without_memory_for_it_the_file_stays_and_the_lock_goes() {
    let sandbox = Sandbox::new("append_memory");
    let mut refused = 0;
    for piece in 1.. {
        let (work, id, _) = conflict(&sandbox, &format!("work{piece}"), 100);
        let (file, lock) = (work.join(".git/MERGE_MSG"), work.join(".git/MERGE_MSG.lock"));
        let there = lock.clone();
        // (the file and its lock file are there while it is copied)
        let is_appended = move || file.exists() && there.exists();
        let (picked, refusal) = allocator::without_piece(piece, Some(BUFFER), is_appended, || pick(&work, id));
        assert!(!lock.exists(), "{piece}: {picked:?}");
        match refusal {
            None => {
                picked.unwrap();
                break;
            }
            Some(true) => {
                refused += 1;
                picked.unwrap_err();
            }
            Some(false) => {}
        }
    }
    assert_eq!(refused, 1, "the copy asks for one piece of {BUFFER} bytes");
}

/// It can't be read: the lock file stayed.
#[cfg(unix)]
#[test]
fn when_the_file_cannot_be_read_the_lock_goes() {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = Sandbox::new("append_unread");
    let source = sandbox.init("source");
    let repo = Repository::open(&source).unwrap();
    let who = Signature::now("T", "t@example.com").unwrap();
    let tree = repo.find_tree(repo.treebuilder(None).unwrap().write().unwrap()).unwrap();
    repo.commit(Some("refs/heads/main"), &who, &who, "x", &tree, &[]).unwrap();
    let work = sandbox.init("work");
    let to = Repository::open(&work).unwrap();
    let head = work.join(".git/FETCH_HEAD");
    std::fs::write(&head, "").unwrap();
    std::fs::set_permissions(&head, std::fs::Permissions::from_mode(0o200)).unwrap();
    if std::fs::read(&head).is_ok() {
        println!("NOT RUN: this user reads every file");
        return;
    }
    // (libgit2 goes on without this file, whose error it does not tell)
    to.remote_anonymous(source.to_str().unwrap()).unwrap().fetch(&["refs/heads/main"], None, None).unwrap();
    assert!(!work.join(".git/FETCH_HEAD.lock").exists());
    std::fs::set_permissions(&head, std::fs::Permissions::from_mode(0o644)).unwrap();
    to.remote_anonymous(source.to_str().unwrap()).unwrap().fetch(&["refs/heads/main"], None, None).unwrap();
    assert!(std::fs::read_to_string(&head).unwrap().contains("branch 'main' of"));
}
