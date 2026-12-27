//! One reference transaction: values that change together, with one identity and one message for their reflogs.
//!
//! A step that Git announces and writes by itself is a batch by itself (a commit; the new branch of `switch --create`,
//! and after it HEAD), so what a hook sees between two steps stays as it is. Which reflogs get the line is the store's
//! affair, not the caller's: the reference's own, and HEAD's where HEAD names it.
//!
//! **With files** every reference that is set is locked and compared before the first one is written, by one libgit2
//! transaction. Git's files have no more to offer: a disk that fails in the middle leaves the first ones written.
//!
//! A deletion is not part of a batch: [`delete_ref`](super::refs::delete_ref), then [`remove_log`](super::remove_log) after the
//! hook has heard of it.

use super::identity::Ident;
use super::logs::{BegunLog, first_line};
use super::refs::moved;
use anyhow::Result;
use git2::{ErrorClass, ErrorCode, Oid, Repository, Signature};

struct Edit<'a> {
    name: &'a str,
    /// The value it must have; `None`: it must not exist.
    expected: Option<Oid>,
    new: Oid,
}

pub(crate) struct Batch<'a> {
    /// What the error about a held lock names.
    operation: &'a str,
    who: &'a Ident,
    message: &'a str,
    sets: Vec<Edit<'a>>,
}

