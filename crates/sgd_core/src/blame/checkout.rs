//! The working folder's side of a blame: the file as `git add` would store it, the commits that are its parents
//! (`HEAD` and those of a merge in progress) and the index, which says what was renamed.

use super::{BLAME_BYTE_LIMIT, BlameCheckoutNotShown, OPERATION, walk};
use crate::index::IndexFile;
use crate::model::RepositoryLocation;
use crate::native_patch::attributes::{self, Attributes, IndexBlob, IndexFallback, Setting, Sources};
use crate::native_patch::convert::{Converter, Stopped};
use crate::native_renames::Candidate;
use crate::object_id::Format;
use crate::process::{Decline, busy_error, git_error, unsupported_error};
use crate::{Cancel, Git};
use anyhow::Result;
use git2::{Config, ObjectType, Oid, Repository, TreeWalkMode, TreeWalkResult};
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

/// `MERGE_HEAD` above this size is not read.
const HEADS_LIMIT: u64 = 1024 * 1024;

pub(super) struct Working {
    /// The file's content as Git would store it.
    pub bytes: Vec<u8>,
    pub mode: u32,
    /// `HEAD`, then the commits of `MERGE_HEAD`.
    pub parents: Vec<Oid>,
    pub index: Arc<IndexFile>,
}

fn refused(reason: impl std::fmt::Display) -> anyhow::Error {
    unsupported_error(OPERATION, reason.to_string())
}

fn lstat(path: &str) -> anyhow::Error {
    git_error(format!("fatal: Cannot lstat '{path}': No such file or directory"), 128)
}

fn unsupported_kind(path: &str) -> anyhow::Error {
    git_error(format!("fatal: unsupported file type {path}"), 128)
}

fn changed(path: &str) -> anyhow::Error {
    busy_error("who changed the lines", format!("{path} changed while it was read"))
}

/// The first entry of `path`, the one of stage 0 before those of a conflict.
fn entry<'a>(index: &'a IndexFile, path: &str) -> Option<&'a crate::index::IndexEntry> {
    let first = index.entries.partition_point(|entry| entry.path.as_bytes() < path.as_bytes());
    index.entries.get(first).filter(|entry| entry.path == path)
}

/// Stage 0 or, in a conflict, our side: the copy Git looks at.
fn copy<'a>(index: &'a IndexFile, path: &str) -> Option<&'a crate::index::IndexEntry> {
    let first = index.entries.partition_point(|entry| entry.path.as_bytes() < path.as_bytes());
    index.entries[first..].iter().take_while(|entry| entry.path == path).find(|entry| matches!(entry.stage, 0 | 2))
}

fn parents(repo: &Repository, location: &RepositoryLocation, format: Format) -> Result<Vec<Oid>> {
    let head = match repo.head().and_then(|head| head.peel_to_commit()) {
        Ok(head) => head.id(),
        Err(error) if matches!(error.code(), git2::ErrorCode::UnbornBranch | git2::ErrorCode::NotFound) => {
            return Err(git_error("fatal: no such ref: HEAD", 128));
        }
        Err(error) => return Err(git_error(format!("fatal: {}", error.message()), 128)),
    };
    let mut parents = vec![head];
    let merge_head = location.git_directory.join("MERGE_HEAD");
    match crate::plain_file::open(&merge_head) {
        Ok(file) => {
            let mut text = Vec::new();
            file.take(HEADS_LIMIT + 1).read_to_end(&mut text)?;
            if text.len() as u64 > HEADS_LIMIT {
                return Err(refused("MERGE_HEAD is very large"));
            }
            for line in text.split(|byte| *byte == b'\n').filter(|line| !line.is_empty()) {
                let id = std::str::from_utf8(line)
                    .ok()
                    .and_then(|id| format.parse(id.trim_end()).ok())
                    .ok_or_else(|| git_error("fatal: corrupted MERGE_HEAD", 128))?;
                parents.push(id);
            }
        }
        Err(error) if crate::not_there::is_missing(&error) => {}
        Err(error) => return Err(git_error(format!("fatal: could not open MERGE_HEAD: {error}"), 128)),
    }
    Ok(parents)
}

