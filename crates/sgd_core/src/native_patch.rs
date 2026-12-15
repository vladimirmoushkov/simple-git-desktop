//! In-process patches and diff sides (ports of `TryReadSmallWorkingPatch` in `GitRepository.Preview.cs` and
//! `TryReadSmallCommitPatch` in `GitRepository.CommitRead.cs`). libgit2 computes the hunks, `patchformat` makes the text
//! Git's. A route either answers or stops with a `Stop` that says why: the reason is the guard's own, so that what the
//! person reads is true of this file (a file that is busy or cannot be read is `Busy` or `Failed`, never "not supported").

use crate::Git;
use crate::index::IndexFile;
use crate::index::index_stamp;
use crate::model::*;
use crate::native::*;
use crate::patchformat as format;
use crate::process::{Decline, full_path};
use git2::{DiffOptions, Oid, Repository};
use std::path::{Path, PathBuf};

/// Why an in-process route did not answer. Every guard names its own reason: the words reach the person that sees "Simple
/// Git Desktop can't read the patch of a file yet: ...", so they must be true for this file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Stop {
    /// Not reproduced in-process. A command Git is asked instead.
    Unsupported(String),
    /// A file, the index or the repository was changing or held by another program: a retry can pass.
    Busy(String),
    /// A file or an object could not be read (permission denied, damaged): what the system said.
    Failed(String),
}

pub(crate) type Route<T> = Result<T, Stop>;

impl Stop {
    pub(crate) fn reason(&self) -> &str {
        match self {
            Stop::Unsupported(reason) | Stop::Busy(reason) | Stop::Failed(reason) => reason,
        }
    }
}

impl From<Decline> for Stop {
    fn from(decline: Decline) -> Stop {
        if decline.is_transient() {
            Stop::Busy(decline.reason().to_string())
        } else {
            Stop::Unsupported(decline.reason().to_string())
        }
    }
}

fn unsupported<T>(reason: impl Into<String>) -> Route<T> {
    Err(Stop::Unsupported(reason.into()))
}

fn busy<T>(reason: impl Into<String>) -> Route<T> {
    Err(Stop::Busy(reason.into()))
}

/// `Option` to a route result with a reason for the `None`.
trait OrStop<T> {
    fn or_stop(self, reason: &str) -> Route<T>;
}

impl<T> OrStop<T> for Option<T> {
    fn or_stop(self, reason: &str) -> Route<T> {
        self.ok_or_else(|| Stop::Unsupported(reason.to_string()))
    }
}

/// What the system said about a file it would not read. A sharing or lock violation is another program holding it
/// (`Busy`, a retry can pass); anything else (permission denied, a damaged disk) is what it is.
fn io_stop(path: &Path, error: &std::io::Error) -> Stop {
    let held = matches!(error.raw_os_error(), Some(32) | Some(33)) && cfg!(windows)
        || matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::ResourceBusy);
    if held {
        Stop::Busy(format!("{} is in use by another program ({error})", path.display()))
    } else {
        Stop::Failed(format!("{} could not be read ({error})", path.display()))
    }
}

/// `route`, again after a short pause while it answers `Busy` (at most three more times).
pub(crate) fn with_retries(mut route: impl FnMut() -> Route<String>) -> Route<String> {
    for _ in 0..3 {
        match route() {
            Err(Stop::Busy(_)) => std::thread::sleep(std::time::Duration::from_millis(40)),
            other => return other,
        }
    }
    route()
}

/// Largest blob or working file (each side) whose patch is computed in-process by default (C#:
/// `DefaultNativePatchByteLimit`; `ReadOptions::native_patch_byte_limit`). Above about 512 KiB a new `git diff`
/// process is as fast as libgit2 plus the guards; the patches stay byte-identical up to at least 4 MiB.
pub const NATIVE_PATCH_BYTE_LIMIT: u64 = 512 * 1024;
const SYNTAX_SOURCE_LIMIT: u64 = 2 * 1024 * 1024;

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
) -> Route<(String, String)> {
    let zeros = "0".repeat(40);
    let name = |id: Option<Oid>| {
        let id = id.map(|id| id.to_string()).unwrap_or_else(|| zeros.clone());
        format::abbreviate(&location.common_directory, &abbreviation.1, &id, abbreviation.0)
            .or_stop("a pack index of the repository could not be read to shorten the object ids")
    };
    Ok((name(old)?, name(new)?))
}

