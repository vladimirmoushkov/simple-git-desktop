//! In-process patches and diff sides (ports of `TryReadSmallWorkingPatch` in `GitRepository.Preview.cs` and
//! `TryReadSmallCommitPatch` in `GitRepository.CommitRead.cs`). libgit2 computes the hunks, `patchformat` makes the text
//! Git's. A route either answers or stops with a `Stop` that says why: the reason is the guard's own, so that what the
//! person reads is true of this file (a file that is busy or cannot be read is `Busy` or `Failed`, never "not supported").

use crate::Git;
use crate::errors::Decline;
use crate::ignored_submodules::{self, Ignore};
use crate::index::IndexFile;
use crate::index::index_stamp;
use crate::model::*;
use crate::native::*;
use crate::native_diff_drivers::{ContentRule, DiffDrivers};
use crate::native_write::path_rules::is_invalid_name;
use crate::object_id::{Format, zero_beside};
use crate::patchformat as format;
use crate::paths::full_path;
use crate::submodule_folder::{Stands, SubmoduleFolder};
use git2::{DiffOptions, Oid, Repository};
use std::path::{Path, PathBuf};

/// Why a read did not answer. Every guard names its own reason: the words reach the person that sees "Simple
/// Git Desktop can't read the patch of a file yet: ...", so they must be true for this file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Stop {
    /// Not reproduced exactly as Git does it.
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
    if held_by_another(error) {
        let name =
            path.file_name().map_or_else(|| path.display().to_string(), |name| name.to_string_lossy().into_owned());
        Stop::Busy(format!("{name} is in use by another program ({error})"))
    } else {
        Stop::Failed(format!("{} could not be read ({error})", path.display()))
    }
}

/// Whether another program holds the file, so that a retry can pass.
pub(crate) fn held_by_another(error: &std::io::Error) -> bool {
    matches!(error.raw_os_error(), Some(32) | Some(33)) && cfg!(windows)
        || matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::ResourceBusy)
}

/// How long a read waits for a file another program holds, between its tries. A real-time antivirus scan or an editor's
/// save holds a just-written file for a moment: measured on this machine (Windows Defender on, 400 files written and
/// opened at once), the longest hold was 113 ms and the 99th percentile 79 ms on a busy machine. The pauses grow, so
/// a short hold costs a short wait and a file that stays held answers `Busy` after one second in all.
pub(crate) const BUSY_PAUSES_MS: [u64; 5] = [40, 80, 160, 320, 400];

/// `route`, again after a growing pause while it answers `Busy` (at most five more times, one second in all).
pub(crate) fn with_retries<T>(mut route: impl FnMut() -> Route<T>) -> Route<T> {
    for pause in BUSY_PAUSES_MS {
        match route() {
            Err(Stop::Busy(_)) => std::thread::sleep(std::time::Duration::from_millis(pause)),
            other => return other,
        }
    }
    route()
}

/// Git's default `core.bigFileThreshold`: a side above it is printed as binary.
pub(crate) const DEFAULT_BIG_FILE_THRESHOLD: u64 = 512 * 1024 * 1024;

/// `core.bigFileThreshold`, when it is set.
pub(crate) fn big_file_threshold(config: &git2::Config) -> Result<Option<u64>, Decline> {
    if config.get_entry("core.bigfilethreshold").is_err() {
        return Ok(None);
    }
    let threshold = config.get_i64("core.bigfilethreshold").ok().and_then(|threshold| u64::try_from(threshold).ok());
    threshold.map(Some).ok_or_else(|| Decline::new("core.bigFileThreshold is not a number"))
}

const SYNTAX_SOURCE_LIMIT: u64 = 2 * 1024 * 1024;

/// Why the configuration changes what `git diff` prints in a way the in-process patch does not reproduce (None: it
/// does not). Settings that change one file's diff (`core.bigFileThreshold`) are checked against the file instead.
fn plain_config_problem(config: &git2::Config) -> Option<&'static str> {
    if config_has(config, "attr.tree") {
        // Attributes also come from this tree-ish in Git; libgit2 ignores the setting, so a conversion rule there is lost.
        Some("the configuration sets attr.tree")
    } else {
        None
    }
}