fn index(git: &Git, location: &RepositoryLocation, repo: &Repository, path: &str) -> Result<Arc<IndexFile>> {
    let format = git.format_at(&location.git_directory).ok_or_else(|| refused("the format of the ids is not known"))?;
    let file = location.git_directory.join("index");
    let index = match std::fs::metadata(&file) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Arc::new(IndexFile::empty(format)),
        Err(error) => return Err(refused(format!("the index could not be read ({error})"))),
        Ok(_) => git.engine().indexes.read(&file, format).ok_or_else(|| refused("the index could not be read"))?,
    };
    if index.has_extension("link") {
        return Err(refused(crate::native_write::SPLIT_INDEX));
    }
    crate::index::expand_sparse_dirs(repo, &index, &[path])
        .ok_or_else(|| refused("a folder of the sparse index could not be read"))
}

/// Whether the commit has a file or a link at `path`.
fn has_file(repo: &Repository, commit: Oid, path: &str) -> Result<bool> {
    let tree = repo.find_commit(commit).and_then(|commit| commit.tree())?;
    Ok(tree.get_path(Path::new(path)).is_ok_and(|entry| entry.kind() == Some(ObjectType::Blob)))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn read(
    git: &Git,
    location: &RepositoryLocation,
    repo: &Repository,
    config: &Config,
    worktree: &Path,
    path: &str,
    format: Format,
    cancel: &Cancel,
) -> Result<Working> {
    let parents = parents(repo, location, format)?;
    let index = index(git, location, repo, path)?;
    let mut tracked = entry(&index, path).is_some();
    for parent in &parents {
        tracked = tracked || has_file(repo, *parent, path)?;
    }
    if !tracked {
        return Err(git_error(format!("fatal: no such path '{path}' in HEAD"), 128));
    }
    let file = worktree.join(path);
    let before = match std::fs::symlink_metadata(&file) {
        Ok(metadata) => metadata,
        Err(error) if crate::not_there::is_missing(&error) => return Err(lstat(path)),
        Err(error) => return Err(git_error(format!("fatal: Cannot lstat '{path}': {error}"), 128)),
    };
    // (a file below a symbolic link is not read through it)
    if crate::native_write::leading_link::leading_link(worktree, path).is_some() {
        return Err(lstat(path));
    }
    if crate::native_write::leading_link::is_folder(&file, &before) {
        return Err(unsupported_kind(path));
    }
    let working = |bytes, mode| Working { bytes, mode, parents, index: index.clone() };
    if crate::links::is_link(&before) {
        let goal = std::fs::read_link(&file).map_err(|_| changed(path))?;
        return Ok(working(crate::native_write::worktree_guard::link_bytes(&goal), 0o120000));
    }
    if !before.is_file() {
        return Err(unsupported_kind(path));
    }
    // With `core.symlinks=false` a link is a plain file that holds where it leads: nothing converts it.
    let is_link_as_file = entry(&index, path).is_some_and(|entry| entry.mode == 0o120000)
        && matches!(crate::config_value::flag(config, "core.symlinks"), Ok(Some(false)));
    #[cfg(unix)]
    let executable = std::os::unix::fs::PermissionsExt::mode(&before.permissions()) & 0o100 != 0;
    #[cfg(not(unix))]
    let executable = false;
    let mode = match (is_link_as_file, executable) {
        (true, _) => 0o120000,
        (false, true) => 0o100755,
        (false, false) => 0o100644,
    };

    let index_blobs = IndexAttributes { index: &index, repo };
    let (converter, plan, lfs) = if is_link_as_file {
        (None, None, false)
    } else {
        let places =
            git.standard_attribute_locations().map_err(|decline| refused(format!("the attributes: {decline}")))?;
        let info = Some(location.common_directory.join("info").join("attributes"));
        let sources = Sources::new(config, places.system, places.xdg, info, worktree.to_path_buf(), IndexFallback::Use)
            .map_err(|decline| refused(format!("the attributes: {decline}")))?;
        let resolved = Attributes::new(sources)
            .resolve(path, &index_blobs)
            .map_err(|decline| refused(format!("the attributes: {decline}")))?;
        let mut resolved = crate::filter_commands::without_idle(config, resolved);
        // (Git LFS makes a pointer of the content, as the comparison does; another program's filter is not run)
        let lfs = matches!(resolved.get("filter"), Setting::Value(filter) if filter == crate::lfs::settings::FILTER)
            && crate::lfs::settings::foreign(config).is_none();
        if lfs {
            resolved = resolved.without("filter");
        }
        let converter = Converter::from_config(config).map_err(refused)?.without_safecrlf();
        let plan = converter.plan(&resolved).map_err(|unconverted| {
            anyhow::Error::new(BlameCheckoutNotShown {
                reason: match unconverted.attribute {
                    "filter" => "this file goes through a filter",
                    _ => "this file is kept in another encoding than the repository's",
                },
            })
        })?;
        (Some(converter), Some(plan), lfs)
    };

    cancel.check()?;
    let pointer_of_large = lfs && before.len() >= crate::lfs::pointer::LIMIT as u64;
    let bytes = if pointer_of_large {
        let key = crate::native_lfs::key(worktree, path);
        let (oid, size) = git
            .engine()
            .lfs
            .digest(&key, &file, &|| cancel.is_cancelled())
            .ok_or_else(|| cancel.check().err().map_or_else(|| changed(path), anyhow::Error::from))?;
        if size != before.len() {
            return Err(changed(path));
        }
        crate::lfs::pointer::text(&oid, size).into_bytes()
    } else {
        if before.len() > BLAME_BYTE_LIMIT {
            return Err(walk::too_large());
        }
        let mut bytes = Vec::with_capacity(before.len() as usize + 1);
        let opened = crate::plain_file::open(&file).map_err(|error| refused(format!("{path}: {error}")))?;
        opened
            .take(BLAME_BYTE_LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| refused(format!("{path}: {error}")))?;
        if bytes.len() as u64 != before.len() {
            return Err(changed(path));
        }
        if lfs { crate::lfs::pointer::clean(bytes) } else { bytes }
    };
    let after = file.symlink_metadata().map_err(|_| changed(path))?;
    if after.len() != before.len() || after.modified().ok() != before.modified().ok() {
        return Err(changed(path));
    }
    let bytes = match (converter, plan) {
        (Some(converter), Some(plan)) => {
            let mut index_copy = || match copy(&index, path).filter(|entry| entry.is_regular_file()) {
                Some(entry) => {
                    let id = index.oid(entry).map_err(|error| error.to_string())?;
                    Ok(Some(walk::read_blob(repo, id).map_err(|error| error.to_string())?))
                }
                None => Ok(None),
            };
            converter.to_git(plan, path, bytes, &mut index_copy).map_err(|stopped| match stopped {
                Stopped::Cannot(reason) => refused(reason),
                Stopped::Safecrlf(reason) => git_error(format!("fatal: {reason}"), 128),
            })?
        }
        _ => bytes,
    };
    Ok(working(bytes, mode))
}

/// The index's copy of an attribute file.
struct IndexAttributes<'a> {
    index: &'a IndexFile,
    repo: &'a Repository,
}