/// What the two sides of a pair are, for the body of the header: text that the preview parser splits like Git's output,
/// or binary by Git's test, or too odd to vouch for (None).
fn classify_sides(old: &[u8], new: &[u8], limit: u64) -> Route<bool> {
    if old.len() as u64 > limit || new.len() as u64 > limit {
        return unsupported(format!("a side is larger than {} KiB", limit / 1024));
    }
    if git_treats_as_binary(old) || git_treats_as_binary(new) {
        return Ok(true);
    }
    for side in [old, new] {
        if side.is_empty() {
            continue;
        }
        if std::str::from_utf8(side).is_err() {
            return unsupported("the text is not valid UTF-8 (Windows-1252, Shift-JIS and the like are not shown yet)");
        }
        // The preview reader splits lines at line feeds: a carriage return that is not before one is not reproduced.
        let mut rest = side;
        while let Some(carriage_return) = rest.iter().position(|b| *b == b'\r') {
            if rest.get(carriage_return + 1) != Some(&b'\n') {
                return unsupported("the text has a carriage return that is not before a line feed");
            }
            rest = &rest[carriage_return + 2..];
        }
    }
    Ok(false)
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

/// The blob `id` for a side, at most `limit` bytes, with the reason when it is not (too large, not a blob) or cannot be
/// read.
fn blob_for<'r>(repo: &'r Repository, id: Oid, limit: u64, what: &str) -> Route<git2::Blob<'r>> {
    let (size, kind) = repo
        .odb()
        .and_then(|odb| odb.read_header(id))
        .map_err(|error| Stop::Failed(format!("the object of {what} could not be read ({error})")))?;
    if kind != git2::ObjectType::Blob {
        return unsupported(format!("{what} is not a file"));
    }
    if size as u64 > limit {
        return unsupported(format!("{what} is larger than {} KiB", limit / 1024));
    }
    repo.find_blob(id).map_err(|error| Stop::Failed(format!("the object of {what} could not be read ({error})")))
}

/// libgit2's "no such path" answer of a tree lookup: the path is not in the tree. Any other error (a tree object that
/// is missing or damaged) is not "absent".
fn is_absent_path(error: &git2::Error) -> bool {
    error.code() == git2::ErrorCode::NotFound && error.class() == git2::ErrorClass::Tree
}

/// The tree entry at `path` as a side. Ok(None): no entry.
fn tree_side(repo: &Repository, tree: Option<&git2::Tree>, path: &str, limit: u64) -> Route<Option<Side>> {
    let Some(tree) = tree else { return Ok(None) };
    let entry = match tree.get_path(Path::new(path)) {
        Ok(entry) => entry,
        Err(error) if is_absent_path(&error) => return Ok(None),
        Err(error) => {
            return Err(Stop::Failed(format!("the tree entry of {path} could not be read ({error})")));
        }
    };
    let mode = entry.filemode_raw() as u32;
    if entry.kind() == Some(git2::ObjectType::Commit) {
        return unsupported(format!("{path} is a submodule"));
    }
    if !is_file_mode(mode) || entry.kind() != Some(git2::ObjectType::Blob) {
        return unsupported(format!("{path} is a folder or has a mode other than a file or a link"));
    }
    let blob = blob_for(repo, entry.id(), limit, path)?;
    Ok(Some(Side { mode, id: entry.id(), bytes: blob.content().to_vec() }))
}

