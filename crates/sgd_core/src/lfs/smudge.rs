//! What a file with `filter=lfs` gets in the working folder: the content its pointer names, from the local store or one that it borrows from.
//!
//! Everything is settled before the first file changes ([`Smudge::decide`], which reads the whole object). git-lfs finds a
//! missing object only when it comes to it, and Git then stops halfway. [`Source::write_to`] is what the writer calls.

use super::pointer::{self, Pointer};
use super::settings;
use super::store::{self, Held, Reading, Store, copy};
use crate::config_value;
use crate::native_write::failpoint;
use crate::{Cancel, Git};
use git2::{Config, Repository};
use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::path::PathBuf;

/// The object a working file is written from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Source {
    pub pointer: Pointer,
    object: PathBuf,
    /// Its content on the way into the working folder.
    pub ahead: super::ahead::Ahead,
}

/// What is written for one path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Written {
    /// The blob as it is: a pointer that is to stay one, or content that never was made a pointer.
    Blob,
    Content(Source),
}

/// Why a file cannot be written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Unwritable {
    /// The content is not in this repository.
    Missing(Pointer),
    /// Something else has its name there.
    Damaged(Pointer),
    Other(String),
}

pub(crate) struct Smudge {
    store: Store,
    /// The person wants pointers (`GIT_LFS_SKIP_SMUDGE`, `git lfs install --skip-smudge`), also where the content is there.
    pointers_only: bool,
    /// The person wants a pointer where the content can't be had.
    pub pointer_when_missing: bool,
}

impl Smudge {
    /// Err: a setting that the engine does not follow yet, or a program that is not git-lfs.
    pub(crate) fn of(git: &Git, repo: &Repository, config: &Config) -> std::result::Result<Smudge, String> {
        if let Some(reason) = settings::foreign(config) {
            return Err(reason);
        }
        if let Some(name) = settings::unread(config, repo) {
            return Err(format!("{name} is set, which is not followed here yet"));
        }
        let asked = |name: &str| {
            config_value::variable(git, name).is_ok_and(|value| value.is_some_and(|value| settings::is_true(&value)))
        };
        Ok(Smudge {
            store: Store::of(repo.commondir()),
            pointers_only: asked("GIT_LFS_SKIP_SMUDGE") || settings::skips_smudge(config),
            pointer_when_missing: settings::leaves_pointers(git, config),
        })
    }

    /// The same for a person who asked for the contents: `git lfs pull` follows neither of these two.
    pub(crate) fn with_contents(self) -> Smudge {
        Smudge { pointers_only: false, pointer_when_missing: false, ..self }
    }

    /// Whether a file gets the content of its pointer.
    pub(crate) fn wants_contents(&self) -> bool {
        !self.pointers_only
    }

    /// What to write for `blob`, whose line ends are converted already (Git does that before the filter). `may_copy`: the
    /// file can be a copy that is made while the object is read ([`super::ahead`]).
    pub(crate) fn decide(
        &self,
        blob: &[u8],
        reading: &Reading,
        may_copy: bool,
    ) -> std::result::Result<Written, Unwritable> {
        // (git-lfs passes on what is no pointer)
        let Some(pointer) = pointer::decode(blob) else { return Ok(Written::Blob) };
        if self.pointers_only {
            return Ok(Written::Blob);
        }
        if pointer.extended {
            return Err(Unwritable::Other("its pointer names an extension, a program that is not run".to_string()));
        }
        match self.store.find(&pointer, reading, may_copy) {
            Ok(Held::Good(object)) => {
                let ahead = reading.copies.of(&pointer.oid);
                Ok(Written::Content(Source { pointer, object, ahead }))
            }
            Ok(Held::Missing) => Err(Unwritable::Missing(pointer)),
            Ok(Held::Damaged) => Err(Unwritable::Damaged(pointer)),
            Err(error) => Err(Unwritable::Other(format!("its content in .git/lfs can't be read: {error}"))),
        }
    }
}

impl Source {
    /// Writes the content into `file`, just created, and gives its size. It is hashed again on the way: an object that
    /// changed since [`Smudge::decide`] is an error ([`store::has_changed`]). A Cancel is heard at every part.
    pub(crate) fn write_to(&self, file: &mut File, cancel: &Cancel) -> Result<u64> {
        let changed = || Error::new(ErrorKind::InvalidData, store::ChangedMeanwhile);
        let object = File::open(&self.object)
            .map_err(|error| if error.kind() == ErrorKind::NotFound { changed() } else { error })?;
        let (oid, size) = copy(object, &mut store::Written(file), &|| cancel.is_cancelled())?;
        failpoint("lfs:smudge")?;
        if oid != self.pointer.oid || size != self.pointer.size {
            return Err(changed());
        }
        Ok(size)
    }
}
