//! Locks, residue and the prototype owned index lock.

use super::*;
use std::path::{Path, PathBuf};

/// Creates a lock file exactly the way Git does (exclusive create, empty), and returns its path.
pub fn take_lock(path: &Path) -> PathBuf {
    let lock = PathBuf::from(format!("{}.lock", path.display()));
    std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
    std::fs::OpenOptions::new().write(true).create_new(true).open(&lock).expect("create the lock exclusively");
    lock
}

/// A commit object on top of `parent` with the parent's tree (no ref is updated).
pub fn native_commit_object(repo: &git2::Repository, parent: git2::Oid, message: &str, time: i64) -> git2::Oid {
    let signature = git2::Signature::new(COMMITTER.0, COMMITTER.1, &git2::Time::new(time, 0)).unwrap();
    let parent = repo.find_commit(parent).unwrap();
    let tree = parent.tree().unwrap();
    repo.commit(None, &signature, &signature, message, &tree, &[&parent]).unwrap()
}

/// Every file name under `.git` (relative, sorted): the residue check.
pub fn tree_listing(dir: &Path) -> Vec<String> {
    fn walk(base: &Path, at: &Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(at) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(base, &path, out);
            } else {
                out.push(path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let base = git_dir(dir);
    let mut out = Vec::new();
    walk(&base, &base, &mut out);
    // Loose objects are not residue: libgit2 (like Git) writes the blob before it takes the index lock, and an
    // unreachable object is harmless.
    out.retain(|n| !n.starts_with("objects/"));
    out.sort();
    out
}

pub fn lock_files(dir: &Path) -> Vec<String> {
    tree_listing(dir).into_iter().filter(|n| n.ends_with(".lock")).collect()
}

/// `reference_matching` without the `Reference` (which has no `Debug`).
pub fn matching(
    repo: &git2::Repository,
    name: &str,
    new: git2::Oid,
    force: bool,
    old: git2::Oid,
    message: &str,
) -> Result<(), git2::Error> {
    repo.reference_matching(name, new, force, old, message).map(|_| ())
}

pub fn symbolic_matching(
    repo: &git2::Repository,
    name: &str,
    target: &str,
    force: bool,
    old: &str,
    message: &str,
) -> Result<(), git2::Error> {
    repo.reference_symbolic_matching(name, target, force, old, message).map(|_| ())
}

pub fn create_ref(
    repo: &git2::Repository,
    name: &str,
    id: git2::Oid,
    force: bool,
    message: &str,
) -> Result<(), git2::Error> {
    repo.reference(name, id, force, message).map(|_| ())
}