/// The index entry as a side (the stage-0 entry only). Ok(None): no entry.
fn index_side(repo: &Repository, index: &IndexFile, path: &str, limit: u64) -> Route<Option<Side>> {
    if has_unmerged_entry(index, path) {
        return unsupported("the file has a merge conflict that is not resolved");
    }
    let Some(entry) = index.find(path) else { return Ok(None) };
    if entry.intent_to_add {
        return unsupported("the file is marked intent-to-add");
    }
    if entry.mode & 0o170000 == 0o160000 {
        return unsupported(format!("{path} is a submodule"));
    }
    if !is_file_mode(entry.mode) {
        return unsupported(format!("{path} has a mode other than a file or a link"));
    }
    let id = Oid::from_bytes(&entry.id).map_err(|error| Stop::Failed(format!("the index holds a bad id ({error})")))?;
    let blob = blob_for(repo, id, limit, path)?;
    Ok(Some(Side { mode: entry.mode, id, bytes: blob.content().to_vec() }))
}

/// The two sides printed as `git diff` prints them (the request's `full_context` and `ignore_whitespace` honoured).
/// `Some("")` when Git prints nothing: the sides are the same object and mode, or they differ only in white space
/// that `ignore_whitespace` skips. Unsupported for a pair this does not reproduce. `rename`: the old path and
/// similarity percentage of a pair Git detected as a rename.
fn render_pair(
    location: &RepositoryLocation,
    prepared: &Prepared<'_>,
    request: &DiffRequest,
    path: &str,
    rename: Option<(&str, u64)>,
    old: Option<&Side>,
    new: Option<&Side>,
) -> Route<String> {
    let limit = prepared.limit;
    if old.is_none() && new.is_none() {
        return unsupported("neither side of the file exists");
    }
    // A link and a file are different kinds (Git prints a deletion and an addition): not this function's case.
    if let (Some(old), Some(new)) = (old, new)
        && (old.mode == 0o120000) != (new.mode == 0o120000)
    {
        return unsupported("the file changed between a link and a regular file");
    }
    if rename.is_none()
        && let (Some(old), Some(new)) = (old, new)
        && old.id == new.id
        && old.mode == new.mode
    {
        return Ok(String::new());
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
        return Ok(format::pair_header(&pair(format::Body::Nothing)));
    }
    if binary {
        return Ok(format::pair_header(&pair(format::Body::Binary)));
    }
    let mut options = request_diff_options(request, &prepared.config);
    let hunk_path = Some(Path::new(path));
    let mut patch = git2::Patch::from_buffers(old_bytes, hunk_path, new_bytes, hunk_path, Some(&mut options))
        .map_err(|error| Stop::Unsupported(format!("libgit2 could not compare the two sides ({error})")))?;
    if patch.num_hunks() == 0 {
        // Different objects without a hunk: a change in white space that `ignore_whitespace` skips. Git prints nothing
        // for it when the modes are the same; with a mode change it prints that, which is not reproduced.
        return match (old, new) {
            (Some(old), Some(new)) if request.ignore_whitespace && old.mode == new.mode && rename.is_none() => {
                Ok(String::new())
            }
            _ => unsupported(
                "the two sides differ only in white space that the comparison ignores, together with a mode change or a rename",
            ),
        };
    }
    let content = patch
        .to_buf()
        .map_err(|error| Stop::Unsupported(format!("libgit2 could not print the patch ({error})")))?;
    let text =
        std::str::from_utf8(&content).map_err(|_| Stop::Unsupported("the patch text is not valid UTF-8".into()))?;
    format::rebuild(text, &format::pair_header(&pair(format::Body::Hunks)), old_bytes)
        .or_stop("libgit2's hunks have a shape the patch text cannot be rebuilt from")
}

