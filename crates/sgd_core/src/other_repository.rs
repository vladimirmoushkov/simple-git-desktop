//! Which kinds of repository the engine works in: `Git::open` asks [`formats_of`] for the repository of the call.
//! A repository that is not the one the call is for (a submodule, a repository inside the working folder, the target of a
//! push into a folder) is met later, under the write lock of another one, so [`open`] asks the same before the first write.
//!
//! libgit2 1.9 refused a repository with SHA-256 object names or a reftable at every open. libgit2 2.0 opens both, while
//! most of the engine's own writes are proven for SHA-1 names and references in files only: they could write an id of the
//! wrong kind into an index, or `HEAD` and a log as files into a reftable repository. [`open`] gives the same refusal
//! with either libgit2.
//!
//! `write_guard` asks the same question of the repository a write is for.
//!
//! The two answers are apart, because `Git::open` takes both formats for reading while a write still meets such a
//! repository under another one's lock, where `write_guard` does not see it.

use crate::Cancel;
use crate::errors::{git_error, unsupported_error};
use crate::object_id::Format;
use crate::paths::full_path;
use crate::state::Formats;
use git2::Repository;
use std::path::{Path, PathBuf};

/// What the engine does not write yet in another repository, of what Git makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnwrittenFormat {
    /// Where the repository of the call has SHA-256 names.
    Sha1,
    Sha256,
    References,
}

impl UnwrittenFormat {
    /// The end of a sentence that starts with the repository's name.
    pub(crate) fn reason(self) -> &'static str {
        match self {
            UnwrittenFormat::Sha1 => "uses SHA-1 object names, and this repository uses SHA-256 ones",
            UnwrittenFormat::Sha256 => "uses SHA-256 object names, which the built-in engine does not write yet",
            UnwrittenFormat::References => {
                "keeps its references in a reftable (extensions.refStorage), which the built-in engine does not write yet"
            }
        }
    }
}

/// Why [`open`] gave no repository.
#[derive(Debug)]
pub(crate) enum NotOpened {
    Format(UnwrittenFormat),
    /// It is on another computer and has no entry in `safe.directory`: the whole message.
    Untrusted(String),
    Git(git2::Error),
}

impl NotOpened {
    /// The error of a call that needed the repository; `what` names it ("the submodule 'libs/one'").
    pub(crate) fn into_error(self, operation: &str, what: &str) -> anyhow::Error {
        match self {
            NotOpened::Format(format) => unsupported_error(operation, format!("{what} {}", format.reason())),
            NotOpened::Untrusted(why) => git_error(why, 128),
            NotOpened::Git(error) => git_error(format!("fatal: {}", error.message()), 128),
        }
    }

    fn from(error: git2::Error, untrusted: impl FnOnce() -> Option<String>) -> NotOpened {
        match refused_format(&error) {
            Some(format) => NotOpened::Format(format),
            None if error.code() == git2::ErrorCode::Owner => {
                untrusted().map_or(NotOpened::Git(error), NotOpened::Untrusted)
            }
            None => NotOpened::Git(error),
        }
    }
}

/// The repository at `folder` (or at the Git folder `folder`), or why it is not one the engine works in.
pub(crate) fn open(folder: &Path) -> Result<Repository, NotOpened> {
    let opened = Repository::open(folder);
    worked_in(opened.map_err(|error| NotOpened::from(error, || crate::native_open::untrusted(folder)))?, Format::Sha1)
}

/// As [`open`], for a push into the folder, from a repository with the object names `ids`.
pub(crate) fn open_target(folder: &Path, ids: Format) -> Result<Repository, NotOpened> {
    let opened = Repository::open_target(folder);
    worked_in(opened.map_err(|error| NotOpened::from(error, || crate::native_open::untrusted_target(folder)))?, ids)
}

fn worked_in(repository: Repository, ids: Format) -> Result<Repository, NotOpened> {
    match special_format(&repository, ids).map_err(NotOpened::Git)? {
        Some(format) => Err(NotOpened::Format(format)),
        None => Ok(repository),
    }
}

