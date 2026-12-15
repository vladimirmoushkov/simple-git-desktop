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
use git2::{DiffOptions, Oid, Repository};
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

/// C#: `HasSimpleAttributes(index, repo, checkout, file, systemFiles)`: the attribute files that can apply to the
/// file contain only text and eol attributes (working files, or their index versions where a file is missing).
fn has_simple_attributes(
    index: &IndexFile,
    repo: &Repository,
    location: &RepositoryLocation,
    file: &Path,
    system_files: &[PathBuf],
) -> bool {
    attributes_allow(index, repo, location, file, system_files)
}

fn attribute_text_allowed(text: &str, name: &str) -> bool {
    has_simple_attribute_text(text, Some(name))
}

fn attribute_file_allowed(path: &Path, name: &str) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else { return true };
    if !metadata.is_file() {
        return true;
    }
    if metadata.len() > SMALL_WORKING_FILE_LIMIT || is_reparse_point(path) {
        return false;
    }
    read_limited(path, SMALL_WORKING_FILE_LIMIT)
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .is_some_and(|text| attribute_text_allowed(&text, name))
}

fn attributes_allow(
    index: &IndexFile,
    repo: &Repository,
    location: &RepositoryLocation,
    file: &Path,
    system_files: &[PathBuf],
) -> bool {
    let Some(name) = file.file_name().map(|n| n.to_string_lossy().to_string()) else { return false };
    for attributes in shared_attribute_files(location, system_files) {
        if !attribute_file_allowed(&attributes, &name) {
            return false;
        }
    }
    let Some(root) = location.worktree_path.as_ref().map(full_path) else { return false };
    let mut directory = file.parent().map(Path::to_path_buf);
    while let Some(current) = directory {
        // A folder that is gone (a deleted file's) has no attribute file of its own: the index may still name one.
        if current.exists() && (!current.is_dir() || is_reparse_point(&current)) {
            return false;
        }
        let path = current.join(".gitattributes");
        let Some(folder) = relative_inside(&root, &current) else { return false };
        let relative =
            if folder.is_empty() { ".gitattributes".to_string() } else { format!("{folder}/.gitattributes") };
        if !attribute_file_allowed(&path, &name) {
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
                Ok(text) if attribute_text_allowed(text, &name) => {}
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

/// Why the configuration changes what `git diff` prints in a way the in-process patch does not reproduce (None: it
/// does not).
fn plain_config_problem(config: &git2::Config, export: bool) -> Option<&'static str> {
    if config_has(config, "core.attributesfile") {
        Some("the configuration sets core.attributesFile")
    } else if config.get_i32("diff.interhunkcontext").map(|v| v > 0).unwrap_or(false) {
        Some("the configuration sets diff.interHunkContext")
    } else if config_has(config, "core.bigfilethreshold") {
        Some("the configuration sets core.bigFileThreshold")
    } else if config_has(config, "core.abbrev") {
        Some("the configuration sets core.abbrev")
    } else if config_has(config, "attr.tree") {
        // Attributes also come from this tree-ish in Git; libgit2 ignores the setting, so a conversion rule there is lost.
        Some("the configuration sets attr.tree")
    } else if !export && config.get_bool("diff.suppressblankempty").unwrap_or(false) {
        // Git prints a blank context line as an empty line (no leading space); libgit2 does not. An export applies the
        // setting to the text afterwards (`apply_suppress_blank_empty`).
        Some("the configuration sets diff.suppressBlankEmpty")
    } else {
        None
    }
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

// ---------------------------------------------------------------------------------------------------------------
// The file-pair routes (no-Git migration, spec section 6 steps 2-4). Every route gathers the two sides of one file
// (blobs, or a working file converted as Git converts it on its way in), and `render_pair` prints them as Git does:
// the header (`patchformat::pair_header`), libgit2's hunks for the content (`Patch::from_buffers`) with Git's function
// context (`patchformat::rebuild`). Every guard that fails answers None, and a text the guards cannot vouch for is never
// returned (an empty answer would be a wrong diff, not "not handled"): `Some("")` only where Git itself prints nothing.

/// Git's own test (xdiff-interface.c `buffer_is_binary`): a NUL byte in the first 8000 bytes.
fn git_treats_as_binary(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(8000)].contains(&0)
}

/// `request.path` joined to the checkout must come back as the same relative path (no `..`, no alias).
fn request_file(request: &DiffRequest) -> Option<PathBuf> {
    let directory = full_path(&request.directory);
    let path = full_path(directory.join(&request.path));
    let relative = path.strip_prefix(&directory).ok()?.to_string_lossy().replace('\\', "/");
    (relative == request.path).then_some(path)
}

/// True when the index holds a conflict (a stage above 0) for `path`.
fn has_unmerged_entry(index: &IndexFile, path: &str) -> bool {
    let start = index.entries.partition_point(|entry| entry.path.as_bytes() < path.as_bytes());
    index.entries[start..].iter().take_while(|entry| entry.path == path).any(|entry| entry.stage != 0)
}

/// The options of `diff_options`, plus the request's display options (`--unified=1000000`, `--ignore-all-space`).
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

/// One side of a file pair: the Git mode, the object id and the content as Git would store it.
struct Side {
    mode: u32,
    id: Oid,
    bytes: Vec<u8>,
}

/// A regular file, an executable file or a symbolic link. A submodule, a folder or anything else is not a side.
fn is_file_mode(mode: u32) -> bool {
    matches!(mode, 0o100644 | 0o100755 | 0o120000)
}

/// The tree entry at `path` as a side: Outer None: not vouched for (a folder or submodule there, or too large).
/// Some(None): no entry.
fn tree_side(repo: &Repository, tree: Option<&git2::Tree>, path: &str, limit: u64) -> Option<Option<Side>> {
    let Some(tree) = tree else { return Some(None) };
    let Ok(entry) = tree.get_path(Path::new(path)) else { return Some(None) };
    let mode = entry.filemode_raw() as u32;
    if !is_file_mode(mode) || entry.kind() != Some(git2::ObjectType::Blob) {
        return None;
    }
    let blob = blob_within(repo, entry.id(), limit)?;
    Some(Some(Side { mode, id: entry.id(), bytes: blob.content().to_vec() }))
}

/// The index entry as a side (the stage-0 entry only): Outer None: not vouched for. Some(None): no entry.
fn index_side(repo: &Repository, index: &IndexFile, path: &str, limit: u64) -> Option<Option<Side>> {
    if has_unmerged_entry(index, path) {
        return None;
    }
    let Some(entry) = index.find(path) else { return Some(None) };
    if entry.intent_to_add || !is_file_mode(entry.mode) {
        return None;
    }
    let id = Oid::from_bytes(&entry.id).ok()?;
    let blob = blob_within(repo, id, limit)?;
    Some(Some(Side { mode: entry.mode, id, bytes: blob.content().to_vec() }))
}

/// The two sides printed as `git diff` prints them (the request's `full_context` and `ignore_whitespace` honoured).
/// `Some("")` when Git prints nothing: the sides are the same object and mode, or they differ only in white space
/// that `ignore_whitespace` skips. None for a pair this does not reproduce. `rename`: the old path and similarity
/// percentage of a pair Git detected as a rename.
fn render_pair(
    location: &RepositoryLocation,
    prepared: &Prepared<'_>,
    request: &DiffRequest,
    path: &str,
    rename: Option<(&str, u64)>,
    old: Option<&Side>,
    new: Option<&Side>,
) -> Option<String> {
    let limit = prepared.limit;
    if old.is_none() && new.is_none() {
        return None;
    }
    // A link and a file are different kinds (Git prints a deletion and an addition): not this function's case.
    if let (Some(old), Some(new)) = (old, new)
        && (old.mode == 0o120000) != (new.mode == 0o120000)
    {
        return None;
    }
    if rename.is_none()
        && let (Some(old), Some(new)) = (old, new)
        && old.id == new.id
        && old.mode == new.mode
    {
        return Some(String::new());
    }
    let empty: &[u8] = &[];
    let old_bytes = old.map_or(empty, |side| side.bytes.as_slice());
    let new_bytes = new.map_or(empty, |side| side.bytes.as_slice());
    let binary = classify_sides(old_bytes, new_bytes, limit)?;
    let same_object = matches!((old, new), (Some(old), Some(new)) if old.id == new.id);
    let (old_name, new_name) =
        pair_abbreviations(location, &prepared.abbreviation, old.map(|s| s.id), new.map(|s| s.id))?;
    let pair = |body| format::PairHeader {
        path,
        rename,
        old_mode: old.map(|side| side.mode),
        new_mode: new.map(|side| side.mode),
        old_abbreviation: &old_name,
        new_abbreviation: &new_name,
        same_object,
        body,
    };
    if same_object || (old_bytes.is_empty() && new_bytes.is_empty()) {
        return Some(format::pair_header(&pair(format::Body::Nothing)));
    }
    if binary {
        return Some(format::pair_header(&pair(format::Body::Binary)));
    }
    let mut options = request_diff_options(request, &prepared.config);
    let hunk_path = Some(Path::new(path));
    let mut patch = git2::Patch::from_buffers(old_bytes, hunk_path, new_bytes, hunk_path, Some(&mut options)).ok()?;
    if patch.num_hunks() == 0 {
        // Different objects without a hunk: a change in white space that `ignore_whitespace` skips. Git prints nothing
        // for it when the modes are the same; with a mode change it prints that, which is not reproduced.
        return match (old, new) {
            (Some(old), Some(new)) if request.ignore_whitespace && old.mode == new.mode && rename.is_none() => {
                Some(String::new())
            }
            _ => None,
        };
    }
    let content = patch.to_buf().ok()?;
    format::rebuild(content.as_str()?, &format::pair_header(&pair(format::Body::Hunks)), old_bytes)
}

/// A request that names another old path: Git's rename detection (`-M`) pairs the deleted old path with the created new
/// one when they are alike enough (50 %, `native_similarity`), and otherwise prints the two as a deletion and an
/// addition, in path order. `old`/`new` are the sides at the old and new path; `old_at_new` and `new_at_old` are
/// what the other side holds at the other path (a copy or an overwrite is not a rename: declined).
fn render_rename(
    location: &RepositoryLocation,
    prepared: &Prepared<'_>,
    request: &DiffRequest,
    old_path: &str,
    sides: (&Side, &Side),
    others_absent: bool,
) -> Option<String> {
    let (old, new) = sides;
    if !others_absent || format::needs_quoting(old_path) || request_file_path(old_path).is_none() {
        return None;
    }
    let regular = |side: &Side| matches!(side.mode, 0o100644 | 0o100755);
    let score = if old.id == new.id {
        similarity::MAX_SCORE
    } else if regular(old) && regular(new) && !old.bytes.is_empty() && !new.bytes.is_empty() {
        classify_sides(&old.bytes, &new.bytes, prepared.limit)?;
        similarity::score(&old.bytes, &new.bytes)
    } else {
        0
    };
    // Empty files and links are only ever renamed by identity, and an empty blob is never paired.
    if score >= similarity::MINIMUM_SCORE && !(old.id == new.id && old.bytes.is_empty()) {
        let percent = similarity::percent(score);
        return render_pair(
            location,
            prepared,
            request,
            &request.path,
            Some((old_path, percent)),
            Some(old),
            Some(new),
        );
    }
    if old.id == new.id {
        return None;
    }
    let deleted = render_pair(location, prepared, request, old_path, None, Some(old), None)?;
    let created = render_pair(location, prepared, request, &request.path, None, None, Some(new))?;
    Some(if old_path.as_bytes() < request.path.as_bytes() { deleted + &created } else { created + &deleted })
}

/// `path` is a plain relative path inside the checkout (no `..`, no alias), as a request's path must be.
fn request_file_path(path: &str) -> Option<()> {
    let plain = !path.is_empty()
        && !path.contains('\\')
        && path.split('/').all(|part| !part.is_empty() && part != "." && part != "..");
    plain.then_some(())
}

/// What every file-pair route needs: the parsed index, the leased handle, the configuration and the guards that are the
/// same for all of them.
struct Prepared<'a> {
    lease: Lease<'a>,
    config: git2::Config,
    abbreviation: (usize, std::sync::Arc<Vec<PathBuf>>),
    index: std::sync::Arc<IndexFile>,
    limit: u64,
    file: PathBuf,
    index_path: PathBuf,
    index_before: Option<(u64, std::time::SystemTime)>,
}

impl Prepared<'_> {
    fn repo(&self) -> &Repository {
        self.lease.repository()
    }

    /// The index changed since `prepare` read it: the answer would mix two states.
    fn index_unchanged(&self) -> bool {
        index_stamp(&self.index_path) == self.index_before
    }

    /// `bytes` as Git stores them (`native_convert`). None for a conversion that is not reproduced.
    fn convert(&self, path: &str, bytes: Vec<u8>) -> Option<Vec<u8>> {
        let action = convert::action_for(self.repo(), &self.config, path)?;
        if action == convert::Action::Verbatim {
            return Some(bytes);
        }
        if convert::safecrlf_dies(&self.config)? {
            return None;
        }
        let index_has_cr = if action == convert::Action::Auto && bytes.contains(&b'\r') {
            convert::index_blob_has_cr(&self.index, self.repo(), path, self.limit)?
        } else {
            false
        };
        let converted = match convert::to_git(action, &bytes, index_has_cr) {
            std::borrow::Cow::Owned(converted) => Some(converted),
            std::borrow::Cow::Borrowed(_) => None,
        };
        Some(converted.unwrap_or(bytes))
    }
}

