//! The files of Git LFS whose content is in the working folder and not in the repository's store. The status calls them
//! unchanged (they are what their pointer names), and so do Git and git-lfs; but with the folder their content goes.

use super::pointer::{self, Pointer};
use crate::model::RepositoryLocation;
use git2::{ObjectType, Repository};
use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::Path;

/// A file of the index whose blob is a pointer.
pub(crate) struct Entry {
    path: Vec<u8>,
    text: Vec<u8>,
    pointer: Pointer,
}

/// The working folder of a repository.
#[derive(Clone, Copy)]
pub(crate) struct Folder<'a> {
    path: &'a Path,
    /// Its Git folder, when the working folder is not where that one says.
    git_directory: Option<&'a Path>,
}

impl<'a> Folder<'a> {
    pub(crate) fn at(path: &'a Path) -> Folder<'a> {
        Folder { path, git_directory: None }
    }

    /// `path` was moved, so its `.git` file may lead nowhere.
    pub(crate) fn set_aside(path: &'a Path, git_directory: &'a Path) -> Folder<'a> {
        Folder { path, git_directory: Some(git_directory) }
    }

    fn open(self) -> Result<Repository, git2::Error> {
        match self.git_directory {
            Some(git_directory) => crate::native::open_without_folder(git_directory),
            None => Repository::open(self.path),
        }
    }
}

/// `work`, and the files of `folder` whose blobs are pointers, looked for at the same time on another thread.
pub(crate) fn beside<T>(folder: Folder<'_>, work: impl FnOnce() -> T) -> (T, Result<Vec<Entry>, String>) {
    std::thread::scope(|scope| {
        let looking = std::thread::Builder::new().spawn_scoped(scope, || {
            crate::native_write::marks::start();
            let found = pointers(folder);
            crate::native_write::marks::mark("headers read");
            (found, crate::native_write::marks::take())
        });
        let done = work();
        crate::native_write::marks::mark("proof: made");
        let found = match looking {
            Ok(looking) => {
                let (found, steps) = looking
                    .join()
                    .unwrap_or_else(|_| (Err("the look at its files stopped".to_string()), String::new()));
                crate::native_write::marks::mark(&format!("pointers waited for [{steps}]"));
                found
            }
            // (no thread to be had)
            Err(_) => pointers(folder),
        };
        (done, found)
    })
}

/// Every blob is looked at, whatever the attributes say: a file stays unchanged when the rule that made its pointer is
/// gone (`git status` compares its stat only), and the index has the size of the file, not of the blob.
fn pointers(folder: Folder<'_>) -> Result<Vec<Entry>, String> {
    let git = |error: git2::Error| error.message().to_string();
    let repo = folder.open().map_err(git)?;
    let odb = repo.odb().map_err(git)?;
    let mut found = Vec::new();
    crate::native_write::marks::mark("opened");
    for entry in repo.index().map_err(git)?.iter().filter(|entry| entry.mode & 0o170000 == 0o100000) {
        let (size, kind) = odb.read_header(entry.id).map_err(git)?;
        if kind != ObjectType::Blob || !(pointer::SHORTEST..pointer::LIMIT).contains(&size) {
            continue;
        }
        let blob = odb.read(entry.id).map_err(git)?;
        if let Some(pointer) = pointer::decode(blob.data()) {
            found.push(Entry { path: entry.path, text: blob.data().to_vec(), pointer });
        }
    }
    Ok(found)
}

/// The paths of those of `pointers` whose content is only here, without those of `changed`. Each object is read whole:
/// one that is damaged is none, and one that is in `goes` is none either: that folder goes, with `folder` in it or being it.
/// With `compared` a file must also hold what its object does: its times can hide an edit. (Not told of a pointer with
/// extensions, whose object is what a program made of the file.)
/// Err: why it cannot be told.
pub(crate) fn only_here(
    location: &RepositoryLocation,
    folder: Folder<'_>,
    goes: &Path,
    pointers: Vec<Entry>,
    changed: &HashSet<&str>,
    compared: bool,
) -> Result<Vec<String>, String> {
    if pointers.is_empty() {
        return Ok(Vec::new());
    }
    let git = |error: git2::Error| error.message().to_string();
    let config = folder.open().and_then(|repo| repo.config()).map_err(git)?;
    // (set to anything, a value that cannot be read too)
    let elsewhere = !matches!(crate::config_value::bytes(&config, "lfs.storage"), Ok(None));
    let mut found = Vec::new();
    for Entry { path, text, pointer } in pointers {
        let shown = String::from_utf8_lossy(&path).into_owned();
        // (two names that are no text can be shown alike: such a file is rather counted twice than not at all)
        if std::str::from_utf8(&path).is_ok_and(|path| changed.contains(path)) {
            continue;
        }
        let path = crate::paths::from_bytes(&path).ok_or_else(|| format!("{shown} has a name that is not text"))?;
        let file = folder.path.join(path);
        if !holds_content(&file, &text, &pointer).map_err(|error| format!("{shown}: {error}"))? {
            continue;
        }
        if elsewhere {
            return Err(format!("lfs.storage is set, which is not followed here yet, and {shown} is a Git LFS file"));
        }
        let stored = is_stored(&location.common_directory, goes, &pointer)
            .map_err(|error| format!("the object of {shown}: {error}"))?;
        if !stored || compared && !pointer.extended && crate::native_lfs::sha256(&file, &|| false) != Some(pointer.oid)
        {
            found.push(shown);
        }
    }
    Ok(found)
}

/// Whether an unchanged file is the content, not its pointer (which is all that a clone without git-lfs writes; its line
/// ends can be others). An empty content is no loss. The size that the pointer names does not tell: it is the object's,
/// which an extension of git-lfs makes another one than the file's.
fn holds_content(file: &Path, blob: &[u8], pointer: &Pointer) -> std::io::Result<bool> {
    let size = match std::fs::symlink_metadata(file) {
        Ok(meta) if meta.is_file() => meta.len(),
        Ok(_) => return Ok(false),
        Err(error) if crate::not_there::is_absent(&error) => return Ok(false),
        Err(error) => return Err(error),
    };
    if size == 0 {
        return Ok(false);
    }
    if size >= pointer::LIMIT as u64 {
        return Ok(true);
    }
    let bytes = std::fs::read(file)?;
    Ok(bytes != blob && pointer::decode(&bytes).as_ref() != Some(pointer))
}

/// Links are followed (a store may well be on another disk), but not into the folder that goes.
fn is_stored(common_directory: &Path, goes: &Path, pointer: &Pointer) -> std::io::Result<bool> {
    let oid = &pointer.oid;
    let object = common_directory.join("lfs").join("objects").join(&oid[..2]).join(&oid[2..4]).join(oid);
    match std::fs::metadata(&object) {
        Ok(meta) if meta.is_file() && meta.len() == pointer.size => {}
        Ok(_) => return Ok(false),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => return Ok(false),
        Err(error) => return Err(error),
    }
    if std::fs::canonicalize(&object)?.starts_with(std::fs::canonicalize(goes)?) {
        return Ok(false);
    }
    match crate::native_lfs::sha256(&object, &|| false) {
        Some(found) => Ok(found == *oid),
        None => Err(std::io::Error::other("it could not be read")),
    }
}