/// A request that names another old path: Git's rename detection (`-M`) pairs the deleted old path with the created new
/// one when they are alike enough (50 %, `native_similarity`), and otherwise prints the two as a deletion and an
/// addition, in path order. `old`/`new` are the sides at the old and new path; `others_absent`: the other side holds
/// nothing at the other path (a copy or an overwrite is not a rename).
fn render_rename(
    location: &RepositoryLocation,
    prepared: &Prepared<'_>,
    request: &DiffRequest,
    old_path: &str,
    sides: (&Side, &Side),
    others_absent: bool,
) -> Route<String> {
    let (old, new) = sides;
    if !others_absent {
        return unsupported(
            "the old name is still there, or the new name was there before: a copy or an overwrite, not a rename",
        );
    }
    if format::needs_quoting(old_path) {
        return unsupported("the old name has a character that Git writes in quotes");
    }
    if request_file_path(old_path).is_none() {
        return unsupported("the old name is not a path inside the checkout");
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
        return unsupported("the renamed file is empty: Git pairs an empty file with another by identity only");
    }
    let deleted = render_pair(location, prepared, request, old_path, None, Some(old), None)?;
    let created = render_pair(location, prepared, request, &request.path, None, None, Some(new))?;
    Ok(if old_path.as_bytes() < request.path.as_bytes() { deleted + &created } else { created + &deleted })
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
    fn index_unchanged(&self) -> Route<()> {
        if index_stamp(&self.index_path) == self.index_before {
            Ok(())
        } else {
            busy("the index changed while the file was read")
        }
    }

    /// `bytes` as Git stores them (`native_convert`).
    fn convert(&self, path: &str, bytes: Vec<u8>) -> Route<Vec<u8>> {
        let action = convert::action_for(self.repo(), &self.config, path).or_stop(
            "an attribute or a setting applies to the file that changes how Git converts it (a filter, ident, crlf or working-tree-encoding attribute, or an unreadable core.autocrlf)",
        )?;
        if action == convert::Action::Verbatim {
            return Ok(bytes);
        }
        if convert::safecrlf_dies(&self.config).or_stop("core.safecrlf has a value Git would reject")? {
            return unsupported(
                "the configuration sets core.safecrlf to true, which makes Git refuse some conversions",
            );
        }
        let index_has_cr = if action == convert::Action::Auto && bytes.contains(&b'\r') {
            convert::index_blob_has_cr(&self.index, self.repo(), path, self.limit)
                .or_stop("the index's copy of the file could not be read to see whether it has carriage returns")?
        } else {
            false
        };
        let converted = match convert::to_git(action, &bytes, index_has_cr) {
            std::borrow::Cow::Owned(converted) => Some(converted),
            std::borrow::Cow::Borrowed(_) => None,
        };
        Ok(converted.unwrap_or(bytes))
    }
}

/// Why the objects of a repository handle cannot be read as Git reads them: grafts, replacement refs, a shallow
/// history, or a handle on another folder than the one the request is about. None: they can.
fn objects_problem(repo: &Repository, location: &RepositoryLocation) -> Option<String> {
    let at_git_directory = same_path(repo.path(), &location.git_directory) && repo.is_bare() == location.is_bare;
    let at_common = same_path(repo.path(), &location.common_directory)
        && !same_path(&location.common_directory, &location.git_directory);
    if !(at_git_directory || at_common) {
        return Some("the repository was opened at another folder than the one the request is about".into());
    }
    if repo.is_shallow() {
        return Some("the repository is shallow".into());
    }
    if location.common_directory.join("info").join("grafts").exists() {
        return Some("the repository has a grafts file".into());
    }
    match repo.references_glob("refs/replace/*") {
        Ok(mut references) => references.next().is_some().then(|| "the repository has replacement refs".to_string()),
        Err(error) => Some(format!("the replacement refs could not be listed ({error})")),
    }
}