/// The request's checkout, and its handle, configuration, index and abbreviation inputs, when every guard that all the
/// file-pair routes share holds (see `explain_decline` for the reasons).
fn prepare<'a>(
    git: &'a Git,
    location: &RepositoryLocation,
    request: &DiffRequest,
    purpose: &Purpose,
    objects_only: bool,
) -> Option<Prepared<'a>> {
    let worktree = location.worktree_path.as_ref()?;
    if !same_path(&request.directory, worktree) {
        return None;
    }
    let system_files = git.standard_attribute_files()?;
    let limit = purpose.limit;
    let file = request_file(request)?;
    let index_path = location.git_directory.join("index");
    let index_before = index_stamp(&index_path);
    // A repository that never staged anything has no index file: that is an empty index, not an unknown one.
    let index = match std::fs::metadata(&index_path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            std::sync::Arc::new(IndexFile { version: 2, entries: Vec::new(), extensions: Vec::new() })
        }
        _ => git.engine().indexes.read(&index_path)?,
    };
    if index.has_extension("link") || index.has_extension("sdir") {
        return None;
    }
    // A commit comparison reads objects only: it opens where commit reads do (a linked worktree's handle lacks the
    // repository configuration). The others read the checkout.
    let lease =
        git.engine().open(git, &if objects_only { object_directory(location) } else { worktree.clone() }, location)?;
    let repo = lease.repository();
    let config = repo.config().ok()?;
    let opened_right = if objects_only {
        can_read_commit_objects(repo, location)
    } else {
        repo.workdir().is_some_and(|w| same_path(w, worktree)) && same_path(repo.path(), &location.git_directory)
    };
    if !opened_right || plain_config_problem(&config, purpose.export).is_some() || format::needs_quoting(&request.path)
    {
        return None;
    }
    let abbreviation = git.engine().abbreviations.cached(&location.common_directory)?;
    if !has_simple_attributes(&index, repo, location, &file, &system_files) {
        return None;
    }
    Some(Prepared { lease, config, abbreviation, index, limit, file, index_path, index_before })
}

