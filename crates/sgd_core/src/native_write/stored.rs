//! A blob for the index: which one, and whether this process has written it itself.
//!
//! The index asks for every entry whether its object is there and a blob, and opens and reads the object for that. Right after
//! the writing this is the dearest question of a staging: on Windows a virus scanner looks at each new file, and whoever opens
//! it waits for that. So what was just written is entered without it.
//!
//! What was "there already" is not known to be good: a file of that name was there, and nobody has looked into it. After a crash
//! it can be empty or full of zeros. An entry for it would name a content that is nowhere but in the working folder, and
//! nobody would be told. So that one is asked for, as before. Only the store knows which of the two it was, in the moment of the
//! writing, and only [`Stored::write`] takes its word for it.

use git2::{Error, ObjectType, Odb, Oid};

/// The id of a blob. That it is there without a question can be said only by [`Stored::write`] and by
/// [`ObjectPack`](super::object_pack::ObjectPack).
#[derive(Clone, Copy, Debug)]
pub struct Stored {
    id: Oid,
    by: By,
}

/// Who says that the object is there, and whole.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum By {
    Nobody,
    /// This process has written it into a file of its own.
    Write,
    /// This process has put it into a pack.
    Pack,
}

impl Stored {
    /// Stores `content` as a blob. One that is there already is made young (its file or its pack).
    pub(crate) fn write(odb: &Odb<'_>, content: &[u8]) -> Result<Stored, Error> {
        odb.write_told(ObjectType::Blob, content)
            .map(|(id, is_written)| Stored { id, by: if is_written { By::Write } else { By::Nobody } })
    }

    /// It is in the pack that is being made.
    pub(super) fn in_a_pack(id: Oid) -> Stored {
        Stored { id, by: By::Pack }
    }

    /// No pack was made: what would have been in it has been written into files.
    pub(super) fn in_a_file(self) -> Stored {
        Stored { by: if self.by == By::Pack { By::Write } else { self.by }, ..self }
    }

    pub(super) fn id(self) -> Oid {
        self.id
    }

    pub(super) fn is_written(self) -> bool {
        self.by == By::Write
    }

    pub(super) fn is_in_a_pack(self) -> bool {
        self.by == By::Pack
    }
}

