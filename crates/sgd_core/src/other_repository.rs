//! Which kinds of repository the engine works in: `Git::open` asks [`unread_format`] for the repository of the call.
//! A repository that is not the one the call is for (a submodule, a repository inside the working folder, the target of a
//! push into a folder) is met later, under the write lock of another one, so [`open`] asks the same before the first write.
//!
//! libgit2 1.9 refused a repository with SHA-256 object names or a reftable at every open. libgit2 2.0 opens both, while
//! the engine's own code still takes every id for SHA-1 and every reference for a file: it would then write an id of the
//! wrong kind into an index, or `HEAD` and a log as files into a reftable repository. [`open`] gives the same refusal
//! with either libgit2.
//!
//! The two answers are apart, because `Git::open` may take a format for reading while a write still meets such a
//! repository under another one's lock, where `write_guard` does not see it.

use crate::object_id::Format;
use crate::process::{git_error, unsupported_error};
use git2::Repository;
use std::path::Path;

/// What the engine does not read or write yet, of what Git makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnreadFormat {
    Sha256,
    References,
}

impl UnreadFormat {
    /// The end of a sentence that starts with the repository's name.
    pub(crate) fn reason(self) -> &'static str {
        match self {
            UnreadFormat::Sha256 => "uses SHA-256 object names, which the built-in engine does not read yet",
            UnreadFormat::References => {
                "does not keep its references as files but in a reftable (extensions.refStorage), which the built-in \
                 engine does not read yet"
            }
        }
    }
}

/// Why [`open`] gave no repository.
#[derive(Debug)]
pub(crate) enum NotOpened {
    Format(UnreadFormat),
    Git(git2::Error),
}

impl NotOpened {
    /// The error of a call that needed the repository; `what` names it ("the submodule 'libs/one'").
    pub(crate) fn into_error(self, operation: &str, what: &str) -> anyhow::Error {
        match self {
            NotOpened::Format(format) => unsupported_error(operation, format!("{what} {}", format.reason())),
            NotOpened::Git(error) => git_error(format!("fatal: {}", error.message()), 128),
        }
    }
}

/// The repository at `folder` (or at the Git folder `folder`), or why it is not one the engine works in.
pub(crate) fn open(folder: &Path) -> Result<Repository, NotOpened> {
    let repository = Repository::open(folder).map_err(|error| match refused_format(&error) {
        Some(format) => NotOpened::Format(format),
        None => NotOpened::Git(error),
    })?;
    match special_format(&repository).map_err(NotOpened::Git)? {
        Some(format) => Err(NotOpened::Format(format)),
        None => Ok(repository),
    }
}

/// Whether there is a repository at `folder`, of whatever kind.
pub(crate) fn is_repository(folder: &Path) -> bool {
    match Repository::open(folder) {
        Ok(_) => true,
        Err(error) => refused_format(&error).is_some(),
    }
}

/// The format of an open repository when the engine does not read it (libgit2 2.0 opens them all).
pub(crate) fn unread_format(repository: &Repository) -> Result<Option<UnreadFormat>, git2::Error> {
    special_format(repository)
}

/// What is not SHA-1 with references in files. Git takes the two extensions from the repository's own `config` only.
fn special_format(repository: &Repository) -> Result<Option<UnreadFormat>, git2::Error> {
    if Format::of(repository)? != Format::Sha1 {
        return Ok(Some(UnreadFormat::Sha256));
    }
    let storage = repository
        .config()?
        .open_level(git2::ConfigLevel::Local)
        .and_then(|own| own.get_string("extensions.refstorage"));
    match storage {
        Ok(storage) if !storage.eq_ignore_ascii_case("files") => Ok(Some(UnreadFormat::References)),
        Ok(_) => Ok(None),
        Err(error) if error.code() == git2::ErrorCode::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The format that made libgit2 1.9 refuse the open. It has no error code of its own for it.
fn refused_format(error: &git2::Error) -> Option<UnreadFormat> {
    let message = error.message();
    if message.contains("unknown object format 'sha256'") {
        Some(UnreadFormat::Sha256)
    } else if message.contains("unsupported extension name extensions.refstorage") {
        Some(UnreadFormat::References)
    } else {
        None
    }
}