/// `core.abbrev`: the shortest abbreviation Git prints (the object ids are still lengthened until they are unique).
/// Ok(None): automatic. Err: a value Git would reject. An empty value and `no`, `false`, `off` are the whole id, and so is
/// a number beyond its length.
pub(crate) fn abbrev_setting(config: &git2::Config, ids: Format) -> Route<Option<usize>> {
    let Ok(entry) = config.get_entry("core.abbrev") else { return Ok(None) };
    let value = if entry.has_value() { std::str::from_utf8(entry.value_bytes()).ok() } else { None };
    match value {
        Some(value) if value.eq_ignore_ascii_case("auto") => Ok(None),
        Some(value) if ["", "no", "false", "off"].iter().any(|word| value.eq_ignore_ascii_case(word)) => {
            Ok(Some(ids.hex_len()))
        }
        Some(value) => match config.get_i32("core.abbrev") {
            Ok(length) if length >= 4 => Ok(Some((length as usize).min(ids.hex_len()))),
            _ => unsupported(format!(
                "core.abbrev has a value ({value}) that is not a number of at least 4, \"no\" or \"auto\""
            )),
        },
        None => unsupported("core.abbrev has no value or a value that is not text"),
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

fn diff_options(path: &str, config: &git2::Config) -> DiffOptions {
    let mut options = DiffOptions::new();
    // git2 0.22 refuses a path with a NUL byte, which no Git path has; the comparison reads two buffers, which no pathspec
    // narrows, so a refusal changes nothing.
    let _ = options.pathspec(path);
    options
        .disable_pathspec_match(true)
        .context_lines(3)
        .interhunk_lines(config.get_i32("diff.interhunkcontext").ok().filter(|lines| *lines > 0).unwrap_or(0) as u32)
        .include_typechange(true)
        .indent_heuristic(config.get_bool("diff.indentheuristic").unwrap_or(true));
    options
}

// ---------------------------------------------------------------------------------------------------------------
// The file-pair routes (no-Git migration, spec section 6 steps 2-4). Every route gathers the two sides of one file
// (blobs, or a working file converted as Git converts it on its way in), and `render_pair` prints them as Git does:
// the header (`patchformat::pair_header`), libgit2's hunks for the content (`Patch::from_buffers`) with Git's function
// context (`patchformat::patch_text`). Every guard that fails answers None, and a text the guards cannot vouch for is never
// returned (an empty answer would be a wrong diff, not "not handled"): `Some("")` only where Git itself prints nothing.

/// Whether Git takes a content as binary (gitattributes(5), an unspecified `diff`): a NUL byte in the first 8000 bytes.
pub(crate) fn git_treats_as_binary(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(8000)].contains(&0)
}

/// `request.path` joined to the checkout must come back as the same relative path (no `..`, no alias).
fn request_file(request: &DiffRequest) -> Option<PathBuf> {
    if is_invalid_name(request.path.as_bytes(), cfg!(windows)) {
        return None;
    }
    let directory = full_path(&request.directory);
    let path = full_path(directory.join(&request.path));
    let relative = path.strip_prefix(&directory).ok()?.to_string_lossy();
    // a backslash separates folders on Windows only; elsewhere it is a letter of the name
    let relative = if cfg!(windows) { relative.replace('\\', "/") } else { relative.into_owned() };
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
    // at least one side is there; the zero id of the other is of the same kind
    let absent = old.or(new).map(zero_beside).or_stop("a comparison without two sides has no object ids")?;
    let name = |id: Option<Oid>| {
        format::abbreviate(&location.common_directory, &abbreviation.1, id.unwrap_or(absent), abbreviation.0)
            .or_stop("a pack index of the repository could not be read to shorten the object ids")
    };
    Ok((name(old)?, name(new)?))
}

/// A pair with a side above the byte limit (only the first bytes of it are held): shown only as "Binary files differ",
/// when Git's own test (or the diff attribute) says so; a large text file is not shown in-process.
fn classify_large_sides(old: &[u8], new: &[u8], limit: u64, rule: ContentRule) -> Route<bool> {
    if rule == ContentRule::Binary {
        return Ok(true);
    }
    if git_treats_as_binary(old) || git_treats_as_binary(new) {
        if rule == ContentRule::Text {
            return unsupported("the file's diff attribute makes Git show content with a NUL byte as text");
        }
        return Ok(true);
    }
    unsupported(format!("a text file larger than {} KiB is not shown", limit / 1024))
}

/// What the two sides of a pair are, for the body of the header: text that the preview parser splits like Git's output,
/// or binary by Git's test, or too odd to vouch for (None).
fn classify_sides(old: &[u8], new: &[u8], limit: u64, rule: ContentRule) -> Route<bool> {
    if old.len() as u64 > limit || new.len() as u64 > limit {
        return unsupported(format!("a side is larger than {} KiB", limit / 1024));
    }
    // `-diff`, the `binary` macro and a driver with `binary` set: Git prints "Binary files differ" whatever the content.
    if rule == ContentRule::Binary {
        return Ok(true);
    }
    if git_treats_as_binary(old) || git_treats_as_binary(new) {
        // `diff` set (or a driver with `binary = false`) makes Git print binary-looking content as text.
        if rule == ContentRule::Text {
            return unsupported("the file's diff attribute makes Git show content with a NUL byte as text");
        }
        return Ok(true);
    }
    for side in [old, new] {
        if side.is_empty() {
            continue;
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
    /// The whole content, or only its first `PREFIX_BYTES` when `size` says the side is larger (`is_large`).
    bytes: Vec<u8>,
    size: u64,
}

/// What Git looks at to tell binary from text.
const PREFIX_BYTES: usize = 8000;

/// The most a large packed blob is read whole when the object store cannot stream it (only loose objects stream).
const LARGE_READ_CAP: u64 = 256 * 1024 * 1024;

impl Side {
    fn new(mode: u32, id: Oid, bytes: Vec<u8>) -> Side {
        let size = bytes.len() as u64;
        Side { mode, id, bytes, size }
    }

    /// A side above the byte limit: only its first bytes are held, enough to tell that it is binary.
    fn is_large(&self) -> bool {
        self.size > self.bytes.len() as u64
    }
}

/// A regular file, an executable file or a symbolic link. A submodule, a folder or anything else is not a side.
fn is_file_mode(mode: u32) -> bool {
    matches!(mode, 0o100644 | 0o100755 | 0o120000)
}

/// The content of the blob `id` for a side: all of it up to `limit` bytes, and above that its first bytes and its size
/// (the side is then "large": shown only where it is binary). The reason when it is not a blob or cannot be read.
fn blob_for(repo: &Repository, id: Oid, limit: u64, what: &str, shown: bool) -> Route<(Vec<u8>, u64)> {
    let failed = |error: git2::Error| Stop::Failed(format!("the object of {what} could not be read ({error})"));
    let odb = repo.odb().map_err(failed)?;
    let (size, kind) = odb.read_header(id).map_err(failed)?;
    if kind != git2::ObjectType::Blob {
        return unsupported(format!("{what} is not a file"));
    }
    let size = size as u64;
    if size <= limit && shown {
        let object = odb.read_unchecked(id).map_err(failed)?;
        if object.kind() != git2::ObjectType::Blob {
            return unsupported(format!("{what} is not a file"));
        }
        return Ok((object.data().to_vec(), size));
    }
    if size <= limit {
        let blob = repo.find_blob(id).map_err(failed)?;
        return Ok((blob.content().to_vec(), size));
    }
    // Large: the first bytes, streamed where the store can (a loose object), else the object is read once.
    let mut prefix = Vec::with_capacity(PREFIX_BYTES);
    let streamed = match odb.reader(id) {
        Ok((mut reader, _, _)) => {
            use std::io::Read;
            (&mut reader).take(PREFIX_BYTES as u64).read_to_end(&mut prefix).is_ok()
        }
        Err(_) => false,
    };
    if !streamed {
        if size > LARGE_READ_CAP {
            return unsupported(format!("{what} is larger than {} MiB and in a pack", LARGE_READ_CAP / (1024 * 1024)));
        }
        let object = odb.read(id).map_err(failed)?;
        prefix = object.data()[..PREFIX_BYTES.min(object.data().len())].to_vec();
    }
    Ok((prefix, size))
}

/// From this size on, the old side of a working file's comparison is read on a thread of its own, beside the file.
const BESIDE_FROM: usize = 4 * 1024 * 1024;

fn is_read_beside(repo: &Repository, id: Oid) -> bool {
    // (what cannot be asked is the reading's to report)
    repo.odb().and_then(|odb| odb.read_header(id)).is_ok_and(|(size, _)| size >= BESIDE_FROM)
}

/// The old side `id` of a file, read on a thread of its own with its own handle (a repository is not shared between
/// threads), while `new_side` is made on this one. Both have ended when this returns. The caller reports the old side's
/// error first, as when one is read after the other.
fn both_sides(
    git_directory: &Path,
    (id, mode): (Oid, u32),
    limit: u64,
    path: &str,
    shown: bool,
    new_side: impl FnOnce() -> Route<Option<Side>>,
) -> (Route<Side>, Route<Option<Side>>) {
    std::thread::scope(|scope| {
        let old = scope.spawn(move || {
            let repo = Repository::open(git_directory)
                .map_err(|error| Stop::Failed(format!("the object of {path} could not be read ({error})")))?;
            let (bytes, size) = blob_for(&repo, id, limit, path, shown)?;
            Ok(Side { mode, id, bytes, size })
        });
        let new = new_side();
        (old.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)), new)
    })
}

/// libgit2's "no such path" answer of a tree lookup: the path is not in the tree. Any other error (a tree object that
/// is missing or damaged) is not "absent".
fn is_absent_path(error: &git2::Error) -> bool {
    error.code() == git2::ErrorCode::NotFound && error.class() == git2::ErrorClass::Tree
}

/// A submodule's pointer as Git compares it: the text `Subproject commit <id>` with the mode 160000.
fn gitlink_side(id: Oid) -> Side {
    Side::new(0o160000, id, format!("Subproject commit {id}\n").into_bytes())
}

/// What kind of thing a mode is, for "the same kind on both sides" (a file, a link, a submodule).
fn kind_of_mode(mode: u32) -> u32 {
    mode & 0o170000
}

const LINK: u32 = 0o120000;

const TO_A_SUBMODULE: &str = "the path changed between a file, a link and a submodule";

/// The tree entry at `path` as a side. Ok(None): no entry.
/// `gitlinks`: a submodule's pointer is a side too (its text is `Subproject commit <id>`).
fn tree_side(
    repo: &Repository,
    tree: Option<&git2::Tree>,
    path: &str,
    limit: u64,
    gitlinks: bool,
    shown: bool,
) -> Route<Option<Side>> {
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
        if !gitlinks {
            return unsupported(format!("{path} is a submodule"));
        }
        return Ok(Some(gitlink_side(entry.id())));
    }
    if !is_file_mode(mode) || entry.kind() != Some(git2::ObjectType::Blob) {
        return unsupported(format!("{path} is a folder or has a mode other than a file or a link"));
    }
    let (bytes, size) = blob_for(repo, entry.id(), limit, path, shown)?;
    Ok(Some(Side { mode, id: entry.id(), bytes, size }))
}

/// Whether a file, a link or a submodule stands at `path`. A folder does not count: `a` can become `a/b`, and the other way
/// round.
fn has_file(tree: Option<&git2::Tree>, path: &str) -> Route<bool> {
    let Some(tree) = tree else { return Ok(false) };
    match tree.get_path(Path::new(path)) {
        Ok(entry) => Ok(entry.kind() != Some(git2::ObjectType::Tree)),
        Err(error) if is_absent_path(&error) => Ok(false),
        Err(error) => Err(Stop::Failed(format!("the tree entry of {path} could not be read ({error})"))),
    }
}