/// The working file of a request: missing (a deletion), or a regular file within the limit with its executable bit.
/// None for anything else (a link, a folder, a file that is large, offline or changing while it is read).
enum Working {
    Missing,
    File { bytes: Vec<u8>, executable: bool },
}

fn read_working(file: &Path, limit: u64) -> Option<Working> {
    let metadata = match std::fs::symlink_metadata(file) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(Working::Missing),
        Err(_) => return None,
    };
    if !metadata.is_file() || metadata.len() > limit || is_reparse_point(file) {
        return None;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x1000 != 0 {
            return None; // FILE_ATTRIBUTE_OFFLINE
        }
    }
    let bytes = read_limited(file, limit)?;
    let after = std::fs::metadata(file).ok()?;
    if bytes.len() as u64 != metadata.len()
        || after.len() != metadata.len()
        || after.modified().ok()? != metadata.modified().ok()?
    {
        return None;
    }
    #[cfg(not(windows))]
    let executable = {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    };
    #[cfg(windows)]
    let executable = false;
    Some(Working::File { bytes, executable })
}

/// The mode Git gives a working file that has an index entry (`ce_mode_from_stat`): the file system's with
/// `core.filemode`, else the entry's own. None where the file system's answer is not reproduced (Windows with
/// `core.filemode=true`).
fn working_mode(config: &git2::Config, entry_mode: Option<u32>, executable: bool) -> Option<u32> {
    let trust = config.get_bool("core.filemode").unwrap_or(!cfg!(windows));
    if trust {
        if cfg!(windows) {
            return None;
        }
        return Some(if executable { 0o100755 } else { 0o100644 });
    }
    Some(entry_mode.filter(|mode| matches!(mode, 0o100644 | 0o100755)).unwrap_or(0o100644))
}

