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

use crate::Cancel;
use crate::object_id::Format;
use crate::process::{git_error, unsupported_error};
use git2::Repository;
use std::path::{Path, PathBuf};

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
            UnreadFormat::Sha256 => "uses SHA-256 object names, which the built-in engine does not write yet",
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

/// The repository at `folder` for a pointer in a repository with the names `ids`: None when its names are of the other
/// format.
pub(crate) fn open_for_pointer(folder: &Path, ids: Format) -> Result<Option<Repository>, NotOpened> {
    let repository = match Repository::open(folder) {
        Ok(repository) => repository,
        Err(error) => match refused_format(&error) {
            Some(UnreadFormat::Sha256) => return Ok(None),
            Some(format) => return Err(NotOpened::Format(format)),
            None => return Err(NotOpened::Git(error)),
        },
    };
    if Format::of(&repository).map_err(NotOpened::Git)? != ids {
        return Ok(None);
    }
    match references_not_in_files(&repository).map_err(NotOpened::Git)? {
        Some(format) => Err(NotOpened::Format(format)),
        None => Ok(Some(repository)),
    }
}

/// Whether there is a repository at `folder`, of whatever kind.
pub(crate) fn is_repository(folder: &Path) -> bool {
    match Repository::open(folder) {
        Ok(_) => true,
        Err(error) => refused_format(&error).is_some(),
    }
}

/// The format of an open repository when the engine does not read it (libgit2 2.0 opens them all). SHA-256 object names
/// are read; which writes run with them is for `write_guard` to say.
pub(crate) fn unread_format(repository: &Repository) -> Result<Option<UnreadFormat>, git2::Error> {
    Format::of(repository)?; // a kind that is not known is an error
    references_not_in_files(repository)
}

/// What is not SHA-1 with references in files. Git takes the two extensions from the repository's own `config` only.
fn special_format(repository: &Repository) -> Result<Option<UnreadFormat>, git2::Error> {
    if Format::of(repository)? != Format::Sha1 {
        return Ok(Some(UnreadFormat::Sha256));
    }
    references_not_in_files(repository)
}

