//! Find in files: the search `git grep` does, in the files of the working folder, in what is staged or in a commit.
//!
//! [`Git::grep`] answers file by file, in Git's order (by the bytes of the path), while it searches. It reads only: no
//! program is started (no textconv, no filter), nothing is written and no remote is contacted. What Git answers is
//! pinned by `tests/native_grep.rs`.

mod pattern;
mod scan;
mod sources;

pub use pattern::{BadPattern, PATTERN_REFUSED};

use crate::cancel::{Cancel, invalid_argument};
use crate::index::{IndexFile, expand_sparse_dirs};
use crate::native::{self, Lease, ParsedIndex};
use crate::native_diff_drivers::{ContentRule, DiffDrivers};
use crate::native_patch::attributes::{Attributes, IndexFallback, NoIndex, ReadOrder, Sources};
use crate::object_id::Format;
use crate::process::{Decline, git_error, unsupported_error};
use crate::{Git, RepositoryLocation};
use anyhow::Result;
use git2::{ObjectType, Oid, Repository};
use pattern::Matcher;
use scan::Scan;
use sources::{Item, Listed, Listing, OPERATION, Paths, TreeFiles, What};
use std::collections::HashSet;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};

/// The files one worker takes at a time.
const BATCH: usize = 32;
/// A blob larger than this is not searched (it has to be in memory whole).
const LARGEST_BLOB: usize = 256 << 20;
/// Blobs larger than this are read one at a time.
const LARGE_BLOB: usize = 16 << 20;
/// The files that are named as not read.
const NAMED_UNREAD: usize = 1000;

/// The language of a pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PatternKind {
    /// The text as it is (`git grep -F`).
    #[default]
    Plain,
    /// An extended regular expression (`git grep -E`).
    Extended,
}

/// Where to search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GrepPlace {
    /// The files of the working folder as they are (`git grep`); with `new_files` also those that are not in the index
    /// yet and not ignored.
    Checkout { new_files: bool },
    /// What is staged (`git grep --cached`).
    Staged,
    /// A commit, tag or tree, by its full id.
    Commit(String),
}

/// How much of an answer is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrepLimits {
    /// Matching lines in all (a binary file that matches counts as one).
    pub lines: usize,
    pub lines_per_file: usize,
    /// The bytes of a line that are kept, around its first match.
    pub line_bytes: usize,
}