fn hash_blob(bytes: &[u8]) -> Option<Oid> {
    Oid::hash_object(git2::ObjectType::Blob, bytes).ok()
}

/// A pair with a rename or copy detection of its own is not made here (`request.old_path` names another file).
fn is_rename_pair(request: &DiffRequest) -> bool {
    request.old_path.as_ref().is_some_and(|old| *old != request.path)
}

/// Unstaged changes of one small file: the index entry against the working file, converted as Git converts it
/// (C#: `TryReadSmallWorkingPatch`; also deleted files, empty and binary files, executable files and mode changes).
pub(crate) fn try_small_working_patch(
    git: &Git,
    location: &RepositoryLocation,
    request: &DiffRequest,
    purpose: &Purpose,
) -> Option<String> {
    if request.kind != DiffKind::Worktree || is_rename_pair(request) {
        return None;
    }
    let prepared = prepare(git, location, request, purpose, false)?;
    let repo = prepared.repo();
    let entry = prepared.index.find(&request.path)?;
    if entry.assume_valid || entry.skip_worktree || entry.intent_to_add || !entry.is_regular_file() {
        return None;
    }
    let entry_mode = entry.mode;
    let old = index_side(repo, &prepared.index, &request.path, prepared.limit)??;
    let new = match read_working(&prepared.file, prepared.limit)? {
        Working::Missing => None,
        Working::File { bytes, executable } => {
            let bytes = prepared.convert(&request.path, bytes)?;
            let mode = working_mode(&prepared.config, Some(entry_mode), executable)?;
            Some(Side { mode, id: hash_blob(&bytes)?, bytes })
        }
    };
    if !prepared.index_unchanged() {
        return None;
    }
    render_pair(location, &prepared, request, &request.path, None, Some(&old), new.as_ref())
}