fn references_not_in_files(repository: &Repository) -> Result<Option<UnreadFormat>, git2::Error> {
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

/// The refusal of a clone, a fetch or a pull whose source has names of the other format. `source` is the format there.
/// Git exchanges nothing between the two either. No address: it may hold a password.
fn source_of_the_other_format(source: Format) -> anyhow::Error {
    let words = match source {
        Format::Sha256 => {
            "The remote repository uses SHA-256 object names. Simple Git Desktop can't clone it, and a repository with \
             SHA-1 names can't fetch from it. Nothing was changed."
        }
        Format::Sha1 => {
            "The remote repository uses SHA-1 object names, and a repository with SHA-256 names can't fetch from it. \
             Nothing was changed."
        }
    };
    git_error(format!("fatal: {words}"), 128)
}

/// What a transfer that failed with `error` says when the reason is the other side's object format; None for any other
/// error and after a cancellation. libgit2 has no code of its own for it, so its class, its code and its whole text are
/// compared (`git_remote__ensure_oid_type`; the text is checked against the vendored copy below).
pub(crate) fn transfer_between_formats(error: &git2::Error, cancel: &Cancel) -> Option<anyhow::Error> {
    other_format_in(error, cancel).map(source_of_the_other_format)
}

/// As [`transfer_between_formats`], for a push.
pub(crate) fn push_between_formats(error: &git2::Error, cancel: &Cancel) -> Option<anyhow::Error> {
    let (there, here) = match other_format_in(error, cancel)? {
        Format::Sha256 => ("SHA-256", "SHA-1"),
        Format::Sha1 => ("SHA-1", "SHA-256"),
    };
    Some(git_error(
        format!(
            "fatal: The remote repository uses {there} object names, and a repository with {here} names can't push to \
             it. Nothing was changed."
        ),
        128,
    ))
}

/// The format of the other side, when `error` is libgit2's about the two formats.
fn other_format_in(error: &git2::Error, cancel: &Cancel) -> Option<Format> {
    if error.class() != git2::ErrorClass::Net || error.code() != git2::ErrorCode::GenericError || cancel.is_cancelled()
    {
        return None;
    }
    let source = match error.message() {
        "the remote uses sha256 object ids, but the repository uses sha1" => Format::Sha256,
        "the remote uses sha1 object ids, but the repository uses sha256" => Format::Sha1,
        _ => return None,
    };
    log::warn!("a transfer was refused, {:?} {:?}: {}", error.class(), error.code(), error.message());
    Some(source)
}

/// Why a clone of the folder `source` is not started, or None: also when its format cannot be read, so that the clone
/// itself says what is wrong.
pub(crate) fn refused_source(source: &Path) -> Option<anyhow::Error> {
    (format_of_source(source)? == Format::Sha256).then(|| source_of_the_other_format(Format::Sha256))
}

/// The object format of the repository at `source` (a checkout, a linked worktree, a bare repository), from the `config`
/// of its common folder, without opening it. None: there is no repository, or something cannot be read.
fn format_of_source(source: &Path) -> Option<Format> {
    // the path a file holds after `prefix`, from the folder `base`
    let path_in = |file: &Path, prefix: &[u8], base: &Path| -> Option<PathBuf> {
        let text = std::fs::read(file).ok()?;
        let end = text.iter().rposition(|byte| !matches!(byte, b'\n' | b'\r'))? + 1;
        Some(base.join(crate::paths::from_bytes(text[..end].strip_prefix(prefix)?)?))
    };
    let inside = source.join(".git");
    let git_directory = if inside.is_dir() {
        inside
    } else if inside.is_file() {
        path_in(&inside, b"gitdir: ", source)?
    } else {
        source.to_path_buf()
    };
    if !git_directory.join("HEAD").is_file() {
        return None;
    }
    let shared = git_directory.join("commondir");
    let common = if shared.exists() { path_in(&shared, b"", &git_directory)? } else { git_directory };
    let config = common.join("config");
    std::fs::read(&config).ok()?; // (a missing file is an empty one for libgit2)
    let config = git2::Config::open(&config).ok()?;
    match config.get_entry("extensions.objectformat") {
        // Git takes an extension from this file only, not from one it includes
        Ok(entry) if entry.include_depth() == 0 => match entry.value_bytes() {
            b"sha1" => Some(Format::Sha1),
            b"sha256" => Some(Format::Sha256),
            _ => None,
        },
        Ok(_) => None,
        Err(error) if error.code() == git2::ErrorCode::NotFound => Some(Format::Sha1),
        Err(_) => None,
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The errors come from the vendored libgit2, so a new version with other words fails here.
    #[test]
    fn libgit2_says_which_side_has_the_other_format_in_the_words_that_are_compared() {
        let root = std::env::temp_dir().join(format!("sgd-other-format-{}", std::process::id()));
        for (source, client, said) in [
            (git2::ObjectFormat::Sha256, git2::ObjectFormat::Sha1, "The remote repository uses SHA-256"),
            (git2::ObjectFormat::Sha1, git2::ObjectFormat::Sha256, "The remote repository uses SHA-1 "),
        ] {
            let _ = std::fs::remove_dir_all(&root);
            let make = |name: &str, format| {
                let mut options = git2::RepositoryInitOptions::new();
                Repository::init_opts(root.join(name), options.object_format(format)).unwrap()
            };
            let from = make("source", source);
            let tree = from.treebuilder(None).unwrap().write().unwrap();
            let author = git2::Signature::new("A", "a@example.invalid", &git2::Time::new(0, 0)).unwrap();
            from.commit(Some("HEAD"), &author, &author, "a", &from.find_tree(tree).unwrap(), &[]).unwrap();
            let to = make("client", client);
            let mut remote = to.remote_anonymous(root.join("source").to_str().unwrap()).unwrap();
            let error = remote.download(&["HEAD"], None).unwrap_err();
            let refusal = transfer_between_formats(&error, &Cancel::new()).unwrap_or_else(|| panic!("{error:?}"));
            assert!(refusal.to_string().contains(said), "{refusal}");
            let refusal = push_between_formats(&error, &Cancel::new()).unwrap();
            assert!(refusal.to_string().contains(said), "{refusal}");

            let cancelled = Cancel::new();
            cancelled.cancel();
            assert!(transfer_between_formats(&error, &cancelled).is_none());
            for (code, class, text) in [
                (git2::ErrorCode::Auth, error.class(), error.message().to_string()),
                (error.code(), git2::ErrorClass::Http, error.message().to_string()),
                (error.code(), error.class(), format!("{}.", error.message())),
            ] {
                assert!(transfer_between_formats(&git2::Error::new(code, class, text), &Cancel::new()).is_none());
            }
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_format_of_a_source_is_not_guessed() {
        let root = std::env::temp_dir().join(format!("sgd-source-format-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        Repository::init_bare(&root).unwrap();
        assert_eq!(format_of_source(&root), Some(Format::Sha1));
        assert_eq!(format_of_source(&root.join("no-such-folder")), None);
        let config = root.join("config");
        let whole = std::fs::read_to_string(&config).unwrap();
        for (more, expected) in [
            ("[extensions]\n\tobjectFormat = sha256\n", Some(Format::Sha256)),
            ("[extensions]\n\tobjectFormat = sha512\n", None),
            ("[broken\n", None),
        ] {
            std::fs::write(&config, format!("{whole}{more}")).unwrap();
            assert_eq!(format_of_source(&root), expected, "{more}");
        }
        std::fs::remove_file(&config).unwrap();
        assert_eq!(format_of_source(&root), None);
        std::fs::write(&config, whole).unwrap();
        std::fs::write(root.join("commondir"), "\n").unwrap();
        assert_eq!(format_of_source(&root), None);
        let _ = std::fs::remove_dir_all(&root);
    }
}
