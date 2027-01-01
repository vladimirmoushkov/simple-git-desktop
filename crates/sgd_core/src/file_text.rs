//! A file as it stands, in the working folder or in a commit, for a view of the whole of it. The bytes are the
//! file's own: nothing is converted and no program is run.

use crate::errors::{git_error, unsupported_error};
use crate::model::RepositoryLocation;
use crate::native;
use crate::native_write::tree_paths::TreePaths;
use crate::{Cancel, Git};
use anyhow::Result;
use std::io::Read;
use std::path::Path;

/// A file above this size is not read for a view.
pub const FILE_VIEW_LIMIT: u64 = 16 * 1024 * 1024;

/// What is at a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileText {
    /// The content; for a symbolic link, where it leads to.
    Text(Vec<u8>),
    /// A NUL among its first bytes (Git's test).
    Binary,
    /// Larger than [`FILE_VIEW_LIMIT`].
    TooLarge,
    /// Nothing is there.
    Missing,
    /// A folder, a submodule, a pipe or a device.
    NotAFile,
}

const OPERATION: &str = "show the file";

fn judged(bytes: Vec<u8>) -> FileText {
    match bytes[..bytes.len().min(8000)].contains(&0) {
        true => FileText::Binary,
        false => FileText::Text(bytes),
    }
}

impl Git {
    /// The file at `path` as `commit` (a full id) has it, or as the working folder has it now (without a working
    /// folder: as `HEAD` has it).
    pub fn file_text(
        &self,
        location: &RepositoryLocation,
        path: &str,
        commit: Option<&str>,
        cancel: &Cancel,
    ) -> Result<FileText> {
        cancel.check()?;
        if crate::native_write::path_rules::is_invalid_to_show(path, commit.is_some()) {
            return Err(crate::cancel::invalid_argument("a path inside the repository is needed"));
        }
        if let (None, Some(worktree)) = (commit, &location.worktree_path) {
            return working(worktree, path);
        }
        if commit.is_some_and(|id| !crate::parse::is_object_id(id)) {
            return Err(crate::cancel::invalid_argument("a full commit id is needed"));
        }
        crate::held_file::one_answer(location, "the file", || {
            let Some(lease) = native::history_reader(self, location) else {
                return Err(unsupported_error(
                    OPERATION,
                    native::other_objects_in(self, location)
                        .unwrap_or_else(|| "the history cannot be read here".into()),
                ));
            };
            let repo = lease.repository();
            let found = match commit {
                Some(id) => repo.revparse_single(id).and_then(|object| object.peel_to_commit()),
                None => repo.head().and_then(|head| head.peel_to_commit()),
            };
            let tree = found
                .and_then(|commit| commit.tree())
                .map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
            // (by its bytes: `Tree::get_path` has the rules of Windows for a path)
            let entry = TreePaths::of(repo, tree.id()).and_then(|mut paths| paths.get(path));
            let Ok(Some((id, mode))) = entry else { return Ok(FileText::Missing) };
            // (a folder, a submodule)
            if matches!(mode & 0o170000, 0o040000 | 0o160000) {
                return Ok(FileText::NotAFile);
            }
            let odb = repo.odb()?;
            let (size, _) = odb.read_header(id)?;
            if size as u64 > FILE_VIEW_LIMIT {
                return Ok(FileText::TooLarge);
            }
            Ok(judged(odb.read(id)?.data().to_vec()))
        })
    }
}

/// The working file; one below a symbolic link is not read through it.
fn working(worktree: &Path, path: &str) -> Result<FileText> {
    let file = worktree.join(path);
    let cannot = |error: std::io::Error| git_error(format!("fatal: could not read {path}: {error}"), 128);
    let found = match std::fs::symlink_metadata(&file) {
        Ok(found) => found,
        Err(error) if crate::not_there::is_absent(&error) => return Ok(FileText::Missing),
        Err(error) => return Err(cannot(error)),
    };
    if crate::native_write::leading_link::leading_link(worktree, path).is_some() {
        return Ok(FileText::Missing);
    }
    if crate::links::is_link(&found) {
        let goal = std::fs::read_link(&file).map_err(cannot)?;
        return Ok(FileText::Text(crate::native_write::worktree_guard::link_bytes(&goal)));
    }
    if !found.is_file() {
        return Ok(FileText::NotAFile);
    }
    if found.len() > FILE_VIEW_LIMIT {
        return Ok(FileText::TooLarge);
    }
    let mut bytes = Vec::new();
    crate::plain_file::open(&file)
        .map_err(cannot)?
        .take(FILE_VIEW_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(cannot)?;
    Ok(if bytes.len() as u64 > FILE_VIEW_LIMIT { FileText::TooLarge } else { judged(bytes) })
}