/// One file of a commit against its parent (C#: `TryReadSmallCommitPatch`). With no parent in the request the commit is
/// compared with its only parent, or with the empty tree for a root commit (as `git diff-tree --root`). A merge commit
/// needs the parent in the request.
pub(crate) fn try_small_commit_patch(
    git: &Git,
    location: &RepositoryLocation,
    request: &DiffRequest,
    purpose: &Purpose,
) -> Option<String> {
    let commit_id = request.commit.as_deref()?;
    if request.kind != DiffKind::Commit
        || commit_id.len() != 40
        || request.parent.as_deref().is_some_and(|p| p.len() != 40)
    {
        return None;
    }
    let prepared = prepare(git, location, request, purpose, true)?;
    let repo = prepared.repo();
    let after_commit = repo.find_commit(Oid::from_str(commit_id).ok()?).ok()?;
    let after = after_commit.tree().ok()?;
    let before = match request.parent.as_deref() {
        Some(parent) => {
            // The parent must be one of the commit's parents: anything else is not "the actual selected parent".
            let parent = Oid::from_str(parent).ok()?;
            if !after_commit.parent_ids().any(|id| id == parent) {
                return None;
            }
            Some(repo.find_commit(parent).ok()?.tree().ok()?)
        }
        None => match after_commit.parent_count() {
            0 => None,
            1 => Some(after_commit.parent(0).ok()?.tree().ok()?),
            _ => return None,
        },
    };
    if let Some(old_path) = request.old_path.as_deref().filter(|old| *old != request.path) {
        let old = tree_side(repo, before.as_ref(), old_path, prepared.limit)?;
        let new = tree_side(repo, Some(&after), &request.path, prepared.limit)?;
        let new_before = tree_side(repo, before.as_ref(), &request.path, prepared.limit)?;
        let old_after = tree_side(repo, Some(&after), old_path, prepared.limit)?;
        let (old, new) = (old?, new?);
        let others_absent = new_before.is_none() && old_after.is_none();
        return render_rename(location, &prepared, request, old_path, (&old, &new), others_absent);
    }
    let old = tree_side(repo, before.as_ref(), &request.path, prepared.limit)?;
    let new = tree_side(repo, Some(&after), &request.path, prepared.limit)?;
    render_pair(location, &prepared, request, &request.path, None, old.as_ref(), new.as_ref())
}

/// The HEAD tree of the checkout (None when HEAD is unborn). Outer None: HEAD is not readable.
fn head_tree(repo: &Repository) -> Option<Option<git2::Tree<'_>>> {
    match repo.head() {
        Ok(head) => Some(Some(head.peel_to_commit().ok()?.tree().ok()?)),
        Err(error) if error.code() == git2::ErrorCode::UnbornBranch => Some(None),
        Err(_) => None,
    }
}