/// The request's checkout, and its handle, configuration, index and abbreviation inputs, when every guard that all the
/// file-pair routes share holds.
fn prepare<'a>(
    git: &'a Git,
    location: &RepositoryLocation,
    request: &DiffRequest,
    purpose: &Purpose,
    objects_only: bool,
) -> Route<Prepared<'a>> {
    let worktree = location.worktree_path.as_ref().or_stop("the repository has no working folder")?;
    if !same_path(&request.directory, worktree) {
        return unsupported("the file is in another checkout than the one that was opened");
    }
    let system_files = git.standard_attribute_files_reason()?;
    let limit = purpose.limit;
    if format::needs_quoting(&request.path) {
        return unsupported("the file's name has a character that Git writes in quotes");
    }
    let file = request_file(request).or_stop("the file's name is not a path inside the checkout")?;
    let index_path = location.git_directory.join("index");
    let index_before = index_stamp(&index_path);
    // A repository that never staged anything has no index file: that is an empty index, not an unknown one.
    let index = match std::fs::metadata(&index_path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            std::sync::Arc::new(IndexFile { version: 2, entries: Vec::new(), extensions: Vec::new() })
        }
        Err(error) => return Err(io_stop(&index_path, &error)),
        Ok(_) => match git.engine().indexes.read(&index_path) {
            Some(index) => index,
            // A changed stamp: another program was writing it. Otherwise it is in a form that is not read.
            None if index_stamp(&index_path) != index_before => {
                return busy("the index changed while it was read");
            }
            None => return unsupported("the index is in a form Simple Git Desktop does not read"),
        },
    };
    if index.has_extension("link") || index.has_extension("sdir") {
        return unsupported("the repository uses a split or sparse index");
    }
    // A commit comparison reads objects only: it opens where commit reads do (a linked worktree's handle lacks the
    // repository configuration). The others read the checkout.
    let lease = git
        .engine()
        .open(git, &if objects_only { object_directory(location) } else { worktree.clone() }, location)
        .or_stop("the repository could not be opened for reading")?;
    let repo = lease.repository();
    let config = repo
        .config()
        .map_err(|error| Stop::Failed(format!("the repository's configuration could not be read ({error})")))?;
    if objects_only {
        if let Some(problem) = objects_problem(repo, location) {
            return unsupported(problem);
        }
    } else if !(repo.workdir().is_some_and(|w| same_path(w, worktree)) && same_path(repo.path(), &location.git_directory))
    {
        return unsupported("the repository was opened at another folder than the one the request is about");
    }
    if let Some(problem) = plain_config_problem(&config, purpose.export) {
        return unsupported(problem);
    }
    let abbreviation = git.engine().abbreviations.cached(&location.common_directory).or_stop(
        "the repository borrows objects from another (alternates), has an incremental multi-pack index, or has a pack index in a form that is not read",
    )?;
    if !has_simple_attributes(&index, repo, location, &file, &system_files) {
        return unsupported(
            "an attribute rule applies to the file that is not text or eol (a filter, a diff driver, binary), or an attribute file is large",
        );
    }
    Ok(Prepared { lease, config, abbreviation, index, limit, file, index_path, index_before })
}

/// The working file of a request: missing (a deletion), or a regular file within the limit with its executable bit.
enum Working {
    Missing,
    File { bytes: Vec<u8>, executable: bool },
}

fn read_working(file: &Path, limit: u64) -> Route<Working> {
    let metadata = match std::fs::symlink_metadata(file) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Working::Missing),
        Err(error) => return Err(io_stop(file, &error)),
    };
    if !metadata.is_file() || is_reparse_point(file) {
        return unsupported("the working file is a link or a folder");
    }
    if metadata.len() > limit {
        return unsupported(format!("the working file is larger than {} KiB", limit / 1024));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x1000 != 0 {
            // FILE_ATTRIBUTE_OFFLINE
            return unsupported("the working file is offline (a cloud file that is not downloaded)");
        }
    }
    let bytes = {
        use std::io::Read;
        let opened = std::fs::File::open(file).map_err(|error| io_stop(file, &error))?;
        let mut bytes = Vec::new();
        opened.take(limit.saturating_add(1)).read_to_end(&mut bytes).map_err(|error| io_stop(file, &error))?;
        bytes
    };
    let after = std::fs::metadata(file).map_err(|error| io_stop(file, &error))?;
    if bytes.len() as u64 != metadata.len()
        || after.len() != metadata.len()
        || after.modified().ok() != metadata.modified().ok()
    {
        return busy(format!("{} changed while it was read", file.display()));
    }
    #[cfg(not(windows))]
    let executable = {
        use std::os::unix::fs::PermissionsExt;
        owner_executable(metadata.permissions().mode())
    };
    #[cfg(windows)]
    let executable = false;
    Ok(Working::File { bytes, executable })
}

/// Git's `canon_mode` and `ce_mode_from_stat` look at the owner's execute bit only (`S_IXUSR`): a file that only its
/// group or others can execute is 100644.
#[cfg(any(unix, test))]
fn owner_executable(mode: u32) -> bool {
    mode & 0o100 != 0
}