/// The index entry as a side (the stage-0 entry only). Ok(None): no entry.
fn index_side(
    repo: &Repository,
    index: &IndexFile,
    path: &str,
    limit: u64,
    gitlinks: bool,
    shown: bool,
) -> Route<Option<Side>> {
    if has_unmerged_entry(index, path) {
        return unsupported("the file has a merge conflict that is not resolved");
    }
    let Some(entry) = index.find(path) else { return Ok(None) };
    if entry.intent_to_add {
        return unsupported("the file is marked intent-to-add");
    }
    if entry.mode & 0o170000 == 0o160000 {
        if !gitlinks {
            return unsupported(format!("{path} is a submodule"));
        }
        let id = index.oid(entry).map_err(|error| Stop::Failed(format!("the index holds a bad id ({error})")))?;
        return Ok(Some(gitlink_side(id)));
    }
    if !is_file_mode(entry.mode) {
        return unsupported(format!("{path} has a mode other than a file or a link"));
    }
    let id = index.oid(entry).map_err(|error| Stop::Failed(format!("the index holds a bad id ({error})")))?;
    let (bytes, size) = blob_for(repo, id, limit, path, shown)?;
    Ok(Some(Side { mode: entry.mode, id, bytes, size }))
}

/// The two sides printed as `git diff` prints them (the request's `full_context` and `ignore_whitespace` honoured). A path
/// that was a file and is a link or a submodule now, or the like, is printed in two parts: what was there is deleted, and
/// what is there is new (`tests/native_link_comparison.rs`).
/// `Some("")` when Git prints nothing: the sides are the same object and mode, or they differ only in white space
/// that `ignore_whitespace` skips. Unsupported for a pair this does not reproduce. `rename`: the old path and
/// similarity percentage of a pair Git detected as a rename.
fn render_pair(
    location: &RepositoryLocation,
    prepared: &Prepared<'_>,
    request: &DiffRequest,
    path: &str,
    origin: Option<format::Origin>,
    old: Option<&Side>,
    new: Option<&Side>,
) -> Route<Vec<u8>> {
    let limit = prepared.limit;
    if old.is_none() && new.is_none() {
        return unsupported("neither side of the file exists");
    }
    if let (Some(from), Some(to)) = (old, new)
        && kind_of_mode(from.mode) != kind_of_mode(to.mode)
    {
        let deleted = render_pair(location, prepared, request, path, None, Some(from), None)?;
        let created = render_pair(location, prepared, request, path, None, None, Some(to))?;
        return Ok([deleted, created].concat());
    }
    let is_pointer = |side: Option<&Side>| side.is_some_and(|side| side.mode == 0o160000);
    if request.kind != DiffKind::Worktree && (is_pointer(old) || is_pointer(new)) {
        // (what Git cannot read stops it; a change that `ignore = all` hides is shown, as its row in the lists of the
        // working folder and of a stash is)
        prepared.submodule_rule(location, path)?;
    }
    if origin.is_none()
        && let (Some(old), Some(new)) = (old, new)
        && old.id == new.id
        && old.mode == new.mode
        && old.bytes == new.bytes
    {
        // (a submodule with changes inside has other bytes, `-dirty`, at the same commit)
        return Ok(Vec::new());
    }
    let empty: &[u8] = &[];
    let old_bytes = old.map_or(empty, |side| side.bytes.as_slice());
    let new_bytes = new.map_or(empty, |side| side.bytes.as_slice());
    let threshold = prepared.big_file_threshold.unwrap_or(DEFAULT_BIG_FILE_THRESHOLD);
    let over_threshold = old.is_some_and(|side| side.size > threshold) || new.is_some_and(|side| side.size > threshold);
    // Git applies the `diff` attribute to regular files only: a link and a submodule go by the driver `default`.
    let regular = |side: &Side| matches!(side.mode, 0o100644 | 0o100755);
    let attributes_apply = old.is_none_or(regular) && new.is_none_or(regular);
    let attribute = if attributes_apply { prepared.diff_attribute(path)? } else { attributes::Setting::Unspecified };
    let drivers = prepared.drivers()?;
    let (rule, function_driver) = (drivers.rule(&attribute)?, drivers.function_driver(&attribute));
    if let Some(format::Origin { path: from, .. }) = origin
        && attributes_apply
    {
        // Git decides per side by its own path: two names with different settings are not reproduced.
        let old = prepared.diff_attribute(from)?;
        if drivers.rule(&old)? != rule || drivers.function_driver(&old) != function_driver {
            return unsupported("the old and the new name have different diff attributes");
        }
    }
    if prepared.export && prepared.abbreviation_uncertain {
        return unsupported(
            "the repository has a multi-pack index, and the length of the object ids Git prints depends on how many packs it has opened",
        );
    }
    if let Some(driver) = &function_driver
        && prepared.export
    {
        return unsupported(format!(
            "the diff driver {driver:?} chooses the text after @@ in the hunk headers, and an export must be Git's own text"
        ));
    }
    let large = old.is_some_and(Side::is_large) || new.is_some_and(Side::is_large);
    let binary = if over_threshold {
        // Git prints a pair with a side above core.bigFileThreshold as binary, unless the `diff` attribute says text
        if rule == ContentRule::Text {
            return unsupported(
                "a side is larger than core.bigFileThreshold and the diff attribute makes Git show it as text",
            );
        }
        true
    } else if large {
        classify_large_sides(old_bytes, new_bytes, limit, rule)?
    } else {
        classify_sides(old_bytes, new_bytes, limit, rule)?
    };
    let same_object = matches!((old, new), (Some(old), Some(new)) if old.id == new.id);
    let (old_name, new_name) =
        pair_abbreviations(location, &prepared.abbreviation, old.map(|s| s.id), new.map(|s| s.id))?;
    let pair = |body| format::PairHeader {
        path,
        origin,
        old_mode: old.map(|side| side.mode),
        new_mode: new.map(|side| side.mode),
        old_abbreviation: &old_name,
        new_abbreviation: &new_name,
        same_object,
        body,
    };
    if (same_object && old_bytes == new_bytes) || (old_bytes.is_empty() && new_bytes.is_empty()) {
        return Ok(format::pair_header(&pair(format::Body::Nothing)).into_bytes());
    }
    if binary {
        return Ok(format::pair_header(&pair(format::Body::Binary)).into_bytes());
    }
    let mut options = request_diff_options(request, &prepared.config);
    let hunk_path = Some(Path::new(path));
    // (libgit2 would hash both contents to name them in its header, which is not used; libgit2-sys patch 141)
    options.skip_buffer_ids(true);
    let patch = git2::Patch::from_buffers(old_bytes, hunk_path, new_bytes, hunk_path, Some(&mut options))
        .map_err(|error| Stop::Unsupported(format!("libgit2 could not compare the two sides ({error})")))?;
    if patch.num_hunks() == 0 {
        // Different objects without a hunk: a change in white space that `ignore_whitespace` skips. Git prints nothing
        // for it when the modes are the same; with a mode change it prints that, which is not reproduced.
        return match (old, new) {
            (Some(old), Some(new)) if request.ignore_whitespace && old.mode == new.mode && origin.is_none() => {
                Ok(Vec::new())
            }
            _ => unsupported(
                "the two sides differ only in white space that the comparison ignores, together with a mode change or a rename",
            ),
        };
    }
    format::patch_text(&patch, &format::pair_header(&pair(format::Body::Hunks)), old_bytes)
        .map_err(|error| Stop::Unsupported(format!("libgit2 could not give the lines of the patch ({error})")))?
        .or_stop("libgit2's hunks have a shape the patch text cannot be built from")
}