impl Default for GrepLimits {
    fn default() -> Self {
        GrepLimits { lines: 5000, lines_per_file: 1000, line_bytes: 500 }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrepRequest {
    /// A line feed separates patterns, any of which may match.
    pub pattern: String,
    pub kind: PatternKind,
    pub ignore_case: bool,
    pub whole_words: bool,
    pub place: GrepPlace,
    /// Folders and files from the top of the repository, taken by their names; none: everything.
    pub paths: Vec<String>,
    pub limits: GrepLimits,
}

/// A line that matches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrepLine {
    /// From 1.
    pub number: u64,
    /// The byte of the line where its first match starts, from 1, as `git grep --column` says it.
    pub column: u64,
    /// The line, or the part of it around the first match; bytes that are no text are replaced.
    pub text: String,
    /// The matches in `text`, as ranges of its bytes.
    pub marks: Vec<Range<usize>>,
    /// `text` does not begin where the line does.
    pub starts_later: bool,
    /// `text` does not end where the line does.
    pub ends_earlier: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GrepContent {
    Lines(Vec<GrepLine>),
    /// A binary file that matches: Git says no more of it.
    Binary,
}

/// A file that matches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrepFile {
    /// From the top of the repository, with `/`.
    pub path: String,
    /// False when the name is not valid text: `path` holds U+FFFD for what is not.
    pub path_is_text: bool,
    pub content: GrepContent,
    /// The file has more matching lines than are told.
    pub cut: bool,
}

/// A file that was not searched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrepUnread {
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GrepSummary {
    pub files_searched: usize,
    pub files_matched: usize,
    /// Matching lines that were told.
    pub lines: usize,
    /// The search ended at the limit of lines: there is more.
    pub stopped_at_limit: bool,
    /// Files that could not be searched (the first ones), and how many more there are.
    pub unread: Vec<GrepUnread>,
    pub unread_more: usize,
    /// Tracked files that are not searched in the working folder because they are outside the sparse checkout, or marked
    /// skip-worktree.
    pub outside_checkout: usize,
    /// Submodules in the working folder or in what is staged: their files are not searched.
    pub submodules: usize,
}

impl Git {
    /// The lines of the repository's files that the pattern matches, told file by file to `found` while the search goes
    /// on. A pattern that Git takes for an error is a [`BadPattern`]; one that Git answers and this cannot is refused
    /// by name.
    pub fn grep(
        &self,
        location: &RepositoryLocation,
        request: &GrepRequest,
        cancel: &Cancel,
        found: &mut dyn FnMut(GrepFile),
    ) -> Result<GrepSummary> {
        let fixed = request.kind == PatternKind::Plain;
        let matcher = Matcher::new(&request.pattern, fixed, request.ignore_case, request.whole_words)?;
        let paths = Paths::of(&request.paths)?;
        cancel.check()?;
        let (prepared, files) = prepare(self, location, request, paths)?;
        cancel.check()?;
        let shared = Shared {
            git: self,
            location,
            matcher,
            prepared,
            limits: request.limits,
            cancel,
            stop: AtomicBool::new(false),
            lines: AtomicUsize::new(0),
            large: Mutex::new(()),
        };
        let summary = run(&shared, files, found);
        cancel.check()?;
        Ok(summary)
    }
}

// -------------------------------------------------------------------------------------------------------------------
// What is searched

/// What is the same for every file.
struct Prepared {
    worktree: Option<PathBuf>,
    attributes: Attributes,
    drivers: DiffDrivers,
    /// The index, for `.gitattributes` that are not in the working folder; a search of a commit takes none from it.
    index: Option<Arc<IndexFile>>,
    of_commit: bool,
    /// All content comes from the objects, none from files.
    of_objects: bool,
    outside_checkout: usize,
    submodules: usize,
}

enum Files<'a> {
    Listed(std::vec::IntoIter<Item>),
    Tree(TreeFiles<'a>),
}

impl Files<'_> {
    fn next(&mut self, stopped: &dyn Fn() -> bool) -> Option<Item> {
        match self {
            Files::Listed(items) => items.next(),
            Files::Tree(files) => files.next(stopped),
        }
    }
}

fn declined(why: Decline) -> anyhow::Error {
    unsupported_error(OPERATION, why.reason().to_string())
}

fn cannot(why: &str) -> anyhow::Error {
    unsupported_error(OPERATION, why.to_string())
}