/// The mode Git gives a working file that has an index entry (`ce_mode_from_stat`): the file system's with
/// `core.filemode`, else the entry's own. On Windows Git has no execute bit to read, so a regular file is 100644
/// whatever `core.filemode` says.
fn working_mode(config: &git2::Config, entry_mode: Option<u32>, executable: bool) -> u32 {
    let trust = config.get_bool("core.filemode").unwrap_or(!cfg!(windows));
    if trust {
        return if executable { 0o100755 } else { 0o100644 };
    }
    entry_mode.filter(|mode| matches!(mode, 0o100644 | 0o100755)).unwrap_or(0o100644)
}

fn hash_blob(bytes: &[u8]) -> Route<Oid> {
    Oid::hash_object(git2::ObjectType::Blob, bytes)
        .map_err(|error| Stop::Failed(format!("the content could not be hashed ({error})")))
}

/// A pair with a rename or copy detection of its own is not made here (`request.old_path` names another file).
fn is_rename_pair(request: &DiffRequest) -> bool {
    request.old_path.as_ref().is_some_and(|old| *old != request.path)
}

const RENAMED_WORKING_FILE: &str =
    "the file was renamed, and only staged changes and commits pair a renamed file's changes";

/// Unstaged changes of one small file: the index entry against the working file, converted as Git converts it
/// (C#: `TryReadSmallWorkingPatch`; also deleted files, empty and binary files, executable files and mode changes).
pub(crate) fn try_small_working_patch(
    git: &Git,
    location: &RepositoryLocation,
    request: &DiffRequest,
    purpose: &Purpose,
) -> Route<String> {
    if request.kind != DiffKind::Worktree {
        return unsupported("this is not a request for the unstaged changes of a file");
    }
    if is_rename_pair(request) {
        return unsupported(RENAMED_WORKING_FILE);
    }
    let prepared = prepare(git, location, request, purpose, false)?;
    let repo = prepared.repo();
    let entry = prepared.index.find(&request.path).or_stop("the file is not in the index")?;
    if entry.assume_valid || entry.skip_worktree {
        return unsupported("the file is marked assume-unchanged or skip-worktree");
    }
    if entry.intent_to_add {
        return unsupported("the file is marked intent-to-add");
    }
    if !entry.is_regular_file() {
        return unsupported("the path is a submodule or a link");
    }
    let entry_mode = entry.mode;
    let old = index_side(repo, &prepared.index, &request.path, prepared.limit)?
        .or_stop("the file is not in the index")?;
    let new = match read_working(&prepared.file, prepared.limit)? {
        Working::Missing => None,
        Working::File { bytes, executable } => {
            let bytes = prepared.convert(&request.path, bytes)?;
            let mode = working_mode(&prepared.config, Some(entry_mode), executable);
            Some(Side { mode, id: hash_blob(&bytes)?, bytes })
        }
    };
    prepared.index_unchanged()?;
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
) -> Route<String> {
    let commit_id = request.commit.as_deref().unwrap_or("");
    if request.kind != DiffKind::Commit || commit_id.len() != 40 {
        return unsupported("the commit is not named by its full id");
    }
    if request.parent.as_deref().is_some_and(|p| p.len() != 40) {
        return unsupported("the parent commit is not named by its full id");
    }
    let prepared = prepare(git, location, request, purpose, true)?;
    let repo = prepared.repo();
    let read_commit = |id: Oid| {
        repo.find_commit(id).map_err(|error| Stop::Failed(format!("the commit {id} could not be read ({error})")))
    };
    fn read_tree<'r>(commit: &git2::Commit<'r>) -> Route<git2::Tree<'r>> {
        commit
            .tree()
            .map_err(|error| Stop::Failed(format!("the tree of commit {} could not be read ({error})", commit.id())))
    }
    let after_commit = read_commit(Oid::from_str(commit_id).map_err(|e| Stop::Unsupported(e.to_string()))?)?;
    let after = read_tree(&after_commit)?;
    let before = match request.parent.as_deref() {
        Some(parent) => {
            // The parent must be one of the commit's parents: anything else is not "the actual selected parent".
            let parent = Oid::from_str(parent).map_err(|e| Stop::Unsupported(e.to_string()))?;
            if !after_commit.parent_ids().any(|id| id == parent) {
                return unsupported("the chosen parent is not a parent of the commit");
            }
            Some(read_tree(&read_commit(parent)?)?)
        }
        None => match after_commit.parent_count() {
            0 => None,
            1 => {
                let parent = after_commit
                    .parent(0)
                    .map_err(|error| Stop::Failed(format!("the parent commit could not be read ({error})")))?;
                Some(read_tree(&parent)?)
            }
            _ => return unsupported("the commit is a merge, and its parent for the comparison was not chosen"),
        },
    };
    if let Some(old_path) = request.old_path.as_deref().filter(|old| *old != request.path) {
        let old = tree_side(repo, before.as_ref(), old_path, prepared.limit)?;
        let new = tree_side(repo, Some(&after), &request.path, prepared.limit)?;
        let new_before = tree_side(repo, before.as_ref(), &request.path, prepared.limit)?;
        let old_after = tree_side(repo, Some(&after), old_path, prepared.limit)?;
        let old = old.or_stop("the old name is not in the parent commit")?;
        let new = new.or_stop("the new name is not in the commit")?;
        let others_absent = new_before.is_none() && old_after.is_none();
        return render_rename(location, &prepared, request, old_path, (&old, &new), others_absent);
    }
    let old = tree_side(repo, before.as_ref(), &request.path, prepared.limit)?;
    let new = tree_side(repo, Some(&after), &request.path, prepared.limit)?;
    render_pair(location, &prepared, request, &request.path, None, old.as_ref(), new.as_ref())
}