/// A request that names another old path: Git's rename detection (`-M`) pairs the deleted old path with the created new
/// one when they are alike enough (50 %, `native_similarity`), and otherwise prints the two as a deletion and an
/// addition, in path order. `old`/`new` are the sides at the old and new path; `others_absent`: the other side holds
/// nothing at the other path (an overwrite is not a rename). `copied`: the old file is still there, and the new one is
/// shown as its copy, or as an added file when the two are not alike enough.
fn render_rename(
    location: &RepositoryLocation,
    prepared: &Prepared<'_>,
    request: &DiffRequest,
    old_path: &str,
    sides: (&Side, &Side),
    others_absent: bool,
    copied: bool,
) -> Route<Vec<u8>> {
    let (old, new) = sides;
    if !others_absent {
        return unsupported(
            "the old name is still there, or the new name was there before: a copy or an overwrite, not a rename",
        );
    }
    if request_file_path(old_path).is_none() {
        return unsupported("the old name is not a path inside the checkout");
    }
    let regular = |side: &Side| matches!(side.mode, 0o100644 | 0o100755);
    // (a link is never the new name of a file, whatever its text)
    let same_kind = kind_of_mode(old.mode) == kind_of_mode(new.mode);
    if same_kind && old.id != new.id && (old.is_large() || new.is_large()) {
        return unsupported("a renamed file whose content is larger than the size limit is not compared");
    }
    let score = if !same_kind {
        0
    } else if old.id == new.id {
        similarity::MAX_SCORE
    } else if regular(old) && regular(new) && !old.bytes.is_empty() && !new.bytes.is_empty() {
        // Each side goes by the attributes of its own name.
        let refusal = std::cell::RefCell::new(None);
        let rule = |path: &str| {
            let told = prepared.diff_attribute(path).and_then(|attribute| prepared.drivers()?.rule(&attribute));
            told.unwrap_or_else(|reason| {
                *refusal.borrow_mut() = Some(reason);
                ContentRule::Look
            })
        };
        let score = similarity::score(
            similarity::Content { bytes: &old.bytes, rule: &|| rule(old_path) },
            similarity::Content { bytes: &new.bytes, rule: &|| rule(&request.path) },
        );
        if let Some(reason) = refusal.into_inner() {
            return Err(reason.into());
        }
        score
    } else {
        0
    };
    // Empty files and links are only ever renamed by identity (Git pairs two empty files: `diff.renames` keeps
    // `--rename-empty` on).
    if score >= similarity::MINIMUM_SCORE {
        let percent = similarity::percent(score);
        return render_pair(
            location,
            prepared,
            request,
            &request.path,
            Some(format::Origin { path: old_path, percent, copied }),
            Some(old),
            Some(new),
        );
    }
    let created = render_pair(location, prepared, request, &request.path, None, None, Some(new))?;
    if copied {
        return Ok(created);
    }
    let deleted = render_pair(location, prepared, request, old_path, None, Some(old), None)?;
    let (first, second) =
        if old_path.as_bytes() < request.path.as_bytes() { (deleted, created) } else { (created, deleted) };
    Ok([first, second].concat())
}

/// `path` is a plain relative path inside the checkout (no `..`, no alias), as a request's path must be.
fn request_file_path(path: &str) -> Option<()> {
    let plain = !(cfg!(windows) && path.contains('\\')) && !is_invalid_name(path.as_bytes(), cfg!(windows));
    plain.then_some(())
}

/// What every file-pair route needs: the parsed index, the leased handle, the configuration and the guards that are the
/// same for all of them.
struct Prepared<'a> {
    git: &'a Git,
    lease: Lease<'a>,
    config: git2::Config,
    drivers: std::cell::OnceCell<DiffDrivers>,
    ids: Format,
    abbreviation: (usize, std::sync::Arc<Vec<PathBuf>>),
    index: std::sync::Arc<IndexFile>,
    limit: u64,
    worktree: &'a Path,
    lfs: &'a crate::native_lfs::LfsCache,
    file: PathBuf,
    index_path: PathBuf,
    index_before: Option<crate::index::IndexStamp>,
    export: bool,
    /// [`Purpose::shown`].
    shown: bool,
    /// `core.bigFileThreshold`: Git prints a side larger than this as binary.
    big_file_threshold: Option<u64>,
    /// The attributes of the request's checkout (its working folder, its index, the common folder's `info/attributes`).
    attributes: attributes::Attributes,
    /// Counting the objects of a multi-pack index can shorten the abbreviations Git prints by a digit, and Git's own
    /// count depends on which packs it has opened: an export (Git's own text) cannot be vouched for.
    abbreviation_uncertain: bool,
}

/// The index's copy of an attribute file.
struct IndexAccess<'a> {
    index: &'a IndexFile,
    repo: &'a Repository,
}

impl attributes::IndexBlobs for IndexAccess<'_> {
    fn attribute_blob(&self, path: &str) -> Result<attributes::IndexBlob, Decline> {
        let entries = &self.index.entries;
        let start = entries.partition_point(|entry| entry.path.as_bytes() < path.as_bytes());
        let mut chosen = None;
        for entry in entries[start..].iter().take_while(|entry| entry.path == path) {
            if entry.stage == 0 {
                chosen = Some(entry);
                break;
            }
            if entry.stage == 2 {
                chosen = Some(entry);
            }
        }
        let Some(entry) = chosen else { return Ok(attributes::IndexBlob::Absent) };
        if entry.mode & 0o170000 != 0o100000 {
            return Ok(attributes::IndexBlob::Other);
        }
        let id = self.index.oid(entry).map_err(|_| Decline::new(format!("the index holds a bad id for {path}")))?;
        let blob = blob_within(self.repo, id, SMALL_WORKING_FILE_LIMIT)
            .ok_or_else(|| Decline::new(format!("the index's {path} could not be read or is large")))?;
        Ok(attributes::IndexBlob::Regular(blob.content().to_vec()))
    }
}

impl Prepared<'_> {
    fn repo(&self) -> &Repository {
        self.lease.repository()
    }

    /// How much of the submodule at `path` Git looks at.
    fn submodule_rule(&self, location: &RepositoryLocation, path: &str) -> Route<Option<Ignore>> {
        let config = ignored_submodules::settings_of(self.git, location, self.repo())
            .or_stop("the configuration could not be read")?;
        ignored_submodules::rule_of(self.git, location, &config, path).map_err(Stop::Failed)
    }

    /// The index's copy of an attribute file, for the attributes read.
    fn index_access(&self) -> IndexAccess<'_> {
        IndexAccess { index: &self.index, repo: self.repo() }
    }

    /// The `diff` attribute of `path` (a regular file: it does not count for a link or a submodule).
    fn diff_attribute(&self, path: &str) -> Result<attributes::Setting, Decline> {
        Ok(self.attributes.resolve(path, &self.index_access())?.get("diff"))
    }

    /// The diff drivers of the configuration, read once for a request.
    fn drivers(&self) -> Result<&DiffDrivers, Decline> {
        if let Some(read) = self.drivers.get() {
            return Ok(read);
        }
        let read = DiffDrivers::of(&self.config)?;
        Ok(self.drivers.get_or_init(|| read))
    }

    /// The conversion Git applies to `path` on its way in (`native_convert`).
    fn conversion(&self, path: &str) -> Route<convert::Inward> {
        Ok(convert::action_for(&self.attributes, &self.index_access(), &self.config, path)?)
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
    fn convert(&self, path: &str, lines: Option<convert::LineEnds>, bytes: Vec<u8>) -> Route<Vec<u8>> {
        // `core.safecrlf=true` makes `git add` die where a round trip would change the file, but `git diff` only warns
        // (on stderr) and prints the patch: the value does not matter here unless Git would reject it.
        if lines.is_some() && convert::safecrlf(&self.config).is_none() {
            return unsupported("core.safecrlf has a value Git would reject");
        }
        convert::to_git(lines, bytes, || convert::copy_has_crlf(&self.index, self.repo(), path, self.limit))
            .or_stop("the index's copy of the file could not be read to see whether it has carriage returns")
    }
}

