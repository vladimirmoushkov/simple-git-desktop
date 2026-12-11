//! In-process patches and diff sides (ports of `TryReadSmallWorkingPatch` in `GitRepository.Preview.cs` and
//! `TryReadSmallCommitPatch` in `GitRepository.CommitRead.cs`). libgit2 computes the hunks, `patchformat` makes the text
//! Git's. Every guard of the C# code is kept; a failed guard or any libgit2 error returns None, and the caller runs
//! `git diff` instead.

use crate::Git;
use crate::index::IndexFile;
use crate::model::*;
use crate::native::*;
use crate::patchformat as format;
use crate::process::full_path;
use git2::{Delta, DiffOptions, FileMode, Oid, Repository};
use std::path::{Path, PathBuf};

/// Largest blob or working file (each side) whose patch is computed in-process by default (C#:
/// `DefaultNativePatchByteLimit`; `ReadOptions::native_patch_byte_limit`). Above about 512 KiB a new `git diff`
/// process is as fast as libgit2 plus the guards; the patches stay byte-identical up to at least 4 MiB.
pub const NATIVE_PATCH_BYTE_LIMIT: u64 = 512 * 1024;
const SYNTAX_SOURCE_LIMIT: u64 = 2 * 1024 * 1024;

/// The content when Git and libgit2 both treat it as plain text and the preview reader splits it into the same lines
/// as Git's output: no NUL byte, valid non-empty UTF-8, carriage returns only before line feeds (C#: `ReadPlainText`).
fn is_plain_text(bytes: &[u8], limit: u64) -> bool {
    if bytes.len() as u64 > limit
        || bytes.contains(&0)
        || std::str::from_utf8(bytes).map(|t| t.is_empty()).unwrap_or(true)
    {
        return false;
    }
    let mut rest = bytes;
    while let Some(carriage_return) = rest.iter().position(|b| *b == b'\r') {
        if carriage_return + 1 == rest.len() || rest[carriage_return + 1] != b'\n' {
            return false;
        }
        rest = &rest[carriage_return + 2..];
    }
    true
}

/// C#: `TryGetWorkingFile`. Returns the file's length and write time.
fn working_file(request: &DiffRequest, limit: u64) -> Option<(PathBuf, u64, std::time::SystemTime)> {
    let directory = full_path(&request.directory);
    let path = full_path(directory.join(&request.path));
    let relative = path.strip_prefix(&directory).ok()?.to_string_lossy().replace('\\', "/");
    if relative != request.path {
        return None;
    }
    let metadata = std::fs::symlink_metadata(&path).ok()?;
    if !metadata.is_file() || metadata.len() > limit || is_reparse_point(&path) {
        return None;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x1000 != 0 {
            return None; // FILE_ATTRIBUTE_OFFLINE
        }
    }
    Some((path, metadata.len(), metadata.modified().ok()?))
}

/// C#: `HasSimpleAttributes(index, repo, checkout, file, systemFiles)`: the attribute files that can apply to the
/// file contain only text and eol attributes (working files, or their index versions where a file is missing).
fn has_simple_attributes(
    index: &IndexFile,
    repo: &Repository,
    location: &RepositoryLocation,
    file: &Path,
    system_files: &[PathBuf],
) -> bool {
    let Some(name) = file.file_name().map(|n| n.to_string_lossy().to_string()) else { return false };
    for attributes in shared_attribute_files(location, system_files) {
        if !has_simple_attribute_file(&attributes, Some(&name)) {
            return false;
        }
    }
    let Some(root) = location.worktree_path.as_ref().map(full_path) else { return false };
    let mut directory = file.parent().map(Path::to_path_buf);
    while let Some(current) = directory {
        if !current.is_dir() || is_reparse_point(&current) {
            return false;
        }
        let path = current.join(".gitattributes");
        let Ok(relative) = full_path(&path).strip_prefix(&root).map(|r| r.to_string_lossy().replace('\\', "/")) else {
            return false;
        };
        if !has_simple_attribute_file(&path, Some(&name)) {
            return false;
        }
        if !path.is_file()
            && let Some(entry) = index.find(&relative)
        {
            let Ok(oid) = Oid::from_bytes(&entry.id) else { return false };
            let Ok(blob) = repo.find_blob(oid) else { return false };
            if blob.size() as u64 > SMALL_WORKING_FILE_LIMIT || blob.is_binary() {
                return false;
            }
            match std::str::from_utf8(blob.content()) {
                Ok(text) if has_simple_attribute_text(text, Some(&name)) => {}
                _ => return false,
            }
        }
        if same_path(&current, &root) {
            return true;
        }
        directory = current.parent().map(Path::to_path_buf);
    }
    false
}