/// The HEAD tree of the checkout (None when HEAD is unborn).
fn head_tree(repo: &Repository) -> Route<Option<git2::Tree<'_>>> {
    match repo.head() {
        Ok(head) => {
            let commit = head
                .peel_to_commit()
                .map_err(|error| Stop::Failed(format!("the commit HEAD names could not be read ({error})")))?;
            commit
                .tree()
                .map(Some)
                .map_err(|error| Stop::Failed(format!("the tree of HEAD could not be read ({error})")))
        }
        Err(error) if error.code() == git2::ErrorCode::UnbornBranch => Ok(None),
        Err(error) => Err(Stop::Failed(format!("HEAD could not be read ({error})"))),
    }
}

/// `git diff --cached -- <path>`: the HEAD tree (an empty tree when HEAD is unborn) against the index, for one file,
/// in-process. Added, deleted and modified regular files, executable files and mode-only changes, symbolic links,
/// binary files, empty files, `full_context` and `ignore_whitespace`.
/// Unsupported for: a type change, a submodule, a conflict, an intent-to-add entry, a path Git quotes, a file over the
/// byte limit, a configuration or attribute the in-process diff does not reproduce, a split or sparse index.
pub(crate) fn try_staged_patch(
    git: &Git,
    location: &RepositoryLocation,
    request: &DiffRequest,
    purpose: &Purpose,
) -> Route<String> {
    if request.kind != DiffKind::Index {
        return unsupported("this is not a request for the staged changes of a file");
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
        prepared.index_unchanged()?;
        let old = old.or_stop("the old name is not in HEAD")?;
        let new = new.or_stop("the new name is not in the index")?;
        let others_absent = new_in_head.is_none() && old_in_index.is_none();
        return render_rename(location, &prepared, request, old_path, (&old, &new), others_absent);
    }
    let old = tree_side(repo, head.as_ref(), &request.path, prepared.limit)?;
    let new = index_side(repo, &prepared.index, &request.path, prepared.limit)?;
    prepared.index_unchanged()?;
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
) -> Route<String> {
    if request.kind != DiffKind::Conflict {
        return unsupported("this is not a request for a conflicted file");
    }
    if is_rename_pair(request) {
        return unsupported(RENAMED_WORKING_FILE);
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
            let mode = working_mode(&prepared.config, staged_mode, executable);
            Some(Side { mode, id: hash_blob(&bytes)?, bytes })
        }
    };
    prepared.index_unchanged()?;
    render_pair(location, &prepared, request, &request.path, None, old.as_ref(), new.as_ref())
}