/// The repository at `folder` for a pointer in a repository with the names `ids`: None when its names are of the other
/// format. Only its HEAD is read, so it may be in a reftable.
pub(crate) fn open_for_pointer(folder: &Path, ids: Format) -> Result<Option<Repository>, NotOpened> {
    let repository = match Repository::open(folder) {
        Ok(repository) => repository,
        Err(error) => match refused_format(&error) {
            Some(UnwrittenFormat::Sha256) => return Ok(None),
            Some(format) => return Err(NotOpened::Format(format)),
            None => return Err(NotOpened::Git(error)),
        },
    };
    let same = Format::of(&repository).map_err(NotOpened::Git)? == ids;
    Ok(same.then_some(repository))
}

/// Whether the folder has a repository of its own for `git status` and `git add`, when no file below it is tracked: it is
/// one row then, and one pointer. Any other `.git` is passed over, and the files beside it are listed and staged like those
/// of every folder: a file that leads nowhere (a submodule or a worktree that was copied or moved), an empty folder, a
/// damaged one. What decides was found by running Git 2.56.1 on one kind of `.git` after the other
/// (`tests/native_junk_git.rs`): `HEAD`, and the folders `objects` and `refs`. Not the configuration, the format, the owner,
/// or whether there is a commit, so this says yes to repositories that libgit2 does not open.
pub(crate) fn is_at(folder: &Path) -> bool {
    let dot_git = folder.join(".git");
    let git_directory = match dot_git.metadata() {
        Ok(found) if found.is_dir() => dot_git,
        Ok(found) if found.is_file() && found.len() <= LONGEST_POINTER => match named_in(&dot_git, folder) {
            Ok(Some(named)) => named,
            Ok(None) => return false,
            Err(error) => return is_unknown(&error),
        },
        // (nothing there, or a link that leads to nothing)
        _ => return false,
    };
    let common = match crate::held_file::read(git_directory.join("commondir")) {
        // (Git stops at an empty one, whatever it was asked: the folder stays closed)
        Ok(text) => match without_line_end(&text) {
            b"" => return true,
            named => match crate::paths::from_bytes(named) {
                Some(named) => full_path(git_directory.join(named)),
                None => return false,
            },
        },
        Err(error) if is_unknown(&error) => return true,
        Err(_) => git_directory.clone(),
    };
    let head = git_directory.join("HEAD");
    let is_head = match head.symlink_metadata() {
        // (the oldest way to name the branch)
        Ok(found) if crate::links::is_link(&found) => {
            std::fs::read_link(&head).is_ok_and(|to| to.as_os_str().as_encoded_bytes().starts_with(b"refs/"))
        }
        Ok(found) if found.is_file() => match crate::held_file::read(&head) {
            Ok(text) => names_a_commit_or_a_branch(&text),
            Err(error) => is_unknown(&error),
        },
        _ => false,
    };
    is_head && ["objects", "refs"].iter().all(|name| can_be_entered(&common.join(name)))
}

/// A `.git` file is a line; Git reads none that is longer.
const LONGEST_POINTER: u64 = 1 << 20;

/// The folder that a `.git` file names, from the folder it is in.
fn named_in(dot_git: &Path, folder: &Path) -> std::io::Result<Option<PathBuf>> {
    let text = crate::held_file::read(dot_git)?;
    let named = without_line_end(&text).strip_prefix(b"gitdir: ").filter(|named| !named.is_empty());
    Ok(named.and_then(|named| crate::paths::named_by_gitdir(folder, named)))
}

fn without_line_end(text: &[u8]) -> &[u8] {
    let end = text.iter().rposition(|byte| !matches!(byte, b'\n' | b'\r')).map_or(0, |last| last + 1);
    &text[..end]
}

/// An id, whatever stands behind it, or `ref: ` with a name in `refs/`.
fn names_a_commit_or_a_branch(head: &[u8]) -> bool {
    match head.strip_prefix(b"ref:") {
        Some(name) => name.trim_ascii_start().starts_with(b"refs/"),
        None => crate::object_id::begins_with_an_id(head),
    }
}

/// Whether the folder is there and the names in it can be asked for. (Git for Windows takes a file in its place for the folder, a
/// known difference: docs/ARCHITECTURE.md, "A folder with a `.git` that is no repository".)
fn can_be_entered(folder: &Path) -> bool {
    // (Windows has no such right, and takes the dot for a part of the name in a `\\?\` path)
    let inside = if cfg!(windows) { folder.to_path_buf() } else { folder.join(".") };
    inside.metadata().is_ok_and(|found| found.is_dir())
}