fn prepare<'a>(
    git: &'a Git,
    location: &RepositoryLocation,
    request: &GrepRequest,
    paths: Paths,
) -> Result<(Prepared, Files<'a>)> {
    let worktree = location.worktree_path.clone();
    let of_working_folder = matches!(request.place, GrepPlace::Checkout { .. });
    if of_working_folder && worktree.is_none() {
        return Err(git_error("This repository has no working folder to search.", 128));
    }
    let not_read = || {
        let why = native::other_objects_in(git, location);
        cannot(&why.unwrap_or_else(|| "the repository cannot be read the way Git reads it".into()))
    };
    let lease = if of_working_folder {
        git.engine().open(git, location.command_directory(), location)
    } else {
        native::history_reader(git, location)
    };
    let lease = lease.ok_or_else(not_read)?;
    let repo = lease.repository();
    let config = crate::ignored_submodules::settings_of(git, location, repo)
        .ok_or_else(|| cannot("the configuration cannot be read"))?;
    let paths = paths.in_one_piece(crate::same_names::composes(&config));
    let ids =
        git.format_at(&location.git_directory).ok_or_else(|| cannot("the format of the object ids cannot be read"))?;
    let locations = git.standard_attribute_locations().map_err(declined)?;
    let sources = Sources::new(
        &config,
        locations.system,
        locations.xdg,
        Some(location.common_directory.join("info").join("attributes")),
        worktree.clone().unwrap_or_else(|| location.git_directory.clone()),
        IndexFallback::Use,
    )
    .map_err(declined)?;
    let order = if worktree.is_some() { sources.order } else { ReadOrder::Nowhere };
    let attributes = Attributes::new(sources.with_order(order));
    let drivers = DiffDrivers::of(&config).map_err(declined)?;
    let mut prepared = Prepared {
        worktree,
        attributes,
        drivers,
        index: None,
        of_commit: matches!(request.place, GrepPlace::Commit(_)),
        of_objects: !matches!(request.place, GrepPlace::Checkout { .. }),
        outside_checkout: 0,
        submodules: 0,
    };
    let files = match &request.place {
        GrepPlace::Commit(id) => {
            let tree = tree_of(location, repo, ids, id)?;
            let own = native::history_reader(git, location).ok_or_else(not_read)?;
            Files::Tree(TreeFiles::new(own, tree, paths).map_err(|why| cannot(&why))?)
        }
        GrepPlace::Staged => {
            prepared.index = read_index(git, location, repo, ids)?;
            let listed = prepared
                .index
                .as_deref()
                .map(|index| sources::of_index(repo, index, Listing::Staged, &HashSet::new(), &paths))
                .unwrap_or_default();
            prepared.submodules = listed.submodules;
            Files::Listed(listed.items.into_iter())
        }
        GrepPlace::Checkout { new_files } => {
            prepared.index = read_index(git, location, repo, ids)?;
            let index = prepared.index.as_deref();
            let Listed { mut items, outside, submodules } = match index {
                Some(index) => {
                    let present = crate::native_write::sparse::present_in(repo, index, OPERATION)?;
                    let present = present.into_iter().collect();
                    sources::of_index(repo, index, Listing::Checkout, &present, &paths)
                }
                None => Default::default(),
            };
            prepared.outside_checkout = outside;
            prepared.submodules = submodules;
            // A file that is taken to be as the index says is read from the objects, which may be replaced.
            if items.iter().any(|item| matches!(item, Item::File { what: What::Blob(_), .. }))
                && let Some(why) = native::other_objects_in(git, location)
            {
                for item in &mut items {
                    if let Item::File { path, what: What::Blob(_) } = item {
                        *item = Item::Unread { path: std::mem::take(path), reason: why.clone() };
                    }
                }
            }
            if *new_files {
                let threads = threads();
                let new = sources::untracked(git, location, repo, &config, index, &paths, threads)?;
                items = sources::merged(items, new);
            }
            Files::Listed(items.into_iter())
        }
    };
    Ok((prepared, files))
}

/// The index, whole; None where there is none.
fn read_index(
    git: &Git,
    location: &RepositoryLocation,
    repo: &Repository,
    ids: Format,
) -> Result<Option<Arc<IndexFile>>> {
    if matches!(location.git_directory.join("index").try_exists(), Ok(false)) {
        return Ok(None);
    }
    let path = location.git_directory.join("index");
    let index = git.engine().indexes.read(&path, ids).ok_or_else(|| cannot("the index cannot be read"))?;
    if index.has_extension("link")
        && let Some(why) = crate::native_write::kind_not_read(&index)
    {
        return Err(cannot(why));
    }
    let folders: Vec<&str> = index
        .entries
        .iter()
        .filter(|entry| entry.mode == 0o040000 && entry.path.ends_with('/'))
        .map(|entry| entry.path.as_str())
        .collect();
    if folders.is_empty() {
        return Ok(Some(index));
    }
    let whole = expand_sparse_dirs(repo, &index, &folders);
    whole.map(Some).ok_or_else(|| cannot("a folder of the sparse index cannot be read"))
}

