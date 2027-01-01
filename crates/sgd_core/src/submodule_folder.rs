//! The folder of a submodule in a checkout. Whoever reads or writes in one asks for a [`SubmoduleFolder`], which only
//! this file makes: a path that leads out of the checkout and a link on the way are refused there, once for all callers.
//! Git 2.56.1 refuses the link too (`tests/native_submodule_folder.rs`). On Windows a junction counts as a link; a folder of
//! OneDrive doesn't.
//!
//! The way is looked at again before each write. Between that look and the write a program can still put a link there:
//! the systems have no call that all the writes here could use to rule it out.

use crate::errors::git_error;
use crate::links::is_link;
use crate::native_write::path_rules::{System, cannot_be_held, is_dot_git_anywhere};
use crate::paths::full_path;
use anyhow::Result;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// What is at the path of a submodule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stands {
    Folder,
    Nothing,
    /// A file, there or in the place of a folder above.
    File,
    /// A link in the place of the submodule's folder.
    Link,
    /// A link in the place of a folder above.
    BehindALink,
}

/// The folder of a submodule, of which no part was a link when it was made. [`SubmoduleFolder::check`] asks again.
#[derive(Debug, Clone)]
pub(crate) struct SubmoduleFolder {
    /// The outermost checkout; how that one is reached is the person's.
    top: PathBuf,
    /// From `top`, through the submodules around this one.
    whole: String,
    /// As its own superproject has it.
    path: String,
    folder: PathBuf,
}

impl std::ops::Deref for SubmoduleFolder {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.folder
    }
}

impl AsRef<Path> for SubmoduleFolder {
    fn as_ref(&self) -> &Path {
        &self.folder
    }
}

impl SubmoduleFolder {
    /// The folder of the submodule `path` of the checkout `worktree`. What is there, if anything, is for the caller to
    /// say ([`SubmoduleFolder::stands`]); a link is refused.
    pub(crate) fn of(worktree: &Path, path: &str) -> Result<SubmoduleFolder> {
        let found = Self::unchecked(worktree, path.to_string(), path)?;
        found.check()?;
        Ok(found)
    }

    /// The folder of the submodule `path` in the checkout of this one: also looked at from the outermost checkout down.
    pub(crate) fn inside(&self, path: &str) -> Result<SubmoduleFolder> {
        let found = Self::unchecked(&self.top, format!("{}/{path}", self.whole), path)?;
        found.check()?;
        Ok(found)
    }

    /// What is at `path` in the checkout `worktree`, for a caller that goes on past a link. At a path that no folder of the
    /// checkout can have is nothing.
    pub(crate) fn look(worktree: &Path, path: &str) -> Result<Stands> {
        Self::unchecked(worktree, path.to_string(), path).map_or(Ok(Stands::Nothing), |found| found.stands())
    }

    /// The checked folder, for a caller that only reads: None when something is refused.
    pub(crate) fn to_read(worktree: &Path, path: &str) -> Option<SubmoduleFolder> {
        Self::of(worktree, path).ok()
    }

    fn unchecked(top: &Path, whole: String, path: &str) -> Result<SubmoduleFolder> {
        if path.is_empty()
            || path.starts_with('/')
            || path.contains(['\\', ':', '\0'])
            || path.split('/').any(|part| matches!(part, "" | "." | "..") || is_dot_git_anywhere(part))
            || cannot_be_held(path, System::here())
        {
            return Err(git_error(format!("fatal: refusing to use the submodule path '{path}'"), 128));
        }
        let folder = full_path(top.join(&whole));
        Ok(SubmoduleFolder { top: top.to_path_buf(), whole, path: path.to_string(), folder })
    }

    /// As its own superproject has it.
    pub(crate) fn path(&self) -> &str {
        &self.path
    }

    /// Refuses a link that is there now.
    pub(crate) fn check(&self) -> Result<()> {
        match self.stands()? {
            Stands::Link | Stands::BehindALink => Err(self.linked()),
            Stands::Folder | Stands::Nothing | Stands::File => Ok(()),
        }
    }

    pub(crate) fn linked(&self) -> anyhow::Error {
        git_error(format!("fatal: expected submodule path '{}' not to be a symbolic link", self.path), 128)
    }