/// Configuration that changes what `git diff` prints and that the in-process patch does not reproduce.
fn diff_config_is_plain(config: &git2::Config) -> bool {
    !(config_has(config, "core.attributesfile")
        || config.get_i32("diff.interhunkcontext").map(|v| v > 0).unwrap_or(false)
        || config_has(config, "core.bigfilethreshold")
        || config_has(config, "core.abbrev"))
}

fn diff_options(path: &str, config: &git2::Config) -> DiffOptions {
    let mut options = DiffOptions::new();
    options
        .pathspec(path)
        .disable_pathspec_match(true)
        .context_lines(3)
        .interhunk_lines(0)
        .include_typechange(true)
        .indent_heuristic(config.get_bool("diff.indentheuristic").unwrap_or(true));
    options
}

/// Unstaged changes of one small text file (C#: `TryReadSmallWorkingPatch`).
pub(crate) fn try_small_working_patch(
    git: &Git,
    location: &RepositoryLocation,
    request: &DiffRequest,
) -> Option<String> {
    let system_files = git.standard_attribute_files()?;
    let limit = git.read_options().native_patch_byte_limit;
    let (file, length, write_time) = working_file(request, limit)?;
    let worktree = location.worktree_path.as_ref()?;
    let index_path = location.git_directory.join("index");
    let index_write = std::fs::metadata(&index_path).ok()?.modified().ok()?;

    let lease = git.native().open(git, worktree, location)?;
    let repo = lease.repository();
    let config = repo.config().ok()?;
    if !repo.workdir().is_some_and(|w| same_path(w, worktree))
        || !same_path(repo.path(), &location.git_directory)
        || !diff_config_is_plain(&config)
        || format::needs_quoting(&request.path)
    {
        return None;
    }
    let abbreviation = git.native().abbreviations.cached(&location.common_directory)?;
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        // With core.filemode, an executable working file makes Git print "old mode/new mode" lines.
        if config.get_bool("core.filemode") != Ok(false)
            && std::fs::metadata(&file).ok()?.permissions().mode() & 0o111 != 0
        {
            return None;
        }
    }

    // The parsed index is current (checked by size and write time); a reused handle's Index object may not be.
    let index = git.native().indexes.read(&index_path)?;
    if index.has_extension("link") || index.has_extension("sdir") {
        return None;
    }
    let entry = index.find(&request.path)?;
    if entry.mode != 0o100644 || entry.assume_valid || entry.skip_worktree || entry.intent_to_add {
        return None;
    }
    let blob = repo.find_blob(Oid::from_bytes(&entry.id).ok()?).ok()?;
    if blob.is_binary() || blob.size() as u64 > limit {
        return None;
    }
    if !has_simple_attributes(&index, repo, location, &file, &system_files) {
        return None;
    }
    let working = std::fs::read(&file).ok()?;
    if !is_plain_text(&working, limit) || !is_plain_text(blob.content(), limit) {
        return None;
    }
    let old_content = blob.content().to_vec();

    let mut libgit_index = repo.index().ok()?;
    libgit_index.read(false).ok()?;
    let mut options = diff_options(&request.path, &config);
    let diff = repo.diff_index_to_workdir(Some(&libgit_index), Some(&mut options)).ok()?;
    let mut patch = git2::Patch::from_diff(&diff, 0).ok()??;
    let metadata = std::fs::metadata(&file).ok()?;
    if metadata.len() != length
        || metadata.modified().ok()? != write_time
        || std::fs::metadata(&index_path).ok()?.modified().ok()? != index_write
    {
        return None;
    }
    let (_, added, deleted) = patch.line_stats().ok()?;
    if added + deleted == 0 {
        return None;
    }
    let delta = patch.delta();
    if delta.status() != Delta::Modified
        || delta.new_file().mode() != FileMode::Blob
        || delta.old_file().mode() != FileMode::Blob
        || delta.old_file().id() != Oid::from_bytes(&entry.id).ok()?
        || delta.new_file().id().is_zero()
    {
        return None;
    }
    let (_, packs) = (abbreviation.0, abbreviation.1.clone());
    let old_name =
        format::abbreviate(&location.common_directory, &packs, &delta.old_file().id().to_string(), abbreviation.0)?;
    let new_name =
        format::abbreviate(&location.common_directory, &packs, &delta.new_file().id().to_string(), abbreviation.0)?;
    let content = patch.to_buf().ok()?;
    format::rebuild(
        content.as_str()?,
        &format::header(&request.path, format::Kind::Modified, &old_name, &new_name),
        &old_content,
    )
}