/// The tree of the commit, tag or tree `id`.
fn tree_of(location: &RepositoryLocation, repo: &Repository, ids: Format, id: &str) -> Result<Oid> {
    let id = ids.parse(id).map_err(|_| invalid_argument(format!("\"{id}\" is not the id of a commit")))?;
    let tree = repo.find_object(id, None).and_then(|object| object.peel(ObjectType::Tree));
    match tree {
        Ok(tree) => Ok(tree.id()),
        Err(error) => {
            let error = git_error(format!("The commit could not be read: {}", error.message()), 128);
            Err(crate::partial_clone::told_read(location, "the files of the commit", error))
        }
    }
}

// -------------------------------------------------------------------------------------------------------------------
// The search

struct Shared<'a> {
    git: &'a Git,
    location: &'a RepositoryLocation,
    matcher: Matcher,
    prepared: Prepared,
    limits: GrepLimits,
    cancel: &'a Cancel,
    /// Nothing more is wanted.
    stop: AtomicBool,
    /// The lines found so far, told or not.
    lines: AtomicUsize,
    large: Mutex<()>,
}

impl Shared<'_> {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed) || self.cancel.is_cancelled()
    }
}

/// What a worker found in the files it took.
#[derive(Default)]
struct Batch {
    searched: usize,
    files: Vec<GrepFile>,
    unread: Vec<GrepUnread>,
    /// It holds as many lines as are told at all: the files after them were not searched.
    full: bool,
}

enum Outcome {
    /// There is no file to search, or something else stands in its place.
    NoFile,
    Nothing,
    File(GrepFile),
    Unread(String),
}

fn threads() -> usize {
    std::thread::available_parallelism().map_or(2, |count| count.get()).clamp(1, 8)
}

/// The workers of a search of objects. The library reads many small objects largely one behind another: with more
/// workers than this such a search gets slower again, and with eight it can take longer than with one.
const OBJECT_THREADS: usize = 3;

/// The batches each worker may be ahead of what has been told: enough that no worker waits when the thread that tells gets
/// no processor for a moment.
const AHEAD: usize = 8;

/// Workers search batches of files at once; the answers are told in the order of the batches. The lines that wait to be
/// told are few: once more are found than are told at all, no further batch is given out.
fn run<'a>(shared: &Shared<'a>, mut files: Files<'a>, found: &mut dyn FnMut(GrepFile)) -> GrepSummary {
    let few = matches!(&files, Files::Listed(items) if items.len() <= BATCH);
    let workers = match (few, shared.prepared.of_objects) {
        (true, _) => 1,
        (false, true) => threads().min(OBJECT_THREADS),
        (false, false) => threads(),
    };
    let (in_order, ordered) = sync_channel::<Receiver<Batch>>(workers * AHEAD);
    let (give, take) = sync_channel::<(Vec<Item>, SyncSender<Batch>)>(workers * 2);
    let take = Arc::new(Mutex::new(take));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            let take = take.clone();
            scope.spawn(move || {
                let mut worker = Worker::new(shared);
                loop {
                    let job = take.lock().unwrap_or_else(PoisonError::into_inner).recv();
                    let Ok((items, answer)) = job else { break };
                    let _ = answer.send(worker.search(items));
                }
            });
        }
        // (when the workers are gone, nobody keeps the receiver, so the sender below ends)
        drop(take);
        scope.spawn(move || {
            // (what is found already comes before every batch that is not given out yet)
            while !shared.stopped() && shared.lines.load(Ordering::Relaxed) <= shared.limits.lines {
                let next = || files.next(&|| shared.stopped());
                let items: Vec<Item> = std::iter::from_fn(next).take(BATCH).collect();
                if items.is_empty() {
                    break;
                }
                let (answer, answered) = sync_channel(1);
                if in_order.send(answered).is_err() || give.send((items, answer)).is_err() {
                    break;
                }
            }
        });
        let summary = tell(shared, ordered, found);
        shared.stop.store(true, Ordering::Relaxed);
        summary
    })
}