impl<'a> Batch<'a> {
    pub fn new(operation: &'a str, who: &'a Ident, message: &'a str) -> Batch<'a> {
        Batch { operation, who, message, sets: Vec::new() }
    }

    /// `name` becomes `new` when it is at `expected` (`None`: when it does not exist).
    pub fn set(mut self, name: &'a str, new: Oid, expected: Option<Oid>) -> Batch<'a> {
        self.sets.push(Edit { name, expected, new });
        self
    }
}

/// Carries out `batch`. A lock somebody else holds is `LockHeld`; a reference with another value than expected is "is at a
/// different value than expected"; for both nothing was set.
pub(crate) fn update(repo: &Repository, batch: &Batch<'_>) -> Result<()> {
    set_all(repo, &batch.sets, batch.who, batch.message)
        .map_err(|(name, error)| ref_error(batch.operation, repo, name, error))
}

/// One ref update with the reflog identity given directly (libgit2 would take `user.name` and `user.email`, or
/// "unknown", which is not what Git does when `committer.*` or the environment name someone else). The ref is locked
/// first and its value checked under the lock: `expected` is the value it must have (`None`: it must not exist), so a
/// competing writer that won is never overwritten. Errors keep libgit2's codes (`Locked`, `Modified`, `Exists`).
pub(crate) fn update_ref(
    repo: &Repository,
    name: &str,
    new: Oid,
    expected: Option<Oid>,
    who: &Ident,
    message: &str,
) -> std::result::Result<(), git2::Error> {
    set_all(repo, &[Edit { name, expected, new }], who, message).map_err(|(_, error)| error)
}

/// [`update_ref`] for several references: all are locked and compared before the first is written. The error comes with
/// the reference it is about (the first one when it is about none).
fn set_all<'a>(
    repo: &Repository,
    edits: &[Edit<'a>],
    who: &Ident,
    message: &str,
) -> std::result::Result<(), (&'a str, git2::Error)> {
    let Some(first) = edits.first() else { return Ok(()) };
    let of_first = |error: git2::Error| (first.name, error);
    let signature = Signature::now(&who.name, &who.email).map_err(of_first)?;
    let mut transaction = repo.transaction().map_err(of_first)?;
    for Edit { name, expected, .. } in edits {
        let of_this = |error: git2::Error| (*name, error);
        transaction.lock_ref(name).map_err(of_this)?;
        let current = match repo.find_reference(name) {
            Ok(reference) => reference.target(),
            Err(e) if e.code() == ErrorCode::NotFound => None,
            Err(e) => return Err(of_this(e)),
        };
        if current != *expected {
            let (code, what) = if expected.is_none() {
                (ErrorCode::Exists, "already exists")
            } else {
                (ErrorCode::Modified, "is at a different value than expected")
            };
            let text = format!("reference '{name}' {what}");
            return Err(of_this(git2::Error::new(code, ErrorClass::Reference, text)));
        }
    }
    // (under the locks, so nobody else writes these references or their logs)
    let new_ones = edits.iter().filter(|edit| edit.expected.is_none());
    let begun: Vec<(&str, BegunLog)> = new_ones
        .filter_map(|edit| {
            let line = first_line(edit.new, &signature, message);
            BegunLog::before(repo.commondir(), edit.name, line).map(|log| (edit.name, log))
        })
        .collect();
    for Edit { name, new, .. } in edits {
        transaction.set_target(name, *new, Some(&signature), message).map_err(|error| (*name, error))?;
    }
    transaction.commit().map_err(|error| {
        // A log is written before its reference. One without a reference stands in the way of a branch below that name.
        for (name, log) in begun {
            if repo.find_reference(name).is_err_and(|error| error.code() == ErrorCode::NotFound) {
                log.take_back();
            }
        }
        of_first(error)
    })
}

/// A refused ref update in Git's words.
pub(crate) fn ref_error(operation: &str, repo: &Repository, name: &str, error: git2::Error) -> anyhow::Error {
    if crate::native_write::is_locked(&error) {
        return super::lock_error(operation, format!("{}.lock", name));
    }
    match error.code() {
        ErrorCode::Modified | ErrorCode::Exists | ErrorCode::NotFound => {
            let _ = repo;
            moved(name)
        }
        _ => super::fatal(&error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object_id::Format;

    struct Fixture {
        folder: std::path::PathBuf,
        repo: Repository,
        ids: [Oid; 2],
        who: Ident,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }

    /// A repository with two commits and `refs/heads/one` at the first.
    fn fixture(name: &str) -> Fixture {
        let folder = std::env::temp_dir().join(format!("simplegit-batch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let repo = Repository::init_bare(&folder).unwrap();
        repo.config().unwrap().set_bool("core.logAllRefUpdates", true).unwrap();
        let who = Ident { name: "A".into(), email: "a@example.com".into() };
        let signature = Signature::now(&who.name, &who.email).unwrap();
        let ids = ["first", "second"].map(|text| {
            let tree = repo.find_tree(repo.treebuilder(None).unwrap().write().unwrap()).unwrap();
            repo.commit(None, &signature, &signature, text, &tree, &[]).unwrap()
        });
        update_ref(&repo, "refs/heads/one", ids[0], None, &who, "made").unwrap();
        Fixture { folder, repo, ids, who }
    }

    fn at(f: &Fixture, name: &str) -> Option<Oid> {
        f.repo.refname_to_id(name).ok()
    }

    #[test]
    fn a_batch_sets_all_its_references_with_one_message() {
        let f = fixture("done");
        let [first, second] = f.ids;
        let batch = Batch::new("test", &f.who, "both").set("refs/heads/two", second, None).set(
            "refs/heads/one",
            second,
            Some(first),
        );
        update(&f.repo, &batch).unwrap();
        assert_eq!(at(&f, "refs/heads/two"), Some(second));
        assert_eq!(at(&f, "refs/heads/one"), Some(second));
        let log = std::fs::read_to_string(f.folder.join("logs/refs/heads/two")).unwrap();
        assert!(log.starts_with(&format!("{} {second} A <a@example.com> ", Format::of_id(second).zero())), "{log}");
        assert!(log.ends_with("\tboth\n"), "{log}");
    }

    #[test]
    fn one_reference_with_another_value_stops_the_whole_batch() {
        let f = fixture("moved");
        let [first, second] = f.ids;
        let batch = Batch::new("test", &f.who, "both").set("refs/heads/two", second, None).set(
            "refs/heads/one",
            first,
            Some(second),
        );
        let error = update(&f.repo, &batch).unwrap_err();
        assert_eq!(error.to_string(), moved("refs/heads/one").to_string());
        assert_eq!((at(&f, "refs/heads/one"), at(&f, "refs/heads/two")), (Some(first), None));
        assert!(!f.folder.join("refs/heads/two.lock").exists(), "the lock is gone");
        assert!(!f.folder.join("logs/refs/heads/two").exists(), "no log was begun");
    }

    #[test]
    fn a_held_lock_is_named_and_stops_the_whole_batch() {
        let f = fixture("locked");
        let [first, second] = f.ids;
        let lock = f.folder.join("refs/heads/one.lock");
        std::fs::write(&lock, "").unwrap();
        let batch = Batch::new("test", &f.who, "both").set("refs/heads/two", second, None).set(
            "refs/heads/one",
            second,
            Some(first),
        );
        let error = update(&f.repo, &batch).unwrap_err();
        assert!(crate::native_write::lock_held(&error).is_some(), "{error}");
        assert!(error.to_string().contains("refs/heads/one.lock"), "{error}");
        assert_eq!((at(&f, "refs/heads/one"), at(&f, "refs/heads/two")), (Some(first), None));
        assert!(lock.exists(), "somebody else's lock stays");
    }
}