/// `git diff --cached -- <path>`: the HEAD tree (an empty tree when HEAD is unborn) against the index, for one file,
/// in-process. Added, deleted and modified regular files, executable files and mode-only changes, symbolic links,
/// binary files, empty files, `full_context` and `ignore_whitespace`.
/// None for: a rename pair (`old_path`), a type change, a submodule, a conflict, an intent-to-add entry, a path Git
/// quotes, a file over the byte limit, a configuration or attribute the in-process diff does not reproduce, a split
/// or sparse index.
pub(crate) fn try_staged_patch(
    git: &Git,
    location: &RepositoryLocation,
    request: &DiffRequest,
    purpose: &Purpose,
) -> Option<String> {
    if request.kind != DiffKind::Index {
        return None;
    }
    let prepared = prepare(git, location, request, purpose, false)?;
    let repo = prepared.repo();
    let head = head_tree(repo)?;
    if let Some(old_path) = request.old_path.as_deref().filter(|old| *old != request.path) {
        let old = tree_side(repo, head.as_ref(), old_path, prepared.limit)?;
        let new = index_side(repo, &prepared.index, &request.path, prepared.limit)?;
        // The old path must be gone from the index and the new one not in HEAD: a rename, not a copy or an overwrite.
        let new_in_head = tree_side(repo, head.as_ref(), &request.path, prepared.limit)?;
        let old_in_index = index_side(repo, &prepared.index, old_path, prepared.limit)?;
        if !prepared.index_unchanged() {
            return None;
        }
        let (old, new) = (old?, new?);
        let others_absent = new_in_head.is_none() && old_in_index.is_none();
        return render_rename(location, &prepared, request, old_path, (&old, &new), others_absent);
    }
    let old = tree_side(repo, head.as_ref(), &request.path, prepared.limit)?;
    let new = index_side(repo, &prepared.index, &request.path, prepared.limit)?;
    if !prepared.index_unchanged() {
        return None;
    }
    render_pair(location, &prepared, request, &request.path, None, old.as_ref(), new.as_ref())
}

/// `git diff HEAD -- <path>` of a conflicted file: HEAD against the working file, so the markers show as added lines
/// (a combined diff would be a different product). The working file is converted as Git converts it, and a file the
/// user deleted is a deletion.
pub(crate) fn try_conflict_patch(
    git: &Git,
    location: &RepositoryLocation,
    request: &DiffRequest,
    purpose: &Purpose,
) -> Option<String> {
    if request.kind != DiffKind::Conflict || is_rename_pair(request) {
        return None;
    }
    let prepared = prepare(git, location, request, purpose, false)?;
    let repo = prepared.repo();
    let head = head_tree(repo)?;
    let old = tree_side(repo, head.as_ref(), &request.path, prepared.limit)?;
    let start = prepared.index.entries.partition_point(|entry| entry.path.as_bytes() < request.path.as_bytes());
    let staged_mode = prepared.index.entries[start..]
        .iter()
        .find(|entry| entry.path == request.path)
        .map(|entry| entry.mode)
        .filter(|mode| is_file_mode(*mode));
    let new = match read_working(&prepared.file, prepared.limit)? {
        Working::Missing => None,
        Working::File { bytes, executable } => {
            let bytes = prepared.convert(&request.path, bytes)?;
            let mode = working_mode(&prepared.config, staged_mode, executable)?;
            Some(Side { mode, id: hash_blob(&bytes)?, bytes })
        }
    };
    if !prepared.index_unchanged() {
        return None;
    }
    render_pair(location, &prepared, request, &request.path, None, old.as_ref(), new.as_ref())
}

/// `git diff --no-index -- /dev/null <path>`: a file that is in neither the index nor the repository's history, as a
/// new file, in-process. Regular files only (no links), plain text, an empty file or binary by Git's test; the content
/// is converted as Git converts it on its way in (`native_convert`: Git does that for `--no-index` too). None for a
/// file over the byte limit, a quoted path, a tracked path, or a configuration or attribute the in-process diff does
/// not reproduce. The mode is Git's `canon_mode` of the file (executable where the file system has the bit; Windows
/// files are 100644).
pub(crate) fn try_untracked_patch(
    git: &Git,
    location: &RepositoryLocation,
    request: &DiffRequest,
    purpose: &Purpose,
) -> Option<String> {
    // `full_context` changes nothing for an all-added file; `-w` is not reproduced (Git decides what a whitespace-only
    // line is), so that request goes to Git.
    if request.kind != DiffKind::Untracked || request.ignore_whitespace || is_rename_pair(request) {
        return None;
    }
    let prepared = prepare(git, location, request, purpose, false)?;
    if prepared.index.find(&request.path).is_some() || has_unmerged_entry(&prepared.index, &request.path) {
        return None;
    }
    let Working::File { bytes, executable } = read_working(&prepared.file, prepared.limit)? else { return None };
    let bytes = prepared.convert(&request.path, bytes)?;
    let mode = if executable { 0o100755 } else { 0o100644 };
    let new = Side { mode, id: hash_blob(&bytes)?, bytes };
    if !prepared.index_unchanged() {
        return None;
    }
    render_pair(location, &prepared, request, &request.path, None, None, Some(&new))
}