/// Tells what was found, in order, until the limit of lines or a cancellation.
fn tell(shared: &Shared<'_>, ordered: Receiver<Receiver<Batch>>, found: &mut dyn FnMut(GrepFile)) -> GrepSummary {
    let prepared = &shared.prepared;
    let mut summary = GrepSummary {
        outside_checkout: prepared.outside_checkout,
        submodules: prepared.submodules,
        ..GrepSummary::default()
    };
    let mut left = shared.limits.lines;
    while !shared.stopped()
        && let Ok(answered) = ordered.recv()
        && let Ok(batch) = answered.recv()
    {
        summary.files_searched += batch.searched;
        for unread in batch.unread {
            if summary.unread.len() < NAMED_UNREAD {
                summary.unread.push(unread);
            } else {
                summary.unread_more += 1;
            }
        }
        for mut file in batch.files {
            if left == 0 || shared.cancel.is_cancelled() {
                summary.stopped_at_limit = left == 0;
                return summary;
            }
            let taken = match &mut file.content {
                GrepContent::Lines(lines) => {
                    if lines.len() > left {
                        lines.truncate(left);
                        file.cut = true;
                        summary.stopped_at_limit = true;
                    }
                    summary.lines += lines.len();
                    lines.len()
                }
                GrepContent::Binary => 1,
            };
            left = left.saturating_sub(taken);
            summary.files_matched += 1;
            found(file);
        }
        if batch.full {
            summary.stopped_at_limit = true;
            break;
        }
    }
    summary
}

struct Worker<'s, 'a> {
    shared: &'s Shared<'a>,
    /// The worker's own handle of the repository; None when it can't be opened.
    lease: Option<Lease<'a>>,
    buffer: Vec<u8>,
}

impl<'s, 'a> Worker<'s, 'a> {
    fn new(shared: &'s Shared<'a>) -> Worker<'s, 'a> {
        let location = shared.location;
        let lease = shared.git.engine().open(shared.git, &native::object_directory(location), location);
        Worker { shared, lease, buffer: Vec::new() }
    }

    fn search(&mut self, items: Vec<Item>) -> Batch {
        let mut batch = Batch::default();
        let mut lines = 0;
        for item in items {
            if self.shared.stopped() {
                break;
            }
            if lines > self.shared.limits.lines {
                batch.full = true;
                break;
            }
            let (path, outcome) = match item {
                Item::Unread { path, reason } => (path, Outcome::Unread(reason)),
                Item::File { path, what } => {
                    let outcome = self.file(&path, what);
                    batch.searched += usize::from(!matches!(outcome, Outcome::NoFile));
                    (path, outcome)
                }
            };
            match outcome {
                Outcome::NoFile | Outcome::Nothing => {}
                Outcome::File(file) => {
                    let more = match &file.content {
                        GrepContent::Lines(found) => found.len(),
                        GrepContent::Binary => 1,
                    };
                    lines += more;
                    self.shared.lines.fetch_add(more, Ordering::Relaxed);
                    batch.files.push(file);
                }
                Outcome::Unread(reason) => {
                    batch.unread.push(GrepUnread { path: String::from_utf8_lossy(&path).into_owned(), reason });
                }
            }
        }
        batch
    }