impl attributes::IndexBlobs for IndexAttributes<'_> {
    fn attribute_blob(&self, path: &str) -> Result<IndexBlob, Decline> {
        let Some(entry) = copy(self.index, path) else { return Ok(IndexBlob::Absent) };
        if entry.mode & 0o170000 != 0o100000 {
            return Ok(IndexBlob::Other);
        }
        self.index
            .oid(entry)
            .ok()
            .and_then(|id| walk::read_blob(self.repo, id).ok())
            .map(IndexBlob::Regular)
            .ok_or_else(|| Decline::new(format!("the index's {path} could not be read")))
    }
}

/// The files of a parent that the index no longer has: what a new name in the index can be a new name for.
pub(super) fn gone_from_index(
    repo: &Repository,
    tree: Oid,
    index: &IndexFile,
    cancel: &Cancel,
) -> Result<Vec<Candidate>> {
    let tree = repo.find_tree(tree)?;
    let has = |path: &str| {
        let first = index.entries.partition_point(|entry| entry.path.as_bytes() < path.as_bytes());
        index.entries.get(first).is_some_and(|entry| entry.path == path)
    };
    let mut gone = Vec::new();
    tree.walk(TreeWalkMode::PreOrder, |folder, entry| {
        if cancel.is_cancelled() {
            return TreeWalkResult::Abort;
        }
        // (a name that is not text is no candidate: the index reader has none)
        let Some(name) = entry.name().ok() else { return TreeWalkResult::Skip };
        let path = format!("{folder}{name}");
        if entry.kind() == Some(ObjectType::Tree) {
            // (a folder that a sparse index holds whole has not gone)
            return if has(&format!("{path}/")) { TreeWalkResult::Skip } else { TreeWalkResult::Ok };
        }
        if !has(&path) {
            gone.push(Candidate { path, id: entry.id(), mode: entry.filemode() as u32 });
        }
        TreeWalkResult::Ok
    })
    .or_else(|error| if cancel.is_cancelled() { Ok(()) } else { Err(error) })?;
    cancel.check()?;
    Ok(gone)
}