impl Prepared<'_> {
    /// The side a working file makes (None: the file is gone). `mode_of` gives the Git mode for the executable bit.
    /// A file above the byte limit is a side only when Git stores it unchanged and it is binary: the stream is hashed,
    /// never held (the conversions that rewrite content are not run on a file this large).
    fn working_side(&self, path: &str, working: Working, mode_of: impl Fn(bool) -> u32) -> Route<Option<Side>> {
        match working {
            Working::Missing => Ok(None),
            // (no rule for line ends, no filter: those are for files)
            Working::Link(goal) => Ok(Some(Side::new(LINK, hash_blob(self.ids, &goal)?, goal))),
            Working::File { bytes, executable } => {
                let convert::Inward { lfs, lines } = self.conversion(path)?;
                let bytes = if lfs { crate::lfs::pointer::clean(bytes) } else { bytes };
                let bytes = self.convert(path, lines, bytes)?;
                Ok(Some(Side::new(mode_of(executable), hash_blob(self.ids, &bytes)?, bytes)))
            }
            Working::Large { prefix, size, modified, executable } => {
                let convert::Inward { lfs, lines } = self.conversion(path)?;
                if lfs {
                    let digest = self.lfs.digest(&crate::native_lfs::key(self.worktree, path), &self.file, &|| false);
                    let Some((oid, hashed)) = digest else {
                        return Err(Stop::Failed("the working file could not be read".to_string()));
                    };
                    let after = self.file.symlink_metadata().map_err(|error| io_stop(&self.file, &error))?;
                    if hashed != size || after.len() != size || after.modified().ok() != modified {
                        return busy(format!("{} changed while it was read", self.file.display()));
                    }
                    let bytes = self.convert(path, lines, crate::lfs::pointer::text(&oid, size).into_bytes())?;
                    return Ok(Some(Side::new(mode_of(executable), hash_blob(self.ids, &bytes)?, bytes)));
                }
                // Git leaves the bytes alone for `-text`, and for `text=auto` (and `core.autocrlf`) on content with a NUL.
                let verbatim = lines.is_none_or(|lines| lines.only_text && git_treats_as_binary(&prefix));
                if !verbatim {
                    return unsupported(format!(
                        "the working file is larger than {} KiB and Git would convert it on the way in",
                        self.limit / 1024
                    ));
                }
                let id = self
                    .ids
                    .hash_file(git2::ObjectType::Blob, &self.file)
                    .map_err(|error| Stop::Failed(format!("the working file could not be hashed ({error})")))?;
                let after = self.file.symlink_metadata().map_err(|error| io_stop(&self.file, &error))?;
                if after.len() != size || after.modified().ok() != modified {
                    return busy(format!("{} changed while it was read", self.file.display()));
                }
                Ok(Some(Side { mode: mode_of(executable), id, bytes: prefix, size }))
            }
        }
    }
}

/// Why the objects of a repository handle cannot be read as Git reads them: grafts, replacement refs, or a handle on another folder than the one the request is about. None: they can.
fn objects_problem(repo: &Repository, location: &RepositoryLocation) -> Option<String> {
    let at_git_directory = same_path(repo.path(), &location.git_directory) && repo.is_bare() == location.is_bare;
    let at_common = same_path(repo.path(), &location.common_directory)
        && !same_path(&location.common_directory, &location.git_directory);
    if !(at_git_directory || at_common) {
        return Some("the repository was opened at another folder than the one the request is about".into());
    }
    if location.common_directory.join("info").join("grafts").exists() {
        return Some("the repository has a grafts file".into());
    }
    crate::ref_store::why_replaced(repo, "the repository has replacement refs")
}

/// The folder a request is about: the checkout, and for a request that reads only objects also a repository without one.
fn top_folder(location: &RepositoryLocation, objects_only: bool) -> Option<&PathBuf> {
    location.worktree_path.as_ref().or(objects_only.then_some(&location.git_directory))
}

/// The request's checkout, and its handle, configuration, index and abbreviation inputs, when every guard that all the
/// file-pair routes share holds.
fn prepare<'a>(
    git: &'a Git,
    location: &'a RepositoryLocation,
    request: &DiffRequest,
    purpose: &Purpose,
    objects_only: bool,
) -> Route<Prepared<'a>> {
    let worktree = top_folder(location, objects_only).or_stop("the repository has no working folder")?;
    let is_checkout = location.worktree_path.is_some();
    if !same_path(&request.directory, worktree) {
        return unsupported("the file is in another checkout than the one that was opened");
    }
    let attribute_locations = git.standard_attribute_locations()?;
    let file = request_file(request).or_stop("the file's name is not a path inside the checkout")?;
    let index_path = location.git_directory.join("index");
    let index_before = index_stamp(&index_path);
    let ids = git.format_at(&location.git_directory).or_stop("the format of the object ids could not be read")?;
    // A repository that never staged anything has no index file: that is an empty index, not an unknown one.
    // (Without a working folder an index says nothing about a commit.)
    let index = match std::fs::metadata(&index_path) {
        _ if !is_checkout => std::sync::Arc::new(IndexFile::empty(ids)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => std::sync::Arc::new(IndexFile::empty(ids)),
        Err(error) => return Err(io_stop(&index_path, &error)),
        Ok(_) => match git.engine().indexes.read(&index_path, ids) {
            Some(index) => index,
            // A changed stamp: another program was writing it. Otherwise it is in a form that is not read.
            None if index_stamp(&index_path) != index_before => {
                return busy("the index changed while it was read");
            }
            None => return unsupported("the index is in a form Simple Git Desktop does not read"),
        },
    };
    if index.has_extension("link") {
        return unsupported(crate::native_write::SPLIT_INDEX);
    }
    // A commit comparison reads objects only: it opens where commit reads do (a linked worktree's handle lacks the
    // repository configuration). The others read the checkout.
    let lease = git
        .engine()
        .open(git, &if objects_only { object_directory(location) } else { worktree.clone() }, location)
        .or_stop("the repository could not be opened for reading")?;
    let repo = lease.repository();
    // A sparse index holds the folders outside the sparse checkout as single entries: the ones that contain the
    // file in question are expanded (as Git does before it answers about a path in them).
    let paths: Vec<&str> = std::iter::once(request.path.as_str()).chain(request.old_path.as_deref()).collect();
    let index = crate::index::expand_sparse_dirs(repo, &index, &paths)
        .or_stop("a folder of the sparse index could not be expanded")?;
    let config = repo
        .config()
        .map_err(|error| Stop::Failed(format!("the repository's configuration could not be read ({error})")))?;
    if objects_only {
        if let Some(problem) = objects_problem(repo, location) {
            return unsupported(problem);
        }
    } else if !(repo.workdir().is_some_and(|w| same_path(w, worktree))
        && same_path(repo.path(), &location.git_directory))
    {
        return unsupported("the repository was opened at another folder than the one the request is about");
    } else if let Some(problem) = crate::ref_store::why_replaced(repo, "the repository has replacement refs") {
        // (the staged file, or HEAD's, can be the replaced one)
        return unsupported(problem);
    }
    if let Some(problem) = plain_config_problem(&config) {
        return unsupported(problem);
    }
    let (abbreviation, doubling) = git.engine().abbreviations.cached_with_doubling(&location.common_directory, ids);
    let mut abbreviation = abbreviation?;
    if let Some(length) = abbrev_setting(&config, ids)? {
        abbreviation.0 = length;
    }
    let big_file_threshold = big_file_threshold(&config)?;
    // `git diff`, `git diff --cached` and `git diff HEAD` load the index, and read a `.gitattributes` from it when the
    // working folder has none; the comparison of two trees and a file outside the index may not.
    let fallback = match request.kind {
        DiffKind::Worktree | DiffKind::Index | DiffKind::Conflict => attributes::IndexFallback::Use,
        DiffKind::Commit | DiffKind::Untracked => attributes::IndexFallback::DeclineWhenNeeded,
    };
    let sources = attributes::Sources::new(
        &config,
        attribute_locations.system,
        attribute_locations.xdg,
        Some(location.common_directory.join("info").join("attributes")),
        worktree.clone(),
        fallback,
    )?;
    let order = if is_checkout { sources.order } else { attributes::ReadOrder::Nowhere };
    let attributes = attributes::Attributes::new(sources.with_order(order));
    let abbreviation_uncertain = doubling && abbrev_setting(&config, ids)?.is_none();
    // A large text file is read and compared here, too, up to the size from which Git itself prints a file as binary
    // (`core.bigFileThreshold`, 512 MiB by default).
    let limit = big_file_threshold.unwrap_or(DEFAULT_BIG_FILE_THRESHOLD);
    Ok(Prepared {
        git,
        lease,
        config,
        ids,
        abbreviation,
        index,
        limit,
        worktree,
        lfs: &git.engine().lfs,
        file,
        index_path,
        index_before,
        export: purpose.export,
        shown: purpose.shown,
        drivers: std::cell::OnceCell::new(),
        big_file_threshold,
        attributes,
        abbreviation_uncertain,
    })
}

/// The working file of a request: missing (a deletion), a symbolic link with the text it has in the repository, a regular
/// file within the limit with its executable bit, or a regular file above it (its first bytes, its size and modification
/// time: `Prepared::working_side` hashes it).
enum Working {
    Missing,
    Link(Vec<u8>),
    File { bytes: Vec<u8>, executable: bool },
    Large { prefix: Vec<u8>, size: u64, modified: Option<std::time::SystemTime>, executable: bool },
}