    fn file(&mut self, path: &[u8], what: What) -> Outcome {
        let shared = self.shared;
        let lease = self.lease.as_ref();
        let text = String::from_utf8_lossy(path);
        let stop = || shared.stopped();
        let mut is_binary = |nul_near_start: bool| is_binary(shared, lease, &text, nul_near_start);
        let limits = shared.limits;
        let per_file = limits.lines_per_file.min(limits.lines.saturating_add(1));
        let mut scan = Scan::new(&shared.matcher, per_file, limits.line_bytes, &stop, &shared.large, &mut is_binary);
        let searched = match what {
            What::Disk => {
                let Some(name) = crate::paths::from_bytes(path) else {
                    return Outcome::Unread(crate::native::NOT_TEXT.to_string());
                };
                let Some(worktree) = &shared.prepared.worktree else { return Outcome::NoFile };
                let file = worktree.join(name);
                let gone = |error: &std::io::Error| crate::not_there::is_absent(error);
                match std::fs::symlink_metadata(&file) {
                    // Only a plain file is read: not a link, a FIFO or a folder that stands there now.
                    Ok(metadata) if metadata.is_file() => {}
                    Ok(_) => return Outcome::NoFile,
                    Err(error) if gone(&error) => return Outcome::NoFile,
                    Err(error) => return Outcome::Unread(error.to_string()),
                }
                match crate::plain_file::open_with_length(&file) {
                    Ok((mut file, length)) => scan.read(&mut file, length, &mut self.buffer),
                    Err(error) if crate::plain_file::is_other_kind(&error) || gone(&error) => return Outcome::NoFile,
                    Err(error) => return Outcome::Unread(error.to_string()),
                }
            }
            What::Blob(id) => with_blob(shared, lease, id, |data| scan.bytes(data)),
        };
        let (lines, binary, cut) = (std::mem::take(&mut scan.lines), scan.binary, scan.cut);
        match searched {
            Err(reason) => Outcome::Unread(reason),
            Ok(()) if !binary && lines.is_empty() => Outcome::Nothing,
            Ok(()) => Outcome::File(GrepFile {
                path_is_text: std::str::from_utf8(path).is_ok(),
                path: text.to_string(),
                content: if binary { GrepContent::Binary } else { GrepContent::Lines(lines) },
                cut,
            }),
        }
    }
}

/// The one place where the search asks for the content of a blob: `used` gets the bytes of the blob `id`. A reader of
/// objects that is faster than libgit2's takes its place here and nothing else changes.
///
/// The content is not checked against the name, as `git grep` does not check it: a search shows what is there and
/// writes nothing, and the check is a large part of its time. Nor does the object go into the cache of the process:
/// each file is looked at once.
fn with_blob(
    shared: &Shared<'_>,
    lease: Option<&Lease<'_>>,
    id: Oid,
    used: impl FnOnce(&[u8]) -> Result<(), String>,
) -> Result<(), String> {
    let missing = |_| "its content is not in the repository".to_string();
    let repo = lease.ok_or("the repository cannot be opened")?.repository();
    let odb = repo.odb().map_err(missing)?;
    let (size, kind) = odb.read_header(id).map_err(missing)?;
    if kind != ObjectType::Blob {
        return Err("its content is not in the repository".to_string());
    }
    if size > LARGEST_BLOB {
        return Err("it is larger than 256 MB".to_string());
    }
    let _alone = (size > LARGE_BLOB).then(|| shared.large.lock().unwrap_or_else(PoisonError::into_inner));
    // (the library's error need not name the object)
    let object = odb.read_unchecked(id).map_err(|_| format!("its content cannot be read (object {id})"))?;
    used(object.data())
}

/// Whether the file is binary, as its `diff` attribute, the driver it names and its first bytes say.
fn is_binary(shared: &Shared<'_>, lease: Option<&Lease<'_>>, path: &str, nul_near_start: bool) -> Result<bool, String> {
    let prepared = &shared.prepared;
    let resolved = if prepared.of_commit {
        prepared.attributes.resolve(path, &NoIndex)
    } else {
        let repo = lease.ok_or("the repository cannot be opened")?.repository();
        prepared.attributes.resolve(path, &ParsedIndex { repo, index: prepared.index.as_deref() })
    };
    let rule = resolved.and_then(|resolved| prepared.drivers.rule(&resolved.get("diff")));
    Ok(match rule.map_err(|why| why.reason().to_string())? {
        ContentRule::Text => false,
        ContentRule::Binary => true,
        ContentRule::Look => nul_near_start,
    })
}
