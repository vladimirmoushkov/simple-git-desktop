//! Which file of a reference is another one's. A disk that ignores capitals (or takes the two forms of an accent for one) opens
//! `Topic` for `topic` as well. With one branch only that is right: HEAD says `topic` after `git checkout topic`, and every action
//! goes on with the file of `Topic`, as Git does. But where `topic` is a branch of its own beside it, in `packed-refs`, whoever
//! deletes or moves `topic` by its name takes the other branch. So there the disk is asked for its own list of names, each
//! folder once.

use super::refs::disk_ignores_case;
use crate::process::git_error;
use crate::same_names::{both_accents, composed, same_file};
use anyhow::Result;
use git2::{Oid, Repository};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Made for one operation, under its locks: the lists are not read again.
pub(crate) struct OwnNames {
    root: PathBuf,
    /// Whether a file can answer for another name here at all.
    merges: bool,
    lists: HashMap<PathBuf, HashSet<OsString>>,
}

impl OwnNames {
    /// The references of the repository.
    pub fn of_refs(common: &Path) -> OwnNames {
        Self::below(common, common.to_path_buf())
    }

    /// Their reflogs.
    pub fn of_logs(common: &Path) -> OwnNames {
        Self::below(common, common.join("logs"))
    }

    fn below(common: &Path, root: PathBuf) -> OwnNames {
        OwnNames { root, merges: both_accents() || disk_ignores_case(common), lists: HashMap::new() }
    }

    /// Whether the disk can open one file for two names at all.
    pub fn merges(&self) -> bool {
        self.merges
    }

    /// The name that the disk lists for the file that it opens for `full`; `None` without a file.
    pub fn listed(&mut self, full: &str) -> Result<Option<String>> {
        if !self.root.join(full).is_file() {
            return Ok(None);
        }
        if !self.merges {
            return Ok(Some(full.to_string()));
        }
        let (mut folder, mut found) = (self.root.clone(), Vec::new());
        for part in full.split('/') {
            let names = self.list(&folder)?;
            // (what cannot be found in the list has no other name)
            let name = if names.contains(&key(part)) {
                part.to_string()
            } else {
                let other = names.iter().find(|name| same_file(&folder.join(name), &folder.join(part)));
                other.and_then(|name| name.to_str()).unwrap_or(part).to_string()
            };
            folder.push(&name);
            found.push(name);
        }
        Ok(Some(found.join("/")))
    }

    /// Whether a file has the name `full`, each folder on the way included.
    pub fn has(&mut self, full: &str) -> Result<bool> {
        Ok(self.listed(full)?.is_some_and(|listed| listed == full))
    }

    /// Whether the file that answers for the reference `full` is another one's, and `full` is one of its own in `packed-refs`.
    pub fn is_anothers(&mut self, full: &str) -> Result<bool> {
        if !self.merges || self.listed(full)?.is_none_or(|listed| listed == full) {
            return Ok(false);
        }
        is_packed(&self.root, full)
    }

