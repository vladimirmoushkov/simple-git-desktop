//! In-process patches and diff sides (ports of `TryReadSmallWorkingPatch` in `GitRepository.Preview.cs` and
//! `TryReadSmallCommitPatch` in `GitRepository.CommitRead.cs`). libgit2 computes the hunks, `patchformat` makes the text
//! Git's. Every guard of the C# code is kept; a failed guard or any libgit2 error returns None, and the caller runs
//! `git diff` instead.

use crate::Git;
use crate::index::IndexFile;
use crate::index::index_stamp;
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
    attributes_allow(index, repo, location, file, system_files, false)
}

/// True when `text` has a rule that can apply to `name` and sets anything but `-text`: such a rule may convert the
/// content on its way into the repository (`text`, `text=auto`, `eol=...`). Rules for a different extension are skipped.
fn converts_content(text: &str, name: &str) -> bool {
    for line in text.lines() {
        let rule = line.trim();
        if rule.is_empty() || rule.starts_with('#') {
            continue;
        }
        let mut fields = rule.split([' ', '\t']).filter(|f| !f.is_empty());
        let pattern = fields.next().unwrap_or("");
        if pattern.len() > 2
            && pattern.starts_with("*.")
            && pattern[2..].bytes().all(|b| b.is_ascii_alphanumeric())
            && !name.to_lowercase().ends_with(&pattern[1..].to_lowercase())
        {
            continue;
        }
        if fields.any(|value| value != "-text") {
            return true;
        }
    }
    false
}

fn attribute_text_allowed(text: &str, name: &str, strict: bool) -> bool {
    has_simple_attribute_text(text, Some(name)) && !(strict && converts_content(text, name))
}

fn attribute_file_allowed(path: &Path, name: &str, strict: bool) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else { return true };
    if !metadata.is_file() {
        return true;
    }
    if metadata.len() > SMALL_WORKING_FILE_LIMIT || is_reparse_point(path) {
        return false;
    }
    read_limited(path, SMALL_WORKING_FILE_LIMIT)
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .is_some_and(|text| attribute_text_allowed(&text, name, strict))
}