/// The working file of `request` as Git reads it: a file below a symbolic link is not read through it
/// (`git diff` shows such a tracked file as deleted), so it is missing here too.
fn read_working_of(prepared: &Prepared<'_>, request: &DiffRequest) -> Route<Working> {
    if crate::native_write::leading_link::leading_link(&request.directory, &request.path).is_some() {
        return Ok(Working::Missing);
    }
    // (the content of a Git LFS file is hashed, not shown: only text short enough for a pointer is read)
    let lfs = matches!(prepared.conversion(&request.path), Ok(convert::Inward { lfs: true, .. }));
    read_working(&prepared.file, if lfs { crate::lfs::pointer::LIMIT as u64 - 1 } else { prepared.limit })
}

fn read_working(file: &Path, limit: u64) -> Route<Working> {
    let metadata = match std::fs::symlink_metadata(file) {
        Ok(metadata) => metadata,
        Err(error) if crate::not_there::is_absent(&error) => return Ok(Working::Missing),
        Err(error) => return Err(io_stop(file, &error)),
    };
    if crate::native_write::leading_link::is_folder(file, &metadata) {
        // Git does not look for the file in there: it is deleted, unless the folder is a repository
        return match crate::other_repository::is_at(file) {
            true => unsupported(TO_A_SUBMODULE),
            false => Ok(Working::Missing),
        };
    }
    if crate::links::is_link(&metadata) {
        return goal_of(file);
    }
    if !metadata.is_file() {
        return unsupported("the working file is a pipe, a socket or a device");
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x1000 != 0 {
            // FILE_ATTRIBUTE_OFFLINE
            return unsupported("the working file is offline (a cloud file that is not downloaded)");
        }
    }
    #[cfg(not(windows))]
    let executable = {
        use std::os::unix::fs::PermissionsExt;
        owner_executable(metadata.permissions().mode())
    };
    #[cfg(windows)]
    let executable = false;
    let large = metadata.len() > limit;
    let want = if large { PREFIX_BYTES as u64 } else { limit.saturating_add(1) };
    let bytes = {
        use std::io::Read;
        let opened = crate::plain_file::open(file).map_err(|error| io_stop(file, &error))?;
        let mut bytes = Vec::new();
        opened.take(want).read_to_end(&mut bytes).map_err(|error| io_stop(file, &error))?;
        bytes
    };
    let after = file.symlink_metadata().map_err(|error| io_stop(file, &error))?;
    let read_all = !large && bytes.len() as u64 == metadata.len();
    if !(large || read_all)
        || (large && (bytes.len() as u64) < want.min(metadata.len()))
        || after.len() != metadata.len()
        || after.modified().ok() != metadata.modified().ok()
    {
        return busy(format!("{} changed while it was read", file.display()));
    }
    if large {
        return Ok(Working::Large {
            prefix: bytes,
            size: metadata.len(),
            modified: metadata.modified().ok(),
            executable,
        });
    }
    Ok(Working::File { bytes, executable })
}

/// The text of the link `file`: where it leads to. That place is not looked at, neither whether something is there nor what:
/// it can be a pipe, a file of any size or a folder on a server that does not answer.
fn goal_of(file: &Path) -> Route<Working> {
    use std::io::ErrorKind::{InvalidInput, NotFound};
    match std::fs::read_link(file) {
        Ok(goal) => Ok(Working::Link(crate::native_write::worktree_guard::link_bytes(&goal))),
        Err(error) if matches!(error.kind(), InvalidInput | NotFound) => {
            busy(format!("{} changed while it was read", file.display()))
        }
        Err(error) => Err(io_stop(file, &error)),
    }
}

/// Git looks at the owner's execute bit only (`a_mode_is_taken_as_git_takes_it`): a file that only its group or others
/// can execute is 100644.
#[cfg(any(unix, test))]
fn owner_executable(mode: u32) -> bool {
    mode & 0o100 != 0
}

/// The mode Git gives a working file that has an index entry (`a_mode_is_taken_as_git_takes_it`):
/// the file system's with
/// `core.filemode`, else the entry's own. On Windows Git has no execute bit to read, so a regular file is 100644
/// whatever `core.filemode` says. With `core.symlinks=false` (usual there) a link is a plain file that holds its goal.
fn working_mode(config: &git2::Config, entry_mode: Option<u32>, executable: bool) -> u32 {
    if entry_mode.is_some_and(|mode| kind_of_mode(mode) == LINK) && config_bool(config, "core.symlinks") == Some(false)
    {
        return LINK;
    }
    let trust = config.get_bool("core.filemode").unwrap_or(!cfg!(windows));
    if trust {
        return if executable { 0o100755 } else { 0o100644 };
    }
    entry_mode.filter(|mode| matches!(mode, 0o100644 | 0o100755)).unwrap_or(0o100644)
}

fn hash_blob(ids: Format, bytes: &[u8]) -> Route<Oid> {
    ids.hash(git2::ObjectType::Blob, bytes)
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
) -> Route<Vec<u8>> {
    if request.kind != DiffKind::Worktree {
        return unsupported("this is not a request for the unstaged changes of a file");
    }
    if is_rename_pair(request) {
        return unsupported(RENAMED_WORKING_FILE);
    }
    let prepared = prepare(git, location, request, purpose, false)?;
    let repo = prepared.repo();
    let entry = prepared.index.find(&request.path).or_stop("the file is not in the index")?;
    // (Git takes the bit off a file outside the sparse checkout that is there)
    let left_out = entry.skip_worktree && !crate::native_write::sparse::is_present(repo, &request.path);
    if entry.assume_valid || left_out {
        return unsupported("the file is marked assume-unchanged or skip-worktree");
    }
    if entry.intent_to_add {
        return unsupported("the file is marked intent-to-add");
    }
    if kind_of_mode(entry.mode) == 0o160000 {
        return pointer_patch(git, location, &prepared, request);
    }
    let entry_mode = entry.mode;
    let id = prepared.index.oid(entry).map_err(|error| Stop::Failed(format!("the index holds a bad id ({error})")))?;
    let new_side = || {
        let working = read_working_of(&prepared, request)?;
        prepared.working_side(&request.path, working, |executable| {
            working_mode(&prepared.config, Some(entry_mode), executable)
        })
    };
    let beside = is_file_mode(entry_mode) && !has_unmerged_entry(&prepared.index, &request.path);
    let (old, new) = if beside && is_read_beside(repo, id) {
        both_sides(repo.path(), (id, entry_mode), prepared.limit, &request.path, prepared.shown, new_side)
    } else {
        let old = index_side(repo, &prepared.index, &request.path, prepared.limit, false, prepared.shown)?
            .or_stop("the file is not in the index")?;
        (Ok(old), new_side())
    };
    let (old, new) = (old?, new?);
    prepared.index_unchanged()?;
    render_pair(location, &prepared, request, &request.path, None, Some(&old), new.as_ref())
}

/// The unstaged change of a submodule: the commit the index records against the one that is checked out, with Git's
/// `-dirty` when a tracked file inside changed; an `ignore` setting says whether that counts, and untracked files too.
/// A folder that is no repository, or one without a commit, is no change.
fn pointer_patch(
    git: &Git,
    location: &RepositoryLocation,
    prepared: &Prepared<'_>,
    request: &DiffRequest,
) -> Route<Vec<u8>> {
    let old = index_side(prepared.repo(), &prepared.index, &request.path, prepared.limit, true, prepared.shown)?
        .or_stop("the file is not in the index")?;
    let rule = prepared.submodule_rule(location, &request.path)?;
    let folder = request.directory.join(&request.path);
    // (Git shows one behind a link as deleted)
    let is_behind_a_link =
        SubmoduleFolder::look(&request.directory, &request.path).is_ok_and(|stands| stands == Stands::BehindALink);
    let there = match folder.symlink_metadata() {
        Ok(_) if is_behind_a_link => false,
        Ok(found) if found.is_dir() => true,
        Ok(_) => return unsupported(TO_A_SUBMODULE),
        Err(error) if crate::not_there::is_absent(&error) => false,
        Err(error) => return Err(Stop::Failed(format!("the folder of the submodule could not be read ({error})"))),
    };
    let mut new = None;
    if there {
        if folder.join(".git").symlink_metadata().is_err() {
            return Ok(Vec::new());
        }
        let (head, dirty) = match rule {
            // (without a look at the files: such a setting is there to spare it)
            Some(Ignore::Dirty) => (commit_in(git, &folder)?, false),
            Some(Ignore::None) => match checked_out(git, &folder)? {
                (head, false) => (head, has_changes_inside(git, &folder)?),
                found => found,
            },
            Some(Ignore::All | Ignore::Untracked) | None => checked_out(git, &folder)?,
        };
        let Some(head) = head else { return Ok(Vec::new()) };
        let mut side = gitlink_side(head);
        if dirty {
            side = Side::new(side.mode, head, format!("Subproject commit {head}-dirty\n").into_bytes());
        }
        new = Some(side);
    }
    prepared.index_unchanged()?;
    render_pair(location, prepared, request, &request.path, None, Some(&old), new.as_ref())
}