/// `git diff --no-index -- /dev/null <path>`: a file that is in neither the index nor the repository's history, as a
/// new file, in-process. Regular files only (no links), plain text, an empty file or binary by Git's test; the content
/// is converted as Git converts it on its way in (`native_convert`: Git does that for `--no-index` too). Unsupported for
/// a file over the byte limit, a quoted path, a tracked path, or a configuration or attribute the in-process diff does
/// not reproduce. The mode is Git's `canon_mode` of the file (executable where the file system has the bit; Windows
/// files are 100644).
pub(crate) fn try_untracked_patch(
    git: &Git,
    location: &RepositoryLocation,
    request: &DiffRequest,
    purpose: &Purpose,
) -> Route<String> {
    if request.kind != DiffKind::Untracked {
        return unsupported("this is not a request for an untracked file");
    }
    // `full_context` changes nothing for an all-added file; `-w` is not reproduced (Git decides what a whitespace-only
    // line is), so that request goes to Git.
    if request.ignore_whitespace {
        return unsupported("a patch of an untracked file that ignores white space is not made yet");
    }
    if is_rename_pair(request) {
        return unsupported(RENAMED_WORKING_FILE);
    }
    let prepared = prepare(git, location, request, purpose, false)?;
    if prepared.index.find(&request.path).is_some() {
        return unsupported("the file is in the index, so it is not untracked");
    }
    if has_unmerged_entry(&prepared.index, &request.path) {
        return unsupported("the file has a merge conflict that is not resolved");
    }
    let Working::File { bytes, executable } = read_working(&prepared.file, prepared.limit)? else {
        return unsupported("the file is gone");
    };
    let bytes = prepared.convert(&request.path, bytes)?;
    let mode = if executable { 0o100755 } else { 0o100644 };
    let new = Side { mode, id: hash_blob(&bytes)?, bytes };
    prepared.index_unchanged()?;
    render_pair(location, &prepared, request, &request.path, None, None, Some(&new))
}

/// The patch of one file for any kind of request, in-process.
pub(crate) fn try_patch(git: &Git, location: &RepositoryLocation, request: &DiffRequest) -> Route<String> {
    let purpose = Purpose::display(git);
    with_retries(|| route(git, location, request, &purpose))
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

fn route(git: &Git, location: &RepositoryLocation, request: &DiffRequest, purpose: &Purpose) -> Route<String> {
    match request.kind {
        DiffKind::Worktree => try_small_working_patch(git, location, request, purpose),
        DiffKind::Commit => try_small_commit_patch(git, location, request, purpose),
        DiffKind::Index => try_staged_patch(git, location, request, purpose),
        DiffKind::Untracked => try_untracked_patch(git, location, request, purpose),
        DiffKind::Conflict => try_conflict_patch(git, location, request, purpose),
    }
}

/// The text `git diff` writes for `request` (the arguments of `patch_arguments`, the user's configuration kept), made
/// in-process.
pub(crate) fn try_export_patch(git: &Git, location: &RepositoryLocation, request: &DiffRequest) -> Route<String> {
    let purpose = Purpose::export(git);
    let text = with_retries(|| route(git, location, request, &purpose))?;
    let worktree = location.worktree_path.as_ref().or_stop("the repository has no working folder")?;
    let suppress = {
        let lease =
            git.engine().open(git, worktree, location).or_stop("the repository could not be opened for reading")?;
        lease
            .repository()
            .config()
            .map_err(|error| Stop::Failed(format!("the repository's configuration could not be read ({error})")))?
            .get_bool("diff.suppressblankempty")
            .unwrap_or(false)
    };
    Ok(if suppress { apply_suppress_blank_empty(&text) } else { text })
}

/// `diff.suppressBlankEmpty`: a context line that is only the context marker prints as an empty line.
fn apply_suppress_blank_empty(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        result.push_str(if line == " \n" { "\n" } else { line });
    }
    result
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
