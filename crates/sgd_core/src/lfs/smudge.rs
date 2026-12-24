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
    Missing,
    Other(String),
}

pub(crate) struct Smudge {
    store: Store,
    /// The person wants pointers (`GIT_LFS_SKIP_SMUDGE`, `git lfs install --skip-smudge`), also where the content is there.
    pointers_only: bool,
    /// The person wants a pointer where the content is not there.
    pointer_when_missing: bool,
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
            pointer_when_missing: asked("GIT_LFS_SKIP_DOWNLOAD_ERRORS")
                || config_value::flag(config, "lfs.skipdownloaderrors").is_ok_and(|value| value == Some(true)),
        })
    }

    /// What to write for `blob`, whose line ends are converted already (Git does that before the filter).
    pub(crate) fn decide(&self, blob: &[u8], reading: &Reading) -> std::result::Result<Written, Unwritable> {
        // (git-lfs passes on what is no pointer)
        let Some(pointer) = pointer::decode(blob) else { return Ok(Written::Blob) };
        if self.pointers_only {
            return Ok(Written::Blob);
        }
        if pointer.extended {
            return Err(Unwritable::Other("its pointer names an extension, a program that is not run".to_string()));
        }
        match self.store.find(&pointer, reading) {
            Ok(Held::Good(object)) => Ok(Written::Content(Source { pointer, object })),
            Ok(Held::Missing) if self.pointer_when_missing => Ok(Written::Blob),
            Ok(Held::Missing) => Err(Unwritable::Missing),
            Ok(Held::Damaged) => Err(Unwritable::Other("its content in .git/lfs is damaged".to_string())),
            Err(error) => Err(Unwritable::Other(format!("its content in .git/lfs can't be read: {error}"))),
        }
    }
}

impl Source {
    /// Writes the content into `file`, just created, and gives its size. It is hashed again on the way: an object that
    /// changed since [`Smudge::decide`] is an error, like a write that failed. A Cancel is heard at every part.
    pub(crate) fn write_to(&self, file: &mut File, cancel: &Cancel) -> Result<u64> {
        let (oid, size) = copy(File::open(&self.object)?, &mut store::Written(file), &|| cancel.is_cancelled())?;
        failpoint("lfs:smudge")?;
        if oid != self.pointer.oid || size != self.pointer.size {
            return Err(Error::new(ErrorKind::InvalidData, "its content in .git/lfs changed meanwhile"));
        }
        Ok(size)
    }
}
