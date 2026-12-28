//! Where the folder of a linked worktree is, by the file `gitdir` of its registration (gitrepository-layout(5)). Git writes a
//! whole path there; with `worktree.useRelativePaths`, or by `git worktree add --relative-paths`, one that begins at the
//! registration. Everything here that reads the file asks this: a worktree with such a path is there like any other.
//! (`tests/native_relative_worktrees.rs` holds it against Git.)

use std::path::{Component, Path, PathBuf};

pub(crate) struct Place {
    /// The worktree's `.git` file.
    pub(crate) dot_git: PathBuf,
    /// Its folder in the words of Git: a whole path as it is written, a relative one with every link resolved.
    pub(crate) folder: PathBuf,
}

/// None: the file cannot be read or is empty, or what it names can be no path here.
pub(crate) fn of(registration: &Path) -> Option<Place> {
    recorded(registration, &crate::plain_file::read(&registration.join("gitdir")).ok()?)
}

/// [`of`], from what the file holds.
pub(crate) fn recorded(registration: &Path, text: &[u8]) -> Option<Place> {
    let line = text.trim_ascii_end();
    if line.is_empty() {
        return None;
    }
    let (named, is_dot_git) = line.strip_suffix(b"/.git").map_or((line, false), |folder| (folder, true));
    let named = crate::paths::from_bytes(named)?;
    let folder = if named.is_absolute() { named } else { as_shown(followed(registration, &named)) };
    Some(Place { dot_git: if is_dot_git { folder.join(".git") } else { folder.clone() }, folder })
}

/// Where `path` leads from the folder `from`, with every link resolved. What is not there goes by its name alone: `from` can
/// be a folder that is gone, and a `..` behind it leads to what held it.
pub(crate) fn followed(from: &Path, path: &Path) -> PathBuf {
    let whole = from.join(path);
    if let Ok(there) = std::fs::canonicalize(&whole) {
        return there;
    }
    let mut at = PathBuf::new();
    for part in whole.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => drop(at.pop()),
            part => {
                at.push(part);
                at = std::fs::canonicalize(&at).unwrap_or(at);
            }
        }
    }
    at
}

/// (one whose name is no text stays as the disk has it: a spelling of it would be another folder)
fn as_shown(path: PathBuf) -> PathBuf {
    if path.to_str().is_none() { path } else { crate::native_worktrees::real_text(&path).into() }
}