/// A regular, plain-text blob at `path` in `tree`, or no entry (C#: `IsPlainCommitText`). Outer None: not plain.
fn plain_commit_entry(
    repo: &Repository,
    tree: Option<&git2::Tree>,
    path: &str,
    limit: u64,
) -> Option<Option<(Oid, Vec<u8>)>> {
    let Some(tree) = tree else { return Some(None) };
    let Ok(entry) = tree.get_path(Path::new(path)) else { return Some(None) };
    if entry.filemode_raw() != 0o100644 {
        return None;
    }
    let blob = repo.find_blob(entry.id()).ok()?;
    if blob.is_binary() || blob.size() as u64 > limit || !is_plain_text(blob.content(), limit) {
        return None;
    }
    Some(Some((entry.id(), blob.content().to_vec())))
}

/// One file of a commit against its parent (C#: `TryReadSmallCommitPatch`). With no parent in the request the commit is
/// compared with its only parent, or with the empty tree for a root commit (as `git diff-tree --root`).
pub(crate) fn try_small_commit_patch(
    git: &Git,
    location: &RepositoryLocation,
    request: &DiffRequest,
) -> Option<String> {
    let commit_id = request.commit.as_deref()?;
    if commit_id.len() != 40 || request.parent.as_deref().is_some_and(|p| p.len() != 40) {
        return None;
    }
    let system_files = git.standard_attribute_files()?;
    let limit = git.read_options().native_patch_byte_limit;
    let index_path = location.git_directory.join("index");
    let index = git.native().indexes.read(&index_path)?;

    let lease = git.native().open(git, &object_directory(location), location)?;
    let repo = lease.repository();
    let config = repo.config().ok()?;
    if !can_read_commit_objects(repo, location)
        || !diff_config_is_plain(&config)
        || format::needs_quoting(&request.path)
    {
        return None;
    }
    let abbreviation = git.native().abbreviations.cached(&location.common_directory)?;
    let after_commit = repo.find_commit(Oid::from_str(commit_id).ok()?).ok()?;
    let after = after_commit.tree().ok()?;
    let before = match request.parent.as_deref() {
        Some(parent) => Some(repo.find_commit(Oid::from_str(parent).ok()?).ok()?.tree().ok()?),
        None => match after_commit.parent_count() {
            0 => None,
            1 => Some(after_commit.parent(0).ok()?.tree().ok()?),
            _ => return None,
        },
    };

    let path = full_path(request.directory.join(&request.path));
    let relative = path.strip_prefix(full_path(&request.directory)).ok()?.to_string_lossy().replace('\\', "/");
    if relative != request.path || !has_simple_attributes(&index, repo, location, &path, &system_files) {
        return None;
    }
    let old = plain_commit_entry(repo, before.as_ref(), &request.path, limit)?;
    let new = plain_commit_entry(repo, Some(&after), &request.path, limit)?;
    if old.is_none() && new.is_none() {
        return None;
    }

    let mut options = diff_options(&request.path, &config);
    let diff = repo.diff_tree_to_tree(before.as_ref(), Some(&after), Some(&mut options)).ok()?;
    let mut patch = git2::Patch::from_diff(&diff, 0).ok()??;
    let (_, added, deleted) = patch.line_stats().ok()?;
    if added + deleted == 0 {
        return None;
    }
    let kind = if old.is_none() {
        format::Kind::Added
    } else if new.is_none() {
        format::Kind::Deleted
    } else {
        format::Kind::Modified
    };
    let zeros = "0".repeat(40);
    let old_id = old.as_ref().map(|(id, _)| id.to_string()).unwrap_or_else(|| zeros.clone());
    let new_id = new.as_ref().map(|(id, _)| id.to_string()).unwrap_or(zeros);
    let (minimum, packs) = (abbreviation.0, abbreviation.1.clone());
    let old_name = format::abbreviate(&location.common_directory, &packs, &old_id, minimum)?;
    let new_name = format::abbreviate(&location.common_directory, &packs, &new_id, minimum)?;
    let content = patch.to_buf().ok()?;
    let old_content = old.map(|(_, content)| content).unwrap_or_default();
    format::rebuild(content.as_str()?, &format::header(&request.path, kind, &old_name, &new_name), &old_content)
}