fn untold(why: impl std::fmt::Display) -> Stop {
    Stop::Unsupported(format!("what changed inside the submodule cannot be told ({why})"))
}

/// The commit checked out in the submodule at `folder`; None: no commit yet.
fn commit_in(git: &Git, folder: &Path) -> Route<Option<Oid>> {
    let inside = git.open(folder).map_err(|error| untold(format!("{error:#}")))?;
    let head = crate::native::try_resolve_commit(git, &inside, "HEAD").map_err(|why| {
        untold(format!("its HEAD cannot be read{}", why.map(|why| format!(": {why}")).unwrap_or_default()))
    })?;
    let ids = git.format_for(&inside).map_err(|error| untold(format!("{error:#}")))?;
    head.map(|head| ids.parse(&head)).transpose().map_err(|error| untold(error.message()))
}

/// Whether anything changed in it, untracked files too.
fn has_changes_inside(git: &Git, folder: &Path) -> Route<bool> {
    let count = crate::native::count_changes_inside(git, folder).map_err(|decline| untold(decline.reason()))?;
    Ok(count > 0)
}

/// The commit checked out in the submodule at `folder` (None: no commit yet), and whether Git calls it `-dirty`: a
/// tracked file changed in it or in a submodule inside it. Untracked files do not count.
fn checked_out(git: &Git, folder: &Path) -> Route<(Option<Oid>, bool)> {
    let refuse = |why: String| untold(why);
    let inside = git.open(folder).map_err(|error| refuse(format!("{error:#}")))?;
    let status = tracked_status(git, &inside).map_err(|decline| refuse(decline.reason().to_string()))?;
    let only_inside = |change: &Change| {
        change.is_submodule && change.index_code == '.' && !change.commit_moved && change.changed_inside
    };
    // (one change that is certain is the answer, whatever cannot be read beside it)
    let changed = status.changes.iter().any(|change| !only_inside(change));
    if let Some(unread) = status.unread.first().filter(|_| !changed) {
        return Err(refuse(format!("{} cannot be read", unread.path)));
    }
    let Some(head) = status.head else { return Ok((None, false)) };
    let ids = git.format_for(&inside).map_err(|error| refuse(format!("{error:#}")))?;
    let head = ids.parse(&head).map_err(|error| refuse(error.message().to_string()))?;
    if changed {
        return Ok((Some(head), true));
    }
    for change in &status.changes {
        if checked_out(git, &folder.join(&change.path))?.1 {
            return Ok((Some(head), true));
        }
    }
    Ok((Some(head), false))
}