    /// One look per folder from the outermost checkout down. What cannot be looked at is an error: it could be a link.
    pub(crate) fn stands(&self) -> Result<Stands> {
        let mut at = self.top.clone();
        let mut parts = self.whole.split('/').peekable();
        while let Some(part) = parts.next() {
            at.push(part);
            match at.symlink_metadata() {
                Ok(meta) if is_link(&meta) => {
                    return Ok(if parts.peek().is_none() { Stands::Link } else { Stands::BehindALink });
                }
                Ok(meta) if meta.is_dir() => {}
                Ok(_) => return Ok(Stands::File),
                Err(error) if crate::not_there::is_missing(&error) => return Ok(Stands::Nothing),
                Err(error) => {
                    let text = format!("fatal: the submodule path '{}' could not be looked at", self.path);
                    return Err(git_error(format!("{text} ({}: {error})", full_path(&at).display()), 128));
                }
            }
        }
        Ok(Stands::Folder)
    }

    /// The folder as a place for a new checkout: not there yet, or empty.
    pub(crate) fn refuse_unless_new(&self) -> Result<()> {
        let in_the_way = || {
            let shown = self.folder.display().to_string().replace('\\', "/");
            git_error(format!("fatal: destination path '{shown}' already exists and is not an empty directory."), 128)
        };
        match self.stands()? {
            Stands::Link | Stands::BehindALink => Err(self.linked()),
            Stands::Folder => match std::fs::read_dir(&self.folder).map(|mut entries| entries.next().is_none()) {
                Ok(true) => Ok(()),
                Ok(false) => Err(in_the_way()),
                Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
                Err(error) => Err(git_error(format!("fatal: cannot read '{}': {error}", self.folder.display()), 128)),
            },
            Stands::Nothing => Ok(()),
            Stands::File => Err(in_the_way()),
        }
    }
}

/// Windows marks links and harmless things (a folder of OneDrive, a deduplicated file) with one attribute; the tag beside it
/// tells them apart.
#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::index_tests::common::marked::{LEADS_ELSEWHERE, NOBODYS, mark};
    use std::os::windows::fs::MetadataExt;

    #[test]
    fn a_folder_with_a_mark_that_leads_nowhere_is_no_link() {
        let top = std::env::temp_dir().join(format!("sgd-marked-folder-{}", std::process::id()));
        std::fs::create_dir(&top).unwrap();
        for (name, tag, stands) in
            [("cloud", NOBODYS, Stands::Folder), ("link", NOBODYS | LEADS_ELSEWHERE, Stands::Link)]
        {
            let at = top.join(name);
            std::fs::create_dir(&at).unwrap();
            mark(&at, tag);
            let meta = at.symlink_metadata().unwrap();
            let found = SubmoduleFolder::look(&top, name).unwrap();
            std::fs::remove_dir(&at).unwrap();
            assert_ne!(meta.file_attributes() & 0x400, 0, "{name}: the mark is there");
            assert_eq!(is_link(&meta), stands == Stands::Link, "{name}");
            assert!(found == stands, "{name}");
        }
        std::fs::remove_dir(&top).unwrap();
    }
}

#[cfg(test)]
mod root_tests {
    use super::*;

    /// An index with such a path is not read, so that no operation gets here with one. It is refused here all the same.
    #[test]
    fn a_path_that_starts_at_the_root_of_the_disk_is_refused() {
        let top = std::env::temp_dir().join(format!("sgd-submodule-folder-{}", crate::revisions::unique_name()));
        let (work, far) = (top.join("work"), top.join("far"));
        std::fs::create_dir_all(work.join("sub")).unwrap();
        std::fs::create_dir(&far).unwrap();
        let path = far.to_str().unwrap().replace('\\', "/");
        let words = format!("fatal: refusing to use the submodule path '{path}'");
        assert_eq!(SubmoduleFolder::of(&work, &path).unwrap_err().to_string(), words);
        let sub = SubmoduleFolder::of(&work, "sub").unwrap();
        assert_eq!(sub.inside(&path).unwrap_err().to_string(), words);
        assert_eq!(SubmoduleFolder::look(&work, &path).unwrap(), Stands::Nothing);
        assert!(SubmoduleFolder::to_read(&work, &path).is_none());
        // (the folder is there)
        assert_eq!(SubmoduleFolder::look(&top, "far").unwrap(), Stands::Folder);
        std::fs::remove_dir_all(&top).unwrap();
    }
}
