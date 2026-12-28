//! A folder that is to be deleted is moved out of the way first, with one rename, so that it can be looked at once more where
//! no program finds it by its path, and put back whole. For the removals: a submodule, a half-made worktree.

use crate::links::is_link;
use std::collections::HashMap;
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Why a path could not be looked at.
pub(crate) type NotSeen = (PathBuf, Error);

/// Every entry of `folder`, links not followed. An entry that cannot be read is an error: it could hide what is asked for.
pub(crate) fn entries(folder: &Path) -> std::result::Result<Vec<(PathBuf, std::fs::Metadata)>, NotSeen> {
    let not_seen = |error| (folder.to_path_buf(), error);
    let read = std::fs::read_dir(folder).map_err(not_seen)?;
    read.map(|entry| {
        let path = entry.map_err(not_seen)?.path();
        match path.symlink_metadata() {
            Ok(meta) => Ok((path, meta)),
            Err(error) => Err((path, error)),
        }
    })
    .collect()
}

/// The files below `folder`, by their paths from it and in the order of these; a link is one.
pub(crate) fn files_in(folder: &Path) -> std::result::Result<Vec<PathBuf>, NotSeen> {
    let mut files = Vec::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(at) = folders.pop() {
        for (path, meta) in entries(&at)? {
            match meta.is_dir() && !is_link(&meta) {
                true => folders.push(path),
                false => files.push(path.strip_prefix(folder).unwrap_or(&path).to_path_buf()),
            }
        }
    }
    // (a disk lists a folder in any order, and a person is shown the first of these)
    files.sort();
    Ok(files)
}

/// A path from a folder as the person sees it.
pub(crate) fn shown(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// A file that is lost, as it stood when it was looked at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LostFile {
    /// The path from the folder that goes. One that is gone is another than one that is there.
    pub name: String,
    /// None: it is gone, or could not be looked at.
    pub stands: Option<Stood>,
}

/// What another write to a file changes, by one look at it. A folder (a submodule at another commit) has none of it: its files
/// are counted by themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stood {
    kind: (bool, bool),
    size: u64,
    modified: Option<std::time::SystemTime>,
    /// Unix only: elsewhere the file would have to be opened for it.
    changed: Option<i128>,
}

impl LostFile {
    pub(crate) fn at(path: &Path, name: String) -> LostFile {
        let stands = path.symlink_metadata().ok().map(|meta| match meta.is_dir() {
            true => Stood { kind: (true, false), size: 0, modified: None, changed: None },
            false => Stood {
                kind: (false, is_link(&meta)),
                size: meta.len(),
                modified: meta.modified().ok(),
                changed: if cfg!(unix) { crate::native_lfs::change_stamp(path, &meta) } else { None },
            },
        });
        LostFile { name, stands }
    }
}

/// The files of `now` that are not in `agreed` as they are, as a person is told: those that are not there at all, and those that
/// were written again since. (Two names that are no text can be shown alike.)
pub(crate) fn beyond<'a>(
    now: impl Iterator<Item = &'a LostFile>,
    agreed: impl Iterator<Item = &'a LostFile>,
) -> Vec<String> {
    let mut known: HashMap<&str, Vec<Option<Stood>>> = HashMap::new();
    for file in agreed {
        known.entry(&file.name).or_default().push(file.stands);
    }
    let mut more = Vec::new();
    for file in now {
        let Some(there) = known.get_mut(file.name.as_str()).filter(|there| !there.is_empty()) else {
            more.push(file.name.clone());
            continue;
        };
        match there.iter().position(|stood| *stood == file.stands) {
            Some(at) => drop(there.swap_remove(at)),
            None => {
                there.pop();
                more.push(format!("{} (written again)", file.name));
            }
        }
    }
    more
}

/// The files that a removal would lose, as they stood when they were looked at: what a person agrees to is this, and a file
/// that was written again since is not in it. One made of names alone agrees to no file that is there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LostFiles(pub(crate) Vec<LostFile>);

impl LostFiles {
    /// By their paths from the folder.
    pub fn names(&self) -> impl ExactSizeIterator<Item = &str> {
        self.0.iter().map(|file| file.name.as_str())
    }
}

impl FromIterator<String> for LostFiles {
    fn from_iter<T: IntoIterator<Item = String>>(names: T) -> LostFiles {
        LostFiles(names.into_iter().map(|name| LostFile { name, stands: None }).collect())
    }
}

/// Some of `names` for a message, and how many others there are.
pub(crate) fn named(names: &[&str]) -> String {
    const NAMED: usize = 5;
    let mut some = names[..names.len().min(NAMED)].join(", ");
    if names.len() > NAMED {
        some.push_str(&format!(", {} more", names.len() - NAMED));
    }
    some
}

/// The names that removals of this process use now.
static IN_USE: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn in_use() -> std::sync::MutexGuard<'static, Vec<String>> {
    IN_USE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The name of a folder that is set aside. While it lives nobody takes the folder for a leftover.
pub(crate) struct Name(String);

impl std::ops::Deref for Name {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

impl Drop for Name {
    fn drop(&mut self) {
        in_use().retain(|name| *name != self.0);
    }
}

/// A new name for a folder that is set aside.
pub(crate) fn name(prefix: &str) -> Name {
    let name = format!("{prefix}{}", crate::revisions::unique_name());
    in_use().push(name.clone());
    Name(name)
}

/// Whether a removal by this process is at work with the folder of this name.
pub(crate) fn is_in_use(name: &str) -> bool {
    in_use().iter().any(|known| known == name)
}

/// Renames `folder` to `name` in the Git folder, or beside itself when that is another volume. The answer is where it is now.
pub(crate) fn to(folder: &Path, git_directory: &Path, name: &str) -> Result<PathBuf> {
    let aside = git_directory.join(name);
    match std::fs::rename(folder, &aside) {
        Ok(()) => Ok(aside),
        Err(error) if error.kind() == ErrorKind::CrossesDevices => {
            let aside = folder.with_file_name(name);
            std::fs::rename(folder, &aside).map(|()| aside)
        }
        Err(error) => Err(error),
    }
}

/// The folder that was set aside under its name again, unless a program has put something there.
pub(crate) fn put_back(aside: &Path, folder: &Path) -> Result<()> {
    if has_something(folder) {
        return Err(Error::new(ErrorKind::AlreadyExists, "a program has put something in its place meanwhile"));
    }
    // (an empty folder: only Unix renames over one)
    let _ = std::fs::remove_dir(folder);
    std::fs::rename(aside, folder)
}

/// Whether anything but an empty folder is at `path`.
pub(crate) fn has_something(path: &Path) -> bool {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_dir() && !is_link(&meta) => {
            std::fs::read_dir(path).map_or(true, |mut entries| entries.next().is_some())
        }
        Ok(_) => true,
        Err(error) => !crate::not_there::is_missing(&error),
    }
}

/// What earlier removals that were stopped left in `places`, by the prefix of their names.
pub(crate) fn left(places: &[&Path], prefix: &str) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = places
        .iter()
        .filter_map(|place| std::fs::read_dir(place).ok())
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(prefix))
        .map(|entry| entry.path())
        .collect();
    found.sort();
    found.dedup();
    found
}