/// One file of a commit against its parent (C#: `TryReadSmallCommitPatch`). With no parent in the request the commit is
/// compared with its only parent, or with the empty tree for a root commit (as `git diff-tree --root`). A merge commit
/// needs the parent in the request.
pub(crate) fn try_small_commit_patch(
    git: &Git,
    location: &RepositoryLocation,
    request: &DiffRequest,
    purpose: &Purpose,
) -> Route<Vec<u8>> {
    let commit_id = request.commit.as_deref().unwrap_or("");
    if request.kind != DiffKind::Commit || !crate::parse::is_object_id(commit_id) {
        return unsupported("the commit is not named by its full id");
    }
    if request.parent.as_deref().is_some_and(|p| !crate::parse::is_object_id(p)) {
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
    let after_commit = read_commit(prepared.ids.parse(commit_id).map_err(|e| Stop::Unsupported(e.to_string()))?)?;
    let after = read_tree(&after_commit)?;
    let before = match request.parent.as_deref() {
        Some(parent) => {
            // Any commit, as for `git diff <parent> <commit>`: "Compare branches" names a base further back, or the
            // other branch's tip (tests/branch_compare.rs, `a_file_is_shown_between_any_two_commits_as_git_shows_it`).
            let parent = prepared.ids.parse(parent).map_err(|e| Stop::Unsupported(e.to_string()))?;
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
        let old = tree_side(repo, before.as_ref(), old_path, prepared.limit, true, prepared.shown)?;
        let new = tree_side(repo, Some(&after), &request.path, prepared.limit, true, prepared.shown)?;
        // (the history of a file names what it was copied from: then the old file is still there)
        let copied = has_file(Some(&after), old_path)?;
        let old = old.or_stop("the old name is not in the parent commit")?;
        let new = new.or_stop("the new name is not in the commit")?;
        let others_absent = !has_file(before.as_ref(), &request.path)?;
        return render_rename(location, &prepared, request, old_path, (&old, &new), others_absent, copied);
    }
    let old = tree_side(repo, before.as_ref(), &request.path, prepared.limit, true, prepared.shown)?;
    let new = tree_side(repo, Some(&after), &request.path, prepared.limit, true, prepared.shown)?;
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
/// Unsupported for: a conflict, an intent-to-add entry, a file over the
/// byte limit, a configuration or attribute the in-process diff does not reproduce, a split or sparse index.
pub(crate) fn try_staged_patch(
    git: &Git,
    location: &RepositoryLocation,
    request: &DiffRequest,
    purpose: &Purpose,
) -> Route<Vec<u8>> {
    if request.kind != DiffKind::Index {
        return unsupported("this is not a request for the staged changes of a file");
    }
    let prepared = prepare(git, location, request, purpose, false)?;
    let repo = prepared.repo();
    let head = head_tree(repo)?;
    if let Some(old_path) = request.old_path.as_deref().filter(|old| *old != request.path) {
        let old = tree_side(repo, head.as_ref(), old_path, prepared.limit, true, prepared.shown)?;
        let new = index_side(repo, &prepared.index, &request.path, prepared.limit, true, prepared.shown)?;
        // The old path must be gone from the index and the new one not in HEAD: a rename, not a copy or an overwrite.
        let new_in_head = tree_side(repo, head.as_ref(), &request.path, prepared.limit, true, prepared.shown)?;
        let old_in_index = index_side(repo, &prepared.index, old_path, prepared.limit, true, prepared.shown)?;
        prepared.index_unchanged()?;
        let old = old.or_stop("the old name is not in HEAD")?;
        let new = new.or_stop("the new name is not in the index")?;
        let others_absent = new_in_head.is_none() && old_in_index.is_none();
        return render_rename(location, &prepared, request, old_path, (&old, &new), others_absent, false);
    }
    let old = tree_side(repo, head.as_ref(), &request.path, prepared.limit, true, prepared.shown)?;
    let new = index_side(repo, &prepared.index, &request.path, prepared.limit, true, prepared.shown)?;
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
) -> Route<Vec<u8>> {
    if request.kind != DiffKind::Conflict {
        return unsupported("this is not a request for a conflicted file");
    }
    if is_rename_pair(request) {
        return unsupported(RENAMED_WORKING_FILE);
    }
    let prepared = prepare(git, location, request, purpose, false)?;
    let repo = prepared.repo();
    let head = head_tree(repo)?;
    let old = tree_side(repo, head.as_ref(), &request.path, prepared.limit, false, prepared.shown)?;
    let start = prepared.index.entries.partition_point(|entry| entry.path.as_bytes() < request.path.as_bytes());
    let staged_mode = prepared.index.entries[start..]
        .iter()
        .find(|entry| entry.path == request.path)
        .map(|entry| entry.mode)
        .filter(|mode| is_file_mode(*mode));
    let working = read_working_of(&prepared, request)?;
    let new = prepared
        .working_side(&request.path, working, |executable| working_mode(&prepared.config, staged_mode, executable))?;
    prepared.index_unchanged()?;
    render_pair(location, &prepared, request, &request.path, None, old.as_ref(), new.as_ref())
}

/// `git diff --no-index -- /dev/null <path>`: a file that is in neither the index nor the repository's history, as a
/// new file, in-process. Plain text, an empty file or binary by Git's test; the content is converted as Git converts it on
/// its way in (`native_convert`: Git does that for `--no-index` too). A link is shown as it is staged, wherever it leads
/// to: `--no-index` looks for a file in the folder a link leads to, and waits for a pipe. Unsupported for a file over the
/// byte limit, a tracked path, or a configuration or attribute the in-process diff does not reproduce. The mode is the one
/// Git would record for the file (executable where the file system has the bit; Windows files are 100644).
pub(crate) fn try_untracked_patch(
    git: &Git,
    location: &RepositoryLocation,
    request: &DiffRequest,
    purpose: &Purpose,
) -> Route<Vec<u8>> {
    if request.kind != DiffKind::Untracked {
        return unsupported("this is not a request for an untracked file");
    }
    // `full_context` and `-w` change nothing for an all-added file.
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
    let working = read_working_of(&prepared, request)?;
    let new = prepared
        .working_side(&request.path, working, |executable| if executable { 0o100755 } else { 0o100644 })?
        .or_stop("the file is gone")?;
    prepared.index_unchanged()?;
    render_pair(location, &prepared, request, &request.path, None, None, Some(&new))
}

/// The patch of one file for any kind of request, in-process.
/// Text that is not UTF-8 is decoded for the display (invalid bytes become U+FFFD).
pub(crate) fn try_patch(git: &Git, location: &RepositoryLocation, request: &DiffRequest) -> Route<String> {
    let purpose = Purpose::display();
    let bytes = with_retries(|| route(git, location, request, &purpose))?;
    Ok(match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
    })
}

/// What one in-process read of a patch is for: the preview (`diff.suppressBlankEmpty` forced off) or an export (Git's own
/// bytes, the user's setting kept).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Purpose {
    pub export: bool,
    /// The patch is only looked at: nothing that goes into the repository or into a file of the checkout comes from it. Its
    /// contents are then read without the look whether each is that of its name (libgit2-sys patch 139), as `git diff`
    /// reads them.
    pub shown: bool,
}

impl Purpose {
    pub(crate) fn display() -> Purpose {
        Purpose { export: false, shown: true }
    }

    /// The patch a write is cut from (staging lines).
    pub(crate) fn export() -> Purpose {
        Purpose { export: true, shown: false }
    }

    /// The patch that goes to a file the person names.
    pub(crate) fn export_to_show() -> Purpose {
        Purpose { export: true, shown: true }
    }
}

fn route(git: &Git, location: &RepositoryLocation, request: &DiffRequest, purpose: &Purpose) -> Route<Vec<u8>> {
    match request.kind {
        DiffKind::Worktree => try_small_working_patch(git, location, request, purpose),
        DiffKind::Commit => try_small_commit_patch(git, location, request, purpose),
        DiffKind::Index => try_staged_patch(git, location, request, purpose),
        DiffKind::Untracked => try_untracked_patch(git, location, request, purpose),
        DiffKind::Conflict => try_conflict_patch(git, location, request, purpose),
    }
}

/// The text `git diff` writes for `request`, the user's configuration kept.
pub(crate) fn try_export_patch(git: &Git, location: &RepositoryLocation, request: &DiffRequest) -> Route<Vec<u8>> {
    export_as(git, location, request, Purpose::export())
}

/// [`try_export_patch`] for a patch that is only looked at ([`Purpose::shown`]).
pub(crate) fn try_export_patch_to_show(
    git: &Git,
    location: &RepositoryLocation,
    request: &DiffRequest,
) -> Route<Vec<u8>> {
    export_as(git, location, request, Purpose::export_to_show())
}

fn export_as(git: &Git, location: &RepositoryLocation, request: &DiffRequest, purpose: Purpose) -> Route<Vec<u8>> {
    let text = with_retries(|| route(git, location, request, &purpose))?;
    let suppress = {
        let lease = git
            .engine()
            .open(git, location.command_directory(), location)
            .or_stop("the repository could not be opened for reading")?;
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
fn apply_suppress_blank_empty(text: &[u8]) -> Vec<u8> {
    let mut result = Vec::with_capacity(text.len());
    for line in text.split_inclusive(|byte| *byte == b'\n') {
        result.extend_from_slice(if line == b" \n" { b"\n" } else { line });
    }
    result
}

#[cfg(test)]
#[path = "native_patch_parity_tests.rs"]
mod parity_tests;

#[path = "native_attributes.rs"]
pub(crate) mod attributes;

#[path = "native_convert.rs"]
pub(crate) mod convert;

#[path = "native_similarity.rs"]
pub(crate) mod similarity;

/// Why `try_blob_side` answered None (the words after "can't read the text of a file for syntax colouring yet:").
pub(crate) fn explain_side_decline(git: &Git, location: &RepositoryLocation, request: &DiffRequest) -> String {
    let explained = (|| {
        if !same_path(&request.directory, location.command_directory()) {
            return Some("the file is in another checkout than the one that was opened".to_string());
        }
        if let Err(decline) = git.standard_attribute_files_reason() {
            return Some(decline.reason().to_string());
        }
        let lease = git.engine().open(git, &object_directory(location), location)?;
        if let Err(why) = crate::native::objects_or_why(lease.repository(), location, false) {
            return Some(
                why.unwrap_or_else(|| "the repository is shallow or uses grafts or replacement refs".to_string()),
            );
        }
        let index = git
            .engine()
            .indexes
            .read(&location.git_directory.join("index"), git.format_at(&location.git_directory)?)?;
        if index.has_extension("link") {
            return Some(crate::native_write::SPLIT_INDEX.to_string());
        }
        None
    })();
    explained.unwrap_or_else(|| "the commit or the file's object could not be read".to_string())
}

/// The text of a blob side, in-process (C#: the cat-file helper's `ReadBlobAsync`). Outer None: it declines; Some(None): the
/// side has no text (missing, binary or over the limit). `revision` is "" for the index, else "HEAD" or a commit ID.
pub(crate) fn try_blob_side(
    git: &Git,
    location: &RepositoryLocation,
    request: &DiffRequest,
    revision: &str,
    path: &str,
) -> Option<Option<String>> {
    let of_a_commit = !revision.is_empty() && revision != "HEAD";
    if !same_path(&request.directory, top_folder(location, of_a_commit)?) {
        return None;
    }
    git.standard_attribute_files()?;
    let lease = git.engine().open(git, &object_directory(location), location)?;
    let repo = lease.repository();
    if !can_read_commit_objects(repo, location) {
        return None;
    }
    let oid = if revision.is_empty() {
        let index = git
            .engine()
            .indexes
            .read(&location.git_directory.join("index"), git.format_at(&location.git_directory)?)?;
        if index.has_extension("link") {
            return None;
        }
        let index = crate::index::expand_sparse_dirs(repo, &index, &[path])?;
        match index.find(path) {
            // a submodule's commit is not in this repository: no text, as `cat-file` answers
            Some(entry) if kind_of_mode(entry.mode) == 0o160000 => return Some(None),
            Some(entry) => index.oid(entry).ok()?,
            None => return Some(None),
        }
    } else {
        // HEAD belongs to this worktree; the handle is on the common directory, so name what HEAD points at.
        let target = if revision == "HEAD" {
            let head = crate::ref_store::head_text(&location.git_directory).ok()?;
            let branch = head.trim().strip_prefix("ref: ").map(str::trim);
            // before the first commit HEAD holds no file
            if let Some(branch) = branch
                && repo.find_reference(branch).is_err_and(|error| error.code() == git2::ErrorCode::NotFound)
            {
                return Some(None);
            }
            branch.unwrap_or(head.trim()).to_string()
        } else {
            revision.to_string()
        };
        // The commit must resolve here; a path it does not hold is answered like `cat-file` answers it (no text),
        // without a process. So is an entry that is not a file (a folder, a submodule's commit).
        let tree = repo.revparse_single(&target).ok()?.peel_to_commit().ok()?.tree().ok()?;
        let entry = match tree.get_path(Path::new(path)) {
            Ok(entry) => entry,
            Err(error) if is_absent_path(&error) => return Some(None),
            Err(_) => return None,
        };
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