/// A file that is there and gives no answer: not one that is closed to us, which is no repository to Git either. The folder
/// then stays one row, so that "Stage all" does not take the files of another repository.
fn is_unknown(error: &std::io::Error) -> bool {
    !crate::not_there::is_absent(error) && error.kind() != std::io::ErrorKind::PermissionDenied
}

/// How an open repository is kept; one that is not known is an error. All of them are read; which writes run in them is for
/// `write_guard` to say.
pub(crate) fn formats_of(repository: &Repository) -> Result<Formats, git2::Error> {
    let own = repository.config()?.open_level(git2::ConfigLevel::Local);
    if let Ok(own) = &own
        && let Some(wrong) = crate::object_id::format_from_an_include(own)?
    {
        return Err(git2::Error::from_str(&wrong));
    }
    let ids = Format::of(repository)?;
    if Format::named_in(&own)? != ids {
        // (the engine asks the configuration again later, without libgit2)
        return Err(git2::Error::from_str("the object format is not the one the configuration names"));
    }
    Ok(Formats { ids, tables: crate::ref_store::tables_named_in(&own)? })
}

/// What is not `ids` with references in files. Git takes the two extensions from the repository's own `config` only.
fn special_format(repository: &Repository, ids: Format) -> Result<Option<UnwrittenFormat>, git2::Error> {
    let kept = formats_of(repository)?;
    Ok(match kept.ids {
        Format::Sha256 if ids != kept.ids => Some(UnwrittenFormat::Sha256),
        Format::Sha1 if ids != kept.ids => Some(UnwrittenFormat::Sha1),
        _ => kept.tables.then_some(UnwrittenFormat::References),
    })
}

/// The refusal of a submodule's clone, a fetch or a pull whose source has names of the other format, `source`. Git exchanges
/// nothing between the two either. No address: it may hold a password.
fn source_of_the_other_format(source: Format) -> anyhow::Error {
    let words = match source {
        Format::Sha256 => {
            "The remote repository uses SHA-256 object names, and a repository with SHA-1 names can't fetch from it. \
             Nothing was changed."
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

/// Why a submodule is not cloned from the folder `source` into a repository with SHA-1 names, or None: also when its format
/// cannot be read, so that the clone itself says what is wrong.
pub(crate) fn refused_source(source: &Path) -> Option<anyhow::Error> {
    (format_of_source(source)? == Format::Sha256).then(|| source_of_the_other_format(Format::Sha256))
}

/// The object format of the repository at `source` (a checkout, a linked worktree, a bare repository), from the `config`
/// of its common folder, without opening it. None: there is no repository, or something cannot be read.
pub(crate) fn format_of_source(source: &Path) -> Option<Format> {
    // the path a file holds after `prefix`, from the folder `base`
    let path_in = |file: &Path, prefix: &[u8], base: &Path| -> Option<PathBuf> {
        let text = crate::held_file::read(file).ok()?;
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
    crate::held_file::read(&config).ok()?; // (a missing file is an empty one for libgit2)
    let config = git2::Config::open(&config).ok()?;
    match config.get_entry("extensions.objectformat") {
        // Git takes an extension from this file only, not from one it includes
        // Without a value Git stops ("missing value for 'extensions.objectformat'"): not a format that can be read.
        Ok(entry) if entry.include_depth() == 0 => match entry.has_value().then(|| entry.value_bytes()) {
            Some(b"sha1") => Some(Format::Sha1),
            Some(b"sha256") => Some(Format::Sha256),
            _ => None,
        },
        Ok(_) => None,
        Err(error) if error.code() == git2::ErrorCode::NotFound => Some(Format::Sha1),
        Err(_) => None,
    }
}

/// The format that made libgit2 1.9 refuse the open. It has no error code of its own for it.
fn refused_format(error: &git2::Error) -> Option<UnwrittenFormat> {
    let message = error.message();
    if message.contains("unknown object format 'sha256'") {
        Some(UnwrittenFormat::Sha256)
    } else if message.contains("unsupported extension name extensions.refstorage") {
        Some(UnwrittenFormat::References)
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