/// The text of a blob side, in-process (C#: the cat-file helper's `ReadBlobAsync`). Outer None: ask Git; Some(None): the
/// side has no text (missing, binary or over the limit). `revision` is "" for the index, else "HEAD" or a commit ID.
pub(crate) fn try_blob_side(
    git: &Git,
    location: &RepositoryLocation,
    request: &DiffRequest,
    revision: &str,
    path: &str,
) -> Option<Option<String>> {
    let worktree = location.worktree_path.as_ref()?;
    if full_path(&request.directory) != full_path(worktree) {
        return None;
    }
    git.standard_attribute_files()?;
    let lease = git.native().open(git, &object_directory(location), location)?;
    let repo = lease.repository();
    if !can_read_commit_objects(repo, location) {
        return None;
    }
    let oid = if revision.is_empty() {
        let index = git.native().indexes.read(&location.git_directory.join("index"))?;
        if index.has_extension("link") || index.has_extension("sdir") {
            return None;
        }
        match index.find(path) {
            Some(entry) => Oid::from_bytes(&entry.id).ok()?,
            None => return Some(None),
        }
    } else {
        // HEAD belongs to this worktree; the handle is on the common directory, so name what HEAD points at.
        let target = if revision == "HEAD" {
            let head = std::fs::read_to_string(location.git_directory.join("HEAD")).ok()?;
            head.trim().strip_prefix("ref: ").unwrap_or(head.trim()).to_string()
        } else {
            revision.to_string()
        };
        // The commit must resolve here; a path it does not hold is answered like `cat-file` answers it (no text),
        // without a process. So is an entry that is not a file (a folder, a submodule's commit).
        let tree = repo.revparse_single(&target).ok()?.peel_to_commit().ok()?.tree().ok()?;
        let Ok(entry) = tree.get_path(Path::new(path)) else { return Some(None) };
        if entry.kind() != Some(git2::ObjectType::Blob) {
            return Some(None);
        }
        entry.id()
    };
    let blob = repo.find_blob(oid).ok()?;
    if blob.size() as u64 > SYNTAX_SOURCE_LIMIT {
        return Some(None);
    }
    Some(crate::source_text::syntax_source(blob.content()))
}