/// `has_simple_attributes`; with `strict`, also false when any attribute rule that can apply to the file may convert
/// its content (`text`, `text=auto`, `eol=...`), as an untracked file's to-repository conversion needs.
fn attributes_allow(
    index: &IndexFile,
    repo: &Repository,
    location: &RepositoryLocation,
    file: &Path,
    system_files: &[PathBuf],
    strict: bool,
) -> bool {
    let Some(name) = file.file_name().map(|n| n.to_string_lossy().to_string()) else { return false };
    for attributes in shared_attribute_files(location, system_files) {
        if !attribute_file_allowed(&attributes, &name, strict) {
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
        let Some(folder) = relative_inside(&root, &current) else { return false };
        let relative =
            if folder.is_empty() { ".gitattributes".to_string() } else { format!("{folder}/.gitattributes") };
        if !attribute_file_allowed(&path, &name, strict) {
            return false;
        }
        if !path.is_file()
            && let Some(entry) = index.find(&relative)
        {
            let Ok(oid) = Oid::from_bytes(&entry.id) else { return false };
            let Some(blob) = blob_within(repo, oid, SMALL_WORKING_FILE_LIMIT) else { return false };
            if blob.is_binary() {
                return false;
            }
            match std::str::from_utf8(blob.content()) {
                Ok(text) if attribute_text_allowed(text, &name, strict) => {}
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
        || config_has(config, "core.abbrev")
        // Attributes also come from this tree-ish in Git; libgit2 ignores the setting, so a conversion rule there is lost.
        || config_has(config, "attr.tree")
        // Git prints a blank context line as an empty line (no leading space); libgit2 does not.
        || config.get_bool("diff.suppressblankempty").unwrap_or(false))
}

/// The blob `id` when its size (from the object database's header, before anything is decompressed) is at most
/// `limit`. None for a larger or unreadable object.
fn blob_within(repo: &Repository, id: Oid, limit: u64) -> Option<git2::Blob<'_>> {
    let (size, kind) = repo.odb().ok()?.read_header(id).ok()?;
    if kind != git2::ObjectType::Blob || size as u64 > limit {
        return None;
    }
    repo.find_blob(id).ok()
}

/// The content of a working file, at most `limit` bytes: reads one byte more than that, so a file that grew since its
/// metadata was read is never read whole.
fn read_limited(path: &Path, limit: u64) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path).ok()?.take(limit.saturating_add(1)).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

/// `directory` relative to `root` with `/` separators: lexically first, else through what both resolve to (a short
/// 8.3 spelling or a link on one side). None when `directory` is not inside `root`.
fn relative_inside(root: &Path, directory: &Path) -> Option<String> {
    let text = |p: &Path| p.to_string_lossy().replace('\\', "/");
    if let Ok(relative) = full_path(directory).strip_prefix(full_path(root)) {
        return Some(text(relative));
    }
    let (root, directory) = (std::fs::canonicalize(root).ok()?, std::fs::canonicalize(directory).ok()?);
    directory.strip_prefix(root).ok().map(text)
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
    let blob = blob_within(repo, Oid::from_bytes(&entry.id).ok()?, limit)?;
    if blob.is_binary() {
        return None;
    }
    if !has_simple_attributes(&index, repo, location, &file, &system_files) {
        return None;
    }
    let working = read_limited(&file, limit)?;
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
    let blob = blob_within(repo, entry.id(), limit)?;
    if blob.is_binary() || !is_plain_text(blob.content(), limit) {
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

// ---------------------------------------------------------------------------------------------------------------
// Staged and untracked comparisons (no-Git migration, spec section 6 steps 2-4). Not wired into `Git::patch`: lane B
// proves them against `git diff` first (`native_patch_parity_tests.rs`). Every guard that fails answers None, and a
// text the guards cannot vouch for is never returned (an empty answer would be a wrong diff, not "not handled").

/// Git's own test (xdiff-interface.c `buffer_is_binary`): a NUL byte in the first 8000 bytes.
#[allow(dead_code)] // not yet called: wired into `Git::patch` in a later wave
fn git_treats_as_binary(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(8000)].contains(&0)
}

/// The Git mode of a side that the header printing below reproduces (regular file, executable file, symbolic link).
#[allow(dead_code)] // not yet called: wired into `Git::patch` in a later wave
fn mode_bits(mode: FileMode) -> Option<u32> {
    match mode {
        FileMode::Blob => Some(0o100644),
        FileMode::BlobExecutable => Some(0o100755),
        FileMode::Link => Some(0o120000),
        _ => None,
    }
}

/// `request.path` joined to the checkout must come back as the same relative path (no `..`, no alias).
#[allow(dead_code)] // not yet called: wired into `Git::patch` in a later wave
fn request_file(request: &DiffRequest) -> Option<PathBuf> {
    let directory = full_path(&request.directory);
    let path = full_path(directory.join(&request.path));
    let relative = path.strip_prefix(&directory).ok()?.to_string_lossy().replace('\\', "/");
    (relative == request.path).then_some(path)
}

/// True when the index holds a conflict (a stage above 0) for `path`.
#[allow(dead_code)] // not yet called: wired into `Git::patch` in a later wave
fn has_unmerged_entry(index: &IndexFile, path: &str) -> bool {
    let start = index.entries.partition_point(|entry| entry.path.as_bytes() < path.as_bytes());
    index.entries[start..].iter().take_while(|entry| entry.path == path).any(|entry| entry.stage != 0)
}

/// The options of `diff_options`, plus the request's display options (`--unified=1000000`, `--ignore-all-space`).
#[allow(dead_code)] // not yet called: wired into `Git::patch` in a later wave
fn request_diff_options(request: &DiffRequest, config: &git2::Config) -> DiffOptions {
    let mut options = diff_options(&request.path, config);
    if request.full_context {
        options.context_lines(1_000_000);
    }
    if request.ignore_whitespace {
        options.ignore_whitespace(true);
    }
    options
}

/// The abbreviations of the two objects of a pair (the absent side's is the zero id's, as in `try_small_commit_patch`).
#[allow(dead_code)] // not yet called: wired into `Git::patch` in a later wave
fn pair_abbreviations(
    location: &RepositoryLocation,
    abbreviation: &(usize, std::sync::Arc<Vec<PathBuf>>),
    old: Option<Oid>,
    new: Option<Oid>,
) -> Option<(String, String)> {
    let zeros = "0".repeat(40);
    let name = |id: Option<Oid>| {
        let id = id.map(|id| id.to_string()).unwrap_or_else(|| zeros.clone());
        format::abbreviate(&location.common_directory, &abbreviation.1, &id, abbreviation.0)
    };
    Some((name(old)?, name(new)?))
}

/// What the two sides of a pair are, for the body of the header: text that the preview parser splits like Git's output,
/// or binary by Git's test, or too odd to vouch for (None).
#[allow(dead_code)] // not yet called: wired into `Git::patch` in a later wave
fn classify_sides(old: &[u8], new: &[u8], limit: u64) -> Option<bool> {
    if old.len() as u64 > limit || new.len() as u64 > limit {
        return None;
    }
    if git_treats_as_binary(old) || git_treats_as_binary(new) {
        return Some(true);
    }
    for side in [old, new] {
        if !side.is_empty() && !is_plain_text(side, limit) {
            return None;
        }
    }
    Some(false)
}

/// The engine of this process (one place for the accessor that lane A renames).
#[allow(dead_code)] // not yet called: wired into `Git::patch` in a later wave
fn engine(git: &Git) -> &Native {
    git.native()
}

/// `git diff --cached -- <path>`: the HEAD tree (an empty tree when HEAD is unborn) against the index, for one file,
/// in-process through `diff_tree_to_index`. Added, deleted and modified regular files, executable files and mode-only
/// changes, symbolic links, binary files, empty files, `full_context` and `ignore_whitespace`.
/// None for: a rename pair (`old_path`), a type change, a submodule, a conflict, an intent-to-add entry, a path Git
/// quotes, a file over the byte limit, a configuration or attribute the in-process diff does not reproduce, a split
/// or sparse index.
#[allow(dead_code)] // not yet called: wired into `Git::patch` in a later wave
pub(crate) fn try_staged_patch(git: &Git, location: &RepositoryLocation, request: &DiffRequest) -> Option<String> {
    if request.kind != DiffKind::Index || request.old_path.as_ref().is_some_and(|old| *old != request.path) {
        return None;
    }
    let worktree = location.worktree_path.as_ref()?;
    if !same_path(&request.directory, worktree) {
        return None;
    }
    let system_files = git.standard_attribute_files()?;
    let limit = git.read_options().native_patch_byte_limit;
    let file = request_file(request)?;
    let index_path = location.git_directory.join("index");
    let index_before = index_stamp(&index_path);
    let index = engine(git).indexes.read(&index_path)?;
    if index.has_extension("link") || index.has_extension("sdir") || has_unmerged_entry(&index, &request.path) {
        return None;
    }
    if index.find(&request.path).is_some_and(|entry| entry.intent_to_add) {
        return None;
    }
    let lease = engine(git).open(git, worktree, location)?;
    let repo = lease.repository();
    let config = repo.config().ok()?;
    if !repo.workdir().is_some_and(|w| same_path(w, worktree))
        || !same_path(repo.path(), &location.git_directory)
        || !diff_config_is_plain(&config)
        || format::needs_quoting(&request.path)
    {
        return None;
    }
    let abbreviation = engine(git).abbreviations.cached(&location.common_directory)?;
    if !has_simple_attributes(&index, repo, location, &file, &system_files) {
        return None;
    }
    let head = match repo.head() {
        Ok(head) => Some(head.peel_to_commit().ok()?.tree().ok()?),
        Err(error) if error.code() == git2::ErrorCode::UnbornBranch => None,
        Err(_) => return None,
    };
    let mut current = repo.index().ok()?;
    current.read(true).ok()?;
    let mut options = request_diff_options(request, &config);
    let diff = repo.diff_tree_to_index(head.as_ref(), Some(&current), Some(&mut options)).ok()?;
    if diff.deltas().len() != 1 {
        return None;
    }
    let delta = diff.get_delta(0)?;
    // The sides must be named exactly as asked: under `core.ignorecase` libgit2 pairs `a.txt` with `A.txt`, Git does not.
    let named = |file: git2::DiffFile<'_>| file.path().and_then(|p| p.to_str()) == Some(request.path.as_str());
    let (old_named, new_named) = (named(delta.old_file()), named(delta.new_file()));
    if match delta.status() {
        Delta::Added => !new_named,
        Delta::Deleted => !old_named,
        _ => !(old_named && new_named),
    } {
        return None;
    }
    let (old_mode, new_mode) = match delta.status() {
        Delta::Added => (None, mode_bits(delta.new_file().mode())),
        Delta::Deleted => (mode_bits(delta.old_file().mode()), None),
        Delta::Modified => (mode_bits(delta.old_file().mode()), mode_bits(delta.new_file().mode())),
        _ => return None,
    };
    // A link and a file are different kinds (Git prints a deletion and an addition): not this function's case.
    if let (Some(old), Some(new)) = (old_mode, new_mode)
        && (old == 0o120000) != (new == 0o120000)
    {
        return None;
    }
    let (old_id, new_id) = (old_mode.map(|_| delta.old_file().id()), new_mode.map(|_| delta.new_file().id()));
    if old_mode.is_none() && new_mode.is_none() || [old_id, new_id].iter().flatten().any(|id| id.is_zero()) {
        return None;
    }
    let read = |id: Option<Oid>| -> Option<Vec<u8>> {
        match id {
            None => Some(Vec::new()),
            Some(id) => Some(blob_within(repo, id, limit)?.content().to_vec()),
        }
    };
    let (old_bytes, new_bytes) = (read(old_id)?, read(new_id)?);
    let binary = classify_sides(&old_bytes, &new_bytes, limit)?;
    let same_object = old_id.is_some() && old_id == new_id;
    let (old_name, new_name) = pair_abbreviations(location, &abbreviation, old_id, new_id)?;
    let both_empty = old_bytes.is_empty() && new_bytes.is_empty();
    let pair = |body| format::PairHeader {
        path: &request.path,
        old_mode,
        new_mode,
        old_abbreviation: &old_name,
        new_abbreviation: &new_name,
        same_object,
        body,
    };
    let text = if same_object || both_empty {
        format::pair_header(&pair(format::Body::Nothing))
    } else if binary {
        format::pair_header(&pair(format::Body::Binary))
    } else {
        let mut patch = git2::Patch::from_diff(&diff, 0).ok()??;
        // Different objects without a hunk can only be a whitespace-only change under `ignore_whitespace`. Git prints
        // nothing for it (or a header with its mode lines, depending on the mode): not reproduced, so ask Git.
        if patch.num_hunks() == 0 {
            return None;
        }
        let content = patch.to_buf().ok()?;
        format::rebuild(content.as_str()?, &format::pair_header(&pair(format::Body::Hunks)), &old_bytes)?
    };
    if index_stamp(&index_path) != index_before {
        return None;
    }
    Some(text)
}

/// `git diff --no-index -- /dev/null <path>`: a file that is in neither the index nor the repository's history, as a
/// new file, in-process (`Patch::from_buffers` with an absent old side). Regular files only (no links), plain text,
/// an empty file or binary by Git's test; None for a file over the byte limit, a quoted path, a tracked path, or a
/// configuration or attribute the in-process diff does not reproduce. The mode is Git's `canon_mode` of the file
/// (executable where the file system has the bit; Windows files are 100644).
#[allow(dead_code)] // not yet called: wired into `Git::patch` in a later wave
pub(crate) fn try_untracked_patch(git: &Git, location: &RepositoryLocation, request: &DiffRequest) -> Option<String> {
    // `full_context` changes nothing for an all-added file; `-w` is not reproduced (Git decides what a whitespace-only
    // line is), so that request goes to Git.
    if request.kind != DiffKind::Untracked
        || request.ignore_whitespace
        || request.old_path.as_ref().is_some_and(|old| *old != request.path)
    {
        return None;
    }
    let worktree = location.worktree_path.as_ref()?;
    if !same_path(&request.directory, worktree) {
        return None;
    }
    let system_files = git.standard_attribute_files()?;
    let limit = git.read_options().native_patch_byte_limit;
    let (file, length, write_time) = working_file(request, limit)?;
    let index_path = location.git_directory.join("index");
    // A repository that never staged anything has no index file: that is an empty index, not an unknown one.
    let index = match std::fs::metadata(&index_path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            std::sync::Arc::new(IndexFile { version: 2, entries: Vec::new(), extensions: Vec::new() })
        }
        _ => engine(git).indexes.read(&index_path)?,
    };
    if index.has_extension("link")
        || index.has_extension("sdir")
        || index.find(&request.path).is_some()
        || has_unmerged_entry(&index, &request.path)
    {
        return None;
    }
    let lease = engine(git).open(git, worktree, location)?;
    let repo = lease.repository();
    let config = repo.config().ok()?;
    if !repo.workdir().is_some_and(|w| same_path(w, worktree))
        || !same_path(repo.path(), &location.git_directory)
        || !diff_config_is_plain(&config)
        || format::needs_quoting(&request.path)
    {
        return None;
    }
    let abbreviation = engine(git).abbreviations.cached(&location.common_directory)?;
    if !attributes_allow(&index, repo, location, &file, &system_files, true) {
        return None;
    }
    let bytes = read_limited(&file, limit)?;
    // Git converts a file on its way into the repository even for `--no-index`: CRLF becomes LF under
    // `core.autocrlf=true|input` and under `text`/`eol` attributes (declined above). Only content without a carriage
    // return is the same on both sides.
    if bytes.contains(&b'\r') && config.get_string("core.autocrlf").is_ok_and(|v| !v.eq_ignore_ascii_case("false")) {
        return None;
    }
    let metadata = std::fs::metadata(&file).ok()?;
    if bytes.len() as u64 != length || metadata.len() != length || metadata.modified().ok()? != write_time {
        return None;
    }
    let binary = classify_sides(&[], &bytes, limit)?;
    #[cfg(not(windows))]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 != 0 { 0o100755 } else { 0o100644 }
    };
    #[cfg(windows)]
    let mode = 0o100644;
    let id = Oid::hash_object(git2::ObjectType::Blob, &bytes).ok()?;
    let (old_name, new_name) = pair_abbreviations(location, &abbreviation, None, Some(id))?;
    let pair = |body| format::PairHeader {
        path: &request.path,
        old_mode: None,
        new_mode: Some(mode),
        old_abbreviation: &old_name,
        new_abbreviation: &new_name,
        same_object: false,
        body,
    };
    if bytes.is_empty() {
        return Some(format::pair_header(&pair(format::Body::Nothing)));
    }
    if binary {
        return Some(format::pair_header(&pair(format::Body::Binary)));
    }
    let mut options = request_diff_options(request, &config);
    let mut patch =
        git2::Patch::from_buffers(&[], None, &bytes, Some(Path::new(&request.path)), Some(&mut options)).ok()?;
    let content = patch.to_buf().ok()?;
    format::rebuild(content.as_str()?, &format::pair_header(&pair(format::Body::Hunks)), &[])
}

#[cfg(test)]
#[path = "native_patch_parity_tests.rs"]
mod parity_tests;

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
    if !same_path(&request.directory, worktree) {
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
    let (size, kind) = repo.odb().ok()?.read_header(oid).ok()?;
    if kind != git2::ObjectType::Blob {
        return None;
    }
    if size as u64 > SYNTAX_SOURCE_LIMIT {
        return Some(None);
    }
    let blob = repo.find_blob(oid).ok()?;
    Some(crate::source_text::syntax_source(blob.content()))
}