/// Of this one nothing is known: the index asks for it.
impl From<Oid> for Stored {
    fn from(id: Oid) -> Stored {
        Stored { id, by: By::Nobody }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_write::index_txn::IndexTxn;
    use git2::Repository;
    use std::path::{Path, PathBuf};

    struct Work(PathBuf);

    impl Work {
        fn new() -> Work {
            let folder = std::env::temp_dir().join(format!("sgd-stored-{}", crate::revisions::unique_name()));
            Repository::init(&folder).unwrap();
            Work(folder)
        }
    }

    impl Drop for Work {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Only the store says that it has written: a file that was there, whatever is in it, was not.
    #[test]
    fn what_was_there_is_not_taken_for_written() {
        let work = Work::new();
        let repo = Repository::open(&work.0).unwrap();
        let write = |content: &str| Stored::write(&repo.odb().unwrap(), content.as_bytes()).unwrap();
        let first = write("one");
        assert!(first.is_written());
        assert_eq!(first.id(), git2::Oid::hash_object(ObjectType::Blob, b"one").unwrap());
        assert!(!write("one").is_written());
        assert!(!Stored::from(first.id()).is_written());

        let damaged = git2::Oid::hash_object(ObjectType::Blob, b"two").unwrap().to_string();
        let file = work.0.join(".git/objects").join(&damaged[..2]).join(&damaged[2..]);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "").unwrap();
        assert!(!write("two").is_written());
        assert_eq!(std::fs::read(&file).unwrap(), b"", "the store left it as it was");
        std::fs::remove_file(&file).unwrap();
        assert!(write("two").is_written());

        // (one that is in a pack)
        let odb = repo.odb().unwrap();
        let mut pack = odb.packwriter().unwrap();
        let mut builder = repo.packbuilder().unwrap();
        builder.insert_object(write("three").id(), None).unwrap();
        builder.foreach(|part| std::io::Write::write_all(&mut pack, part).is_ok()).unwrap();
        pack.commit().unwrap();
        let three = write("three").id().to_string();
        std::fs::remove_file(work.0.join(".git/objects").join(&three[..2]).join(&three[2..])).unwrap();
        // (a store that was opened before doesn't look for new packs when it writes)
        let opened = Repository::open(&work.0).unwrap();
        assert!(!Stored::write(&opened.odb().unwrap(), b"three").unwrap().is_written());
    }

    const NAMES: &[&str] = &[
        "plain",
        "a/plain",
        ".git",
        ".GIT",
        "a/.git",
        ".git/config",
        "a/.Git/b",
        "git~1",
        "GIT~1",
        "a/GIT~1",
        "GIT~1/b",
        "GIT~2",
        ".gitx",
        ".gitignore",
        "a/..",
        "a/../b",
        "a/.",
        "a/./b",
    ];

    /// The object is the only thing that is not asked for: which names the index refuses, by which setting and in which words is the
    /// same for an object that was just written, one that was there, and libgit2's own `Index::add`.
    #[test]
    fn the_index_refuses_the_same_names_for_what_was_just_written() {
        let stat = |work: &Path| std::fs::symlink_metadata(work.join(".git/HEAD")).unwrap();
        for setting in ["core.protectNTFS", "core.protectHFS"] {
            for value in [None, Some(true), Some(false)] {
                let work = Work::new();
                let mut config = Repository::open(&work.0).unwrap().config().unwrap();
                config.set_bool("core.ignorecase", false).unwrap();
                if let Some(value) = value {
                    config.set_bool(setting, value).unwrap();
                }
                let mut refused = 0;
                for name in NAMES {
                    let what = format!("{setting}={value:?} {name}");
                    let mut txn = IndexTxn::begin(&work.0, "test").unwrap();
                    let odb = txn.repo.odb().unwrap();
                    let written = Stored::write(&odb, what.as_bytes()).unwrap();
                    let there = Stored::write(&odb, what.as_bytes()).unwrap();
                    drop(odb);
                    assert!(written.is_written() && !there.is_written(), "{what}");
                    let mut said = Vec::new();
                    for blob in [written, there] {
                        let done =
                            txn.stage_stored(name, blob, &stat(&work.0)).map_err(|error| error.message().to_string());
                        let entry = txn.index.iter().next(); // (the index is empty but for it)
                        assert_eq!(
                            entry.as_ref().map(|entry| entry.id),
                            done.as_ref().ok().map(|()| blob.id()),
                            "{what}"
                        );
                        if let Some(entry) = entry {
                            txn.index.remove(Path::new(name), 0).unwrap();
                            said.push(txn.index.add(&entry).map_err(|error| error.message().to_string()));
                            txn.index.remove(Path::new(name), 0).unwrap();
                        }
                        said.push(done);
                    }
                    assert!(said.iter().all(|one| *one == said[0]), "{what}: {said:?}");
                    if let Err(words) = &said[0] {
                        assert_eq!(*words, format!("invalid path: '{name}'"), "{what}");
                        refused += 1;
                    }
                }
                // (`GIT~1` and the like only as long as nobody has switched it off)
                let expected = if (setting, value) == ("core.protectNTFS", Some(false)) { 9 } else { 13 };
                assert_eq!(refused, expected, "{setting}={value:?}");
            }
        }
    }

    /// An object that is gone again is not entered: nobody opens it, but its name is looked for.
    #[test]
    fn what_was_written_and_is_gone_is_refused_as_always() {
        let work = Work::new();
        let mut txn = IndexTxn::begin(&work.0, "test").unwrap();
        let blob = Stored::write(&txn.repo.odb().unwrap(), b"gone").unwrap();
        let id = blob.id().to_string();
        std::fs::remove_file(work.0.join(".git/objects").join(&id[..2]).join(&id[2..])).unwrap();
        let stat = std::fs::symlink_metadata(work.0.join(".git/HEAD")).unwrap();
        let mut refused = |blob: Stored| txn.stage_stored("a", blob, &stat).unwrap_err().message().to_string();
        assert_eq!(refused(blob), refused(blob.id().into()));
        assert!(txn.index.is_empty());
    }
}