/// The patch of one file for any kind of request, in-process. None where a guard fails (`explain_decline` says which).
pub(crate) fn try_patch(git: &Git, location: &RepositoryLocation, request: &DiffRequest) -> Option<String> {
    route(git, location, request, &Purpose::display(git))
}

/// What one in-process read of a patch is for: the preview (up to the fast-path limit, `diff.suppressBlankEmpty` forced
/// off as the command route forces it) or an export (Git's own bytes, user setting kept, a larger limit).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Purpose {
    pub limit: u64,
    pub export: bool,
}

/// Largest file (each side) an export makes in-process. The patches stay byte-identical to at least 4 MiB; an export
/// writes as it goes and is cancelled between chunks, so it has no first-rows budget to protect.
pub const EXPORT_BYTE_LIMIT: u64 = 4 * 1024 * 1024;

impl Purpose {
    pub(crate) fn display(git: &Git) -> Purpose {
        Purpose { limit: git.read_options().native_patch_byte_limit, export: false }
    }

    pub(crate) fn export(git: &Git) -> Purpose {
        Purpose { limit: git.read_options().native_patch_byte_limit.max(EXPORT_BYTE_LIMIT), export: true }
    }
}

fn route(git: &Git, location: &RepositoryLocation, request: &DiffRequest, purpose: &Purpose) -> Option<String> {
    match request.kind {
        DiffKind::Worktree => try_small_working_patch(git, location, request, purpose),
        DiffKind::Commit => try_small_commit_patch(git, location, request, purpose),
        DiffKind::Index => try_staged_patch(git, location, request, purpose),
        DiffKind::Untracked => try_untracked_patch(git, location, request, purpose),
        DiffKind::Conflict => try_conflict_patch(git, location, request, purpose),
    }
}

/// The text `git diff` writes for `request` (the arguments of `patch_arguments`, the user's configuration kept), made
/// in-process, or None where `explain_decline` says why not.
pub(crate) fn try_export_patch(git: &Git, location: &RepositoryLocation, request: &DiffRequest) -> Option<String> {
    let purpose = Purpose::export(git);
    let text = route(git, location, request, &purpose)?;
    let suppress = {
        let lease = git.engine().open(git, location.worktree_path.as_ref()?, location)?;
        lease.repository().config().ok()?.get_bool("diff.suppressblankempty").unwrap_or(false)
    };
    Some(if suppress { apply_suppress_blank_empty(&text) } else { text })
}

/// `diff.suppressBlankEmpty`: a context line that is only the context marker prints as an empty line.
fn apply_suppress_blank_empty(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        result.push_str(if line == " \n" { "\n" } else { line });
    }
    result
}

/// Why `try_patch` answered None, in words for the person that sees "Simple Git Desktop can't read the patch of a file
/// yet: ...". Re-checks the guards in the order the routes do. Only runs after a decline, so it may read again.
pub(crate) fn explain_decline(
    git: &Git,
    location: &RepositoryLocation,
    request: &DiffRequest,
    purpose: &Purpose,
) -> String {
    explain(git, location, request, purpose)
        .unwrap_or_else(|| "the file or a setting changes how Git shows it in a way that is not reproduced".to_string())
}