    fn list(&mut self, folder: &Path) -> Result<&HashSet<OsString>> {
        if !self.lists.contains_key(folder) {
            let failed = |e: std::io::Error| {
                let shown = folder.strip_prefix(&self.root).unwrap_or(folder).display();
                git_error(format!("fatal: the folder '{shown}' of the references cannot be read: {e}"), 128)
            };
            let mut names = HashSet::new();
            match std::fs::read_dir(folder) {
                Ok(entries) => {
                    for entry in entries {
                        let name = entry.map_err(failed)?.file_name();
                        names.insert(name.to_str().map_or(name.clone(), key));
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
                Err(e) => return Err(failed(e)),
            }
            self.lists.insert(folder.to_path_buf(), names);
        }
        Ok(&self.lists[folder])
    }
}

/// Which names lead to one branch: `topic`, that HEAD says, and `Topic`, whose file or packed line it is. Two branches that are
/// both there are two, whatever the disk does with their names. Kept for one operation, for many questions; nothing is read until
/// two names are asked about that a disk could take for one.
pub(crate) struct OneBranch {
    common: PathBuf,
    ids: crate::object_id::Format,
    names: Option<Names>,
}

enum Names {
    /// The disk keeps all names apart, or the references are in tables.
    Apart,
    /// The files, and the names in `packed-refs`.
    Merged(OwnNames, HashSet<Vec<u8>>),
}

impl OneBranch {
    pub fn read(repo: &Repository) -> Result<OneBranch> {
        let (common, ids) = (repo.commondir().to_path_buf(), crate::native_write::format_of(repo)?);
        Ok(OneBranch { common, ids, names: None })
    }

    fn names(&mut self) -> Result<&mut Names> {
        if self.names.is_none() {
            let files = OwnNames::of_refs(&self.common);
            self.names = Some(if files.merges() && !crate::ref_store::has_tables(&self.common) {
                let text = crate::network_packed::read_file(&self.common)?.unwrap_or_default();
                let packed = super::refs::packed_ids(self.ids, &text).into_keys().map(<[u8]>::to_vec).collect();
                Names::Merged(files, packed)
            } else {
                Names::Apart
            });
        }
        Ok(self.names.as_mut().expect("just set"))
    }

    /// Whether `one` and `other` (with `refs/heads/`) are one branch.
    pub fn is_one(&mut self, one: &str, other: &str) -> Result<bool> {
        if crate::same_names::is_one_file(one, other) {
            return Ok(true);
        }
        if !crate::same_names::can_be_one_file(one, other) || matches!(self.names()?, Names::Apart) {
            return Ok(false);
        }
        let ((is_own, file), (is_other_own, other_file)) = (self.look(one)?, self.look(other)?);
        if is_own && is_other_own {
            return Ok(false);
        }
        match (file, other_file) {
            (Some(file), Some(other_file)) => Ok(file == other_file),
            // (packed only, or not made yet)
            (None, None) => super::refs::have_one_file(&self.common, one, other),
            _ => Ok(false),
        }
    }

    /// The name that the branch is stored under for which `full` stands; `full` where that can't be told.
    pub fn stored(&mut self, full: &str) -> Result<String> {
        Ok(self.look(full)?.1.unwrap_or_else(|| full.to_string()))
    }

    /// Whether `full` is a branch by exactly this name, and the file that is its, or answers for it.
    fn look(&mut self, full: &str) -> Result<(bool, Option<String>)> {
        let Names::Merged(files, packed) = self.names()? else { return Ok((false, None)) };
        let file = files.listed(full)?;
        let has_file = file.as_deref() == Some(full);
        let is_own = has_file || packed.contains(full.as_bytes());
        // (what answers for a packed branch in place of a file of its own is another branch's)
        Ok((is_own, file.filter(|_| has_file || !is_own)))
    }
}

/// The name that a list of the branches has for the one that a HEAD names as `head`; `None` where the list has none. Only for what
/// is shown: nothing is written to ask the disk, so of a branch that is only in `packed-refs` the letters decide.
pub(crate) fn listed_for_head<'a>(common: &Path, listed: &HashSet<&'a str>, head: &str) -> Option<&'a str> {
    if let Some(name) = listed.get(head) {
        return Some(name);
    }
    if !(both_accents() || disk_ignores_case(common)) || crate::ref_store::has_tables(common) {
        return None;
    }
    let file = common.join(head);
    let has_file = file.is_file();
    let letters = |name: &str| composed(name).to_lowercase();
    let is_it = |name: &&&str| {
        name.starts_with("refs/heads/")
            && crate::same_names::can_be_one_file(head, name)
            && if has_file { same_file(&common.join(name), &file) } else { letters(name) == letters(head) }
    };
    listed.iter().filter(is_it).min().copied()
}

/// The commits of many references, each by exactly its name; `packed-refs` is read once.
pub(crate) struct ExactValues<'a> {
    repo: &'a Repository,
    files: OwnNames,
    packed: HashMap<Vec<u8>, Oid>,
}

impl<'a> ExactValues<'a> {
    pub fn read(repo: &'a Repository) -> Result<ExactValues<'a>> {
        let ids = crate::native_write::format_of(repo)?;
        let text = crate::network_packed::read_file(repo.commondir())?.unwrap_or_default();
        let packed = super::refs::packed_ids(ids, &text).into_iter().map(|(name, id)| (name.to_vec(), id)).collect();
        Ok(ExactValues { repo, files: OwnNames::of_refs(repo.commondir()), packed })
    }

    /// Whether a file has exactly this name.
    pub fn has_file(&mut self, full: &str) -> Result<bool> {
        self.files.has(full)
    }

    /// What `packed-refs` has for the name. (No look at the disk.)
    pub fn packed_id(&self, full: &str) -> Option<Oid> {
        self.packed.get(full.as_bytes()).copied()
    }

    /// `None`: no reference is listed as `full`, or it leads nowhere.
    pub fn id(&mut self, full: &str) -> Result<Option<Oid>> {
        if crate::ref_store::has_tables(self.repo.commondir()) || self.files.has(full)? {
            return Ok(self.repo.refname_to_id(full).ok());
        }
        Ok(self.packed.get(full.as_bytes()).copied())
    }
}

/// Whether `packed-refs` has a line for exactly this name.
pub(crate) fn is_packed(common: &Path, full: &str) -> Result<bool> {
    let packed = crate::network_packed::read_file(common)?.unwrap_or_default();
    Ok(packed.split(|byte| *byte == b'\n').filter(|line| !line.starts_with(b"#") && !line.starts_with(b"^")).any(
        |line| {
            line.iter()
                .position(|byte| *byte == b' ')
                .is_some_and(|space| line[space + 1..].trim_ascii_end() == full.as_bytes())
        },
    ))
}

/// (On a Mac the two forms of an accent are no other name: `one_spelling` has found the stored one.)
fn key(name: &str) -> OsString {
    if both_accents() { composed(name).into_owned().into() } else { name.into() }
}