fn explain(git: &Git, location: &RepositoryLocation, request: &DiffRequest, purpose: &Purpose) -> Option<String> {
    let limit = purpose.limit;
    let kib = |bytes: u64| format!("{} KiB", bytes / 1024);
    if is_rename_pair(request) {
        return Some(
            if matches!(request.kind, DiffKind::Index | DiffKind::Commit) {
                "the file was renamed or copied, and this one is an empty file, a link, a copy, or has the old name still"
            } else {
                "the file was renamed, and only staged changes and commits pair a renamed file's changes"
            }
            .into(),
        );
    }
    let worktree = location.worktree_path.as_ref()?;
    if !same_path(&request.directory, worktree) {
        return Some("the file is in another checkout than the one that was opened".into());
    }
    if let Err(decline) = git.standard_attribute_files_reason() {
        return Some(decline.reason().to_string());
    }
    if format::needs_quoting(&request.path) {
        return Some("the file's name has a character that Git writes in quotes".into());
    }
    if request_file(request).is_none() {
        return Some("the file's name is not a path inside the checkout".into());
    }
    {
        let lease = git.engine().open(git, worktree, location)?;
        let repo = lease.repository();
        if let Some(problem) =
            repo.config().ok().as_ref().and_then(|config| plain_config_problem(config, purpose.export))
        {
            return Some(problem.into());
        }
        if request.kind == DiffKind::Commit {
            if request.commit.as_deref().is_none_or(|c| c.len() != 40) {
                return Some("the commit is not named by its full id".into());
            }
            if request.parent.is_none()
                && let Ok(commit) = repo.find_commit(Oid::from_str(request.commit.as_deref()?).ok()?)
                && commit.parent_count() > 1
            {
                return Some("the commit is a merge, and its parent for the comparison was not chosen".into());
            }
        }
        if let Ok(config) = repo.config()
            && convert::safecrlf_dies(&config).unwrap_or(true)
            && request.kind != DiffKind::Commit
            && request.kind != DiffKind::Index
        {
            return Some(
                "the configuration sets core.safecrlf to true, which makes Git refuse some conversions".into(),
            );
        }
    }
    let file = request_file(request)?;
    if let Ok(metadata) = std::fs::symlink_metadata(&file)
        && matches!(request.kind, DiffKind::Worktree | DiffKind::Untracked | DiffKind::Conflict)
    {
        if !metadata.is_file() {
            return Some("the working file is a link or a folder".into());
        }
        if metadata.len() > limit {
            return Some(format!("the working file is larger than {}", kib(limit)));
        }
    }
    if request.kind == DiffKind::Untracked && request.ignore_whitespace {
        return Some("a patch of an untracked file that ignores white space is not made yet".into());
    }
    let index_path = location.git_directory.join("index");
    if let Some(index) = git.engine().indexes.read(&index_path) {
        if index.has_extension("link") || index.has_extension("sdir") {
            return Some("the repository uses a split or sparse index".into());
        }
        if has_unmerged_entry(&index, &request.path) && request.kind != DiffKind::Conflict {
            return Some("the file has a merge conflict that is not resolved".into());
        }
        if let Some(entry) = index.find(&request.path) {
            if entry.intent_to_add {
                return Some("the file is marked intent-to-add".into());
            }
            if entry.assume_valid || entry.skip_worktree {
                return Some("the file is marked assume-unchanged or skip-worktree".into());
            }
            if !is_file_mode(entry.mode) {
                return Some("the path is a submodule".into());
            }
        }
        if let Some(system_files) = git.standard_attribute_files() {
            let lease = git.engine().open(git, worktree, location)?;
            if !has_simple_attributes(&index, lease.repository(), location, &file, &system_files) {
                return Some(
                    "an attribute rule applies to the file that is not text or eol (a filter, a diff driver, binary), or an \
                     attribute file is large"
                        .into(),
                );
            }
        }
    }
    Some(format!(
        "the file is binary-looking with odd line endings, is not valid UTF-8 text, is larger than {}, or is a type change",
        kib(limit)
    ))
}

#[cfg(test)]
#[path = "native_patch_parity_tests.rs"]
mod parity_tests;

#[path = "native_convert.rs"]
mod convert;

#[path = "native_similarity.rs"]
mod similarity;

/// Why `try_blob_side` answered None (the words after "can't read the text of a file for syntax colouring yet:").
pub(crate) fn explain_side_decline(git: &Git, location: &RepositoryLocation, request: &DiffRequest) -> String {
    let explained = (|| {
        let worktree = location.worktree_path.as_ref()?;
        if !same_path(&request.directory, worktree) {
            return Some("the file is in another checkout than the one that was opened".to_string());
        }
        if let Err(decline) = git.standard_attribute_files_reason() {
            return Some(decline.reason().to_string());
        }
        let lease = git.engine().open(git, &object_directory(location), location)?;
        if !can_read_commit_objects(lease.repository(), location) {
            return Some("the repository is shallow or uses grafts or replacement refs".to_string());
        }
        let index = git.engine().indexes.read(&location.git_directory.join("index"))?;
        if index.has_extension("link") || index.has_extension("sdir") {
            return Some("the repository uses a split or sparse index".to_string());
        }
        None
    })();
    explained.unwrap_or_else(|| "the commit or the file's object could not be read".to_string())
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
    if !same_path(&request.directory, worktree) {
        return None;
    }
    git.standard_attribute_files()?;
    let lease = git.engine().open(git, &object_directory(location), location)?;
    let repo = lease.repository();
    if !can_read_commit_objects(repo, location) {
        return None;
    }
    let oid = if revision.is_empty() {
        let index = git.engine().indexes.read(&location.git_directory.join("index"))?;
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
