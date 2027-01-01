//! Stage, unstage and stage lines without a Git program: `git add -A`, `git restore --staged` (`git rm --cached` before
//! the first commit) and `git apply --cached` for the picked lines of one file's patch.
//!
//! Everything goes through [`IndexTxn`] (the owned `index.lock`, a private copy of the index, one rename at the end), so
//! a competing Git or libgit2 writer fails cleanly and a cancelled or failed call leaves the repository as it was (the
//! blobs written meanwhile stay as unreferenced objects, as after an interrupted `git add`). The caller holds the
//! repository's write lock (`Git::stage` and the others do).
//!
//! What is the same as Git's, and what is refused:
//! - **Which paths.** Each path of the request is a literal pathspec, as `git add -A --pathspec-from-file` takes it
//!   with `GIT_LITERAL_PATHSPECS`: a file or a link is staged, a missing path that the index has is staged as a
//!   deletion (with everything under it), a folder stages what is new, changed or gone below it (the ignore rules
//!   decide what is new), a folder that is another repository becomes a submodule pointer at its HEAD (an unborn one
//!   is Git's "does not have a commit checked out"), and a path that is nothing at all is Git's "pathspec did not
//!   match any files" (exit 128, nothing staged). A file that the ignore rules hide and the index does not know is not
//!   staged: the rest is, and the call ends with Git's "The following paths are ignored ..." (exit 1), as `git add`.
//! - **Modes and names.** `core.fileMode`, `core.symlinks` and `core.ignoreCase` follow Git's rules in `IndexTxn::stage`.
//!   An assume-unchanged entry is not looked at; a conflicted path is resolved by staging it (the stages move to the
//!   resolve-undo extension).
//! - **Conversions.** The content of a file on its way into the index is converted by the shared converter
//!   (`native_convert`: `core.autocrlf`, `core.eol`, the `text`, `crlf`, `eol` and `ident` attributes, in the order
//!   Git reads them), never by libgit2; `core.safecrlf=true` stops with Git's sentence. A file with a `filter` that is
//!   not Git LFS's, or a `working-tree-encoding`, is refused by the name of the attribute before anything is written: a
//!   program would have to run. A file over 256 MiB is streamed as it is when Git does not convert it, and refused when
//!   it does. Only links and files that vanished are given to libgit2's `add_path`.
//! - **Git LFS.** The content of a file with `filter=lfs` goes into the store ([`crate::lfs::entering`]), whatever its size,
//!   and the pointer is what the conversions above get. All contents are on the disk before the first pointer is a blob, and
//!   everything that is refused is refused before the first content is copied. The stash stages the same way.
//! - **Speed.** The per-file work of libgit2 (attributes, ignore rules, a handle per call) costs about 4 ms a file on
//!   Windows; reading, converting and hashing a file takes a tenth of that. So a bulk stage reads the files and stores
//!   their blobs on a few threads, then enters them in the index with their own stat data ([`IndexTxn::stage_stored`]).
//!   Each object is only written out to the drive, and one flush for all of them follows before the index names them
//!   ([`super::flush::batch`]). Cancelling stops between files; nothing is staged then.
//! - **Unstaging** puts HEAD's entry back (the mode and the object), or removes the entry when HEAD has none; a conflicted
//!   path becomes HEAD's version with the stages moved to resolve-undo, which is Git's answer.
//! - **Lines.** The request carries what the person saw. The patch of the file is read again under the lock, the picked
//!   lines are matched with it by number and text ("changed since it was shown" when they do not match), and the new
//!   index blob is built from the index's own bytes and the patch's bytes, which are the file's own: never from the text
//!   of the preview.
//! - **Sparse checkouts.** A path outside the checkout is left alone, whether its file is missing, changed or new, and the
//!   call ends with Git's list of such paths (exit 1) after the others are staged. What would stage the deletion of an
//!   entry outside because a new file takes the place of its folder is refused by name. Unstaging and lines do not ask
//!   the patterns, as Git does not. A file in conflict is the exception: it is on the disk wherever it is, and naming it here
//!   marks the conflict as resolved, as `git add --sparse` does. When its file is missing, nobody can tell whether the person
//!   deleted it or Git left the conflict without one, so the call first asks ([`StageDeletes`]). A call that stages only a
//!   part of what it names says which part before Git's list.
//! - `post-index-change` runs when the index file changed, as after `git add`.

use super::guards::IndexView;
use super::hooks::{HookSet, Strength};
use super::index_txn::{IndexTxn, stat_entry};
use super::known_objects::Known;
use super::leading_link::leading_link;
use super::object_pack::{self, ObjectPack};
use super::resolved_folder;
use super::sparse::Rules as SparseRules;
use super::stored::Stored;
use super::tree_paths::TreePaths;
use crate::IgnoreAnswer;
use crate::errors::{Decline, busy_error, git_error, unsupported_error};
use crate::inside::{Stands, stands_at};
use crate::lfs::entering::{Entered, Entering};
use crate::lfs::{digest, pointer, settings, store::Reading};
use crate::line_staging::{FilePatch, Kind, LinePick, changed, cut, file_name, parse, split_lines, without_line_feed};
use crate::model::{Change, DiffKind, DiffRequest, RepositoryLocation};
use crate::native_ignore::{IgnoreSetup, Tracked};
use crate::native_patch::attributes::{Attributes, IndexBlob, IndexBlobs, IndexFallback, Resolved, Setting, Sources};
use crate::native_patch::convert::{Converter, Plan, SafeCrlf, Stopped};
use crate::native_patch::{Stop, try_export_patch};
use crate::object_id::Format;
use crate::other_repository::{self, NotOpened};
use crate::progress::Progress;
use crate::submodule_folder::SubmoduleFolder;
use crate::{Cancel, Git};
use anyhow::Result;
use git2::{Index, IndexEntry, IndexTime, ObjectType, Repository, Status, StatusOptions, TreeWalkMode, TreeWalkResult};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

const STAGE: &str = "stage";
const UNSTAGE: &str = "unstage";
const LINES: &str = "stage lines";

const MODE_GITLINK: u32 = 0o160000;
const ASSUME_VALID: u16 = 0x8000;
const INTENT_TO_ADD: u16 = 0x2000;
const SKIP_WORKTREE: u16 = 0x4000;
const STAGE_MASK: u16 = 0x3000;

/// So many threads read many files and store their objects, at most.
///
/// On Windows it is one: threads that make files in the object folder wait for each other there. With four of them, staging
/// 1,000 and 10,000 files took 2.0 to 4.3 times as long as `git add` and discarding them 1.2 to 1.3 times as long as Git, with
/// two staging took 0.9 to 1.7 times as long; with one it is 0.7 to 0.8 and 0.5 to 0.6, and a stash is faster too
/// (`staging_speed`, `discard_speed` and `native_stash_push_speed`, on computers without a virus scanner).
pub(super) const STORING_AT_ONCE: usize = if cfg!(windows) { 1 } else { 4 };
/// How often a long loop looks at the cancellation token.
const CANCEL_EVERY: usize = 64;

// ------------------------------------------------------------------------------------------------ small helpers

fn entry_stage(entry: &IndexEntry) -> u16 {
    (entry.flags & STAGE_MASK) >> 12
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn zero_entry(path: &str, mode: u32, id: git2::Oid) -> IndexEntry {
    IndexEntry {
        ctime: IndexTime::new(0, 0),
        mtime: IndexTime::new(0, 0),
        dev: 0,
        ino: 0,
        mode,
        uid: 0,
        gid: 0,
        file_size: 0,
        id,
        flags: 0,
        flags_extended: 0,
        path: path.as_bytes().to_vec(),
    }
}

thread_local! {
    /// Where [`lower_bound`] ended last. Only a place to begin at: it may be wrong, or of another index.
    static NEAR: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// First position whose path is not before `key` (entries are sorted by path, then stage).
///
/// The paths of a request are asked for in the index's order, several times each. So the search begins where the last one
/// ended and goes away from there in steps that double, until it has the place between two entries that it looked at.
fn lower_bound(index: &Index, key: &[u8]) -> usize {
    let found = lower_bound_from(index, key, NEAR.get());
    NEAR.set(found);
    found
}

fn lower_bound_from(index: &Index, key: &[u8], near: usize) -> usize {
    let is_before = |at: usize| index.cmp_path_at(at, key).is_some_and(std::cmp::Ordering::is_lt);
    let near = near.min(index.len());
    // everything below `low` is before `key`, nothing from `high` on is
    let (mut low, mut high) = (0, index.len());
    let mut step = 1;
    if near < high && is_before(near) {
        low = near + 1;
        while low + step <= high {
            if !is_before(low + step - 1) {
                high = low + step - 1;
                break;
            }
            low += step;
            step *= 2;
        }
    } else {
        high = near;
        while step <= high {
            if is_before(high - step) {
                low = high - step + 1;
                break;
            }
            high -= step;
            step *= 2;
        }
    }
    while low < high {
        let middle = (low + high) / 2;
        if index.cmp_path_at(middle, key).is_some_and(std::cmp::Ordering::is_lt) {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    low
}

/// Every entry (all stages) of exactly `path`.
fn entries_named(index: &Index, path: &str) -> Vec<IndexEntry> {
    let mut found = Vec::new();
    let mut at = lower_bound(index, path.as_bytes());
    while index.cmp_path_at(at, path.as_bytes()) == Some(std::cmp::Ordering::Equal) {
        found.extend(index.get(at));
        at += 1;
    }
    found
}

/// Whether the entry of `path` is outside a sparse checkout (skip-worktree): its file is missing on purpose.
fn is_skip_worktree(index: &Index, path: &str) -> bool {
    entries_named(index, path).iter().any(|entry| entry.flags_extended & SKIP_WORKTREE != 0)
}

/// The paths of the entries below the folder `path` (not `path` itself), each once, in index order.
fn paths_under(index: &Index, path: &str) -> Vec<String> {
    let prefix = format!("{path}/");
    let mut found: Vec<String> = Vec::new();
    let mut at = lower_bound(index, prefix.as_bytes());
    while let Some(entry) = index.get(at) {
        if !entry.path.starts_with(prefix.as_bytes()) {
            break;
        }
        let name = text(&entry.path);
        if found.last() != Some(&name) {
            found.push(name);
        }
        at += 1;
    }
    found
}

/// A request path as Git takes it with literal pathspecs: relative to the top of the checkout; a trailing slash is
/// the folder's own name.
fn clean_path(raw: &str) -> Result<String> {
    let path = raw.trim_end_matches('/');
    let outside = path.is_empty()
        || path.starts_with('/')
        || path.split('/').any(|part| part == ".." || part == "." || part.is_empty());
    if outside || (cfg!(windows) && (path.contains('\\') || path.as_bytes().get(1) == Some(&b':'))) {
        return Err(git_error(format!("fatal: {raw}: '{raw}' is outside repository"), 128));
    }
    Ok(path.to_string())
}

/// The paths of a request as they count for this repository: see `same_names::named`. `head`: a file that only HEAD has is
/// known too.
fn as_they_count(
    txn: &IndexTxn,
    workdir: &Path,
    head: Option<&RefCell<TreePaths<'_>>>,
    paths: Vec<String>,
) -> Vec<String> {
    let composes = txn.repo.config().is_ok_and(|config| crate::same_names::composes(&config));
    let is_known = |path: &str| {
        !entries_named(&txn.index, path).is_empty()
            || !paths_under(&txn.index, path).is_empty()
            || head.is_some_and(|tree| matches!(tree.borrow_mut().get(path), Ok(Some(_))))
    };
    paths.into_iter().map(|path| crate::same_names::named(workdir, path, composes, is_known)).collect()
}

fn request_paths(files: &[Change], indexed: bool) -> Result<Vec<String>> {
    let selection = crate::repository::file_pathspec(files, indexed)?;
    let (mut paths, mut known): (Vec<String>, HashSet<String>) = Default::default();
    for raw in selection.split('\0').filter(|raw| !raw.is_empty()) {
        let path = clean_path(raw)?;
        if known.insert(path.clone()) {
            paths.push(path);
        }
    }
    Ok(paths)
}

/// What every write here checks before it takes the lock: the settings libgit2 would misread, a hook that needs `sh`.
/// Returns the handle for the write, the working folder and the hooks.
fn prepare(git: &Git, location: &RepositoryLocation, operation: &str) -> Result<(Rc<Repository>, PathBuf, HookSet)> {
    let repo = super::open_for_write(git, location, operation)?;
    super::interrupted_merge::before_write(&repo, operation)?;
    let mut hooks = HookSet::locate(git, &repo, operation)?;
    hooks.ensure_runnable(operation, &["post-index-change"])?;
    let workdir = location.worktree_path.clone().expect("checked by open_for_write");
    Ok((repo, workdir, hooks))
}

/// Commits the transaction and, when the index file changed, runs `post-index-change` as `git add` does.
fn finish(mut txn: IndexTxn, git: &Git, operation: &str, hooks: &mut HookSet) -> Result<()> {
    smudge_racy_entries(&mut txn, git, operation).map_err(|e| super::fatal(&e))?;
    let rewritten = txn.commit_if_changed().map_err(|e| super::fatal(&e))?;
    if rewritten {
        // The index is written: Cancel no longer applies, and the call reports what was done (as `commit` does).
        let uncancellable = Cancel::new();
        hooks.run("post-index-change", &["0".into(), "0".into()], None, &[], Strength::Reports, &uncancellable)?;
    }
    Ok(())
}

/// Git's racily-clean smudge (`IndexTxn::smudge_racy`), with the content of a file read as `git add` reads it. What cannot
/// be set up (the attributes could not be read) leaves the bytes-as-they-are comparison, which smudges more.
pub(crate) fn smudge_racy_entries(txn: &mut IndexTxn, git: &Git, operation: &str) -> Result<(), git2::Error> {
    let Ok(names) = ConversionNames::new(git, &txn.repo, operation) else { return Ok(()) };
    let Ok(converter) = names.converter(operation) else { return Ok(()) };
    let converter = converter.without_safecrlf();
    let ids = txn.ids;
    // Nothing converts a file without a CR and without `$Id`: Git stores it as it is, so the attributes of its path need
    // not be read (that costs about a millisecond a path)
    let as_it_is = |bytes: &[u8]| !bytes.contains(&b'\r') && !bytes.windows(3).any(|window| window == b"$Id");
    txn.smudge_racy(&as_it_is, &mut |repo, index, path, bytes, entry| {
        // (the attributes are asked by text: an entry whose name is none is marked, and is read again later)
        let path = std::str::from_utf8(path).ok()?;
        let workdir = repo.workdir()?;
        let (plan, bytes) = match names.way(operation, workdir, path, &IndexView::new(repo, index)).ok()? {
            Way::AsGit(plan) => (plan, bytes),
            Way::Large(plan) => (plan, pointer::clean(bytes)),
        };
        let content = converter.to_git(plan, path, bytes, &mut index_copy(&repo.odb().ok()?, Some(entry))).ok()?;
        ids.hash(ObjectType::Blob, &content).ok()
    })
}

fn head_tree(repo: &Repository) -> Result<Option<git2::Tree<'_>>> {
    match repo.head() {
        Ok(head) => Ok(Some(head.peel_to_tree().map_err(|e| super::fatal(&e))?)),
        Err(e) if e.code() == git2::ErrorCode::UnbornBranch || e.code() == git2::ErrorCode::NotFound => Ok(None),
        Err(e) => Err(super::fatal(&e)),
    }
}

// ------------------------------------------------------------------------------------------------ conversions

/// How the content of a file gets into the index.
#[derive(Clone, Copy)]
pub(crate) enum Way {
    /// Converted as Git converts it itself.
    AsGit(Plan),
    /// Into the store of Git LFS; the pointer is converted.
    Large(Plan),
}

/// What the way of the large files takes from the operation, and tells it.
pub(crate) struct Storing<'a> {
    /// Its Cancel is heard within a file.
    pub reading: &'a Reading,
    pub progress: Option<&'a dyn Fn(Progress)>,
    /// A pointer that names an extension is staged as it is, as Git does. The stash refuses it: it could not bring the file back.
    pub takes_extended: bool,
    /// Contents were stored.
    pub is_used: std::cell::Cell<bool>,
    /// Many new contents go into one pack ([`ObjectPack`]).
    pub packs: bool,
}

impl<'a> Storing<'a> {
    pub(crate) fn new(reading: &'a Reading, progress: Option<&'a dyn Fn(Progress)>) -> Storing<'a> {
        Storing { reading, progress, takes_extended: true, is_used: false.into(), packs: false }
    }

    /// The store, when one of `ways` leads there. What is not followed in its settings is refused here.
    fn open<'b>(&'b self, operation: &'b str, repo: &Repository, ways: &[Way]) -> Result<Option<Entering<'b>>> {
        if !ways.iter().any(|way| matches!(way, Way::Large(_))) {
            return Ok(None);
        }
        let config = repo.config().and_then(|mut config| config.snapshot()).map_err(|e| super::fatal(&e))?;
        Entering::new(operation, repo, &config, self.reading).map(Some)
    }
}

/// What the attributes of a path say about conversions this engine does not apply, and the settings that decide the
/// conversions of a file (`native_convert`).
pub(crate) struct ConversionNames {
    config: git2::Config,
    attributes: Attributes,
    converter: Result<Converter, String>,
}

impl ConversionNames {
    pub(crate) fn new(git: &Git, repo: &Repository, operation: &str) -> Result<ConversionNames> {
        let locations = git.standard_attribute_locations().map_err(|decline| undecided(operation, decline.reason()))?;
        let config = repo.config().and_then(|mut config| config.snapshot()).map_err(|e| super::fatal(&e))?;
        let workdir = repo.workdir().ok_or_else(|| {
            unsupported_error(operation.to_string(), "the repository has no working folder".to_string())
        })?;
        let info = Some(repo.commondir().join("info").join("attributes"));
        let sources =
            Sources::new(&config, locations.system, locations.xdg, info, workdir.to_path_buf(), IndexFallback::Use)
                .map_err(|decline| undecided(operation, decline.reason()))?;
        let converter = Converter::from_config(&config);
        Ok(ConversionNames { config, attributes: Attributes::new(sources), converter })
    }

    /// The rules of a folder's own `.gitattributes` are read again for the next file below it.
    fn forget(&self, folder: &str) {
        self.attributes.forget(folder);
    }

    /// All attributes of `path`, read the way `git add` reads them, without a filter that does nothing.
    pub(crate) fn resolved(&self, operation: &str, path: &str, index: &dyn IndexBlobs) -> Result<Resolved> {
        let resolved = self.attributes.resolve(path, index);
        let resolved = resolved.map_err(|decline| undecided(operation, decline.reason()))?;
        Ok(crate::filter_commands::without_idle(&self.config, resolved))
    }

    /// The settings that decide the conversions (a value Git would reject, or one not read here, is a refusal).
    pub(crate) fn converter(&self, operation: &str) -> Result<Converter> {
        self.converter.clone().map_err(|reason| undecided(operation, &reason))
    }

    /// Whether the attributes give `path` to Git LFS.
    pub(crate) fn is_large(&self, operation: &str, path: &str, index: &dyn IndexBlobs) -> Result<bool> {
        let resolved = self.resolved(operation, path, index)?;
        Ok(matches!(resolved.get("filter"), Setting::Value(value) if value == settings::FILTER))
    }

    /// What Git does to the content of `path` on its way into the index; a `filter` or a `working-tree-encoding`
    /// that applies is refused by name.
    pub(crate) fn plan(&self, operation: &str, path: &str, index: &dyn IndexBlobs) -> Result<Plan> {
        let resolved = self.resolved(operation, path, index)?;
        self.converter(operation)?
            .plan(&resolved)
            .map_err(|unconverted| refuse_converted(operation, path, unconverted.attribute, &unconverted.value))
    }

    /// The same for a file of `workdir` that goes into the index, where Git LFS is no refusal.
    pub(crate) fn way(&self, operation: &str, workdir: &Path, path: &str, index: &dyn IndexBlobs) -> Result<Way> {
        let resolved = self.resolved(operation, path, index)?;
        let converter = self.converter(operation)?;
        let unconverted = match converter.plan(&resolved) {
            Ok(plan) => return Ok(Way::AsGit(plan)),
            Err(unconverted) => unconverted,
        };
        // (Git converts the content of a file, not the target of a link or a folder's commit)
        if !std::fs::symlink_metadata(workdir.join(path)).is_ok_and(|meta| meta.is_file()) {
            return Ok(Way::AsGit(Plan::UNTOUCHED));
        }
        if !matches!(resolved.get("filter"), Setting::Value(value) if value == settings::FILTER) {
            return Err(refuse_converted(operation, path, unconverted.attribute, &unconverted.value));
        }
        converter.plan(&resolved.without("filter")).map(Way::Large).map_err(|other| {
            unsupported_error(
                operation.to_string(),
                format!(
                    "{path} is a Git LFS file and has the attribute {} as well, which would change its pointer; nothing was \
                     changed",
                    other.attribute
                ),
            )
        })
    }

    /// Stores the file of `workdir` at `path`, for which `index` has no entry, as `git add` does: the object, and what the file
    /// was just before it was read. None: it is no file, or something is wrong, which this does not tell.
    ///
    /// For a file that is thrown away: `core.safecrlf` is not asked (`core_safecrlf_does_not_stop_an_abort`).
    pub(crate) fn stored(
        &self,
        repo: &Repository,
        index: &Index,
        workdir: &Path,
        path: &str,
        cancel: &Cancel,
    ) -> Option<(git2::Oid, Box<std::fs::Metadata>)> {
        let plan = self.plan(STAGE, path, &IndexView::new(repo, index)).ok()?;
        let (odb, converter) = (repo.odb().ok()?, self.converter(STAGE).ok()?.without_safecrlf());
        match store_file(&odb, &Store::FILES, workdir, path, plan, None, false, &converter, cancel).ok()? {
            Added::Stored(blob, meta) => Some((blob.id(), meta)),
            Added::LeftToLibgit2 => None,
        }
    }
}

fn undecided(operation: &str, reason: &str) -> anyhow::Error {
    unsupported_error(
        operation.to_string(),
        format!("the attributes of a file could not be read the way Git reads them ({reason}); nothing was changed"),
    )
}

/// The refusal of a file that a conversion changes: it names the file and the filter.
fn refuse_converted(operation: &str, path: &str, attribute: &str, value: &str) -> anyhow::Error {
    let name = file_name(path);
    let what = if attribute == "filter" {
        format!("Git runs the “{value}” filter on {name} (a clean filter)")
    } else if value.is_empty() {
        // (it stops Git, so "not yet" would be wrong)
        return unsupported_error(
            operation.to_string(),
            format!(
                "the working-tree-encoding attribute of {name} names no encoding, which stops Git too; nothing was changed"
            ),
        );
    } else {
        format!("Git converts {name} from the “{value}” text encoding")
    };
    unsupported_error(operation.to_string(), format!("{what}, which this engine does not do yet; nothing was changed"))
}

// ------------------------------------------------------------------------------------------------ stage

/// What staging the request's paths will do, decided before the first entry changes.
#[derive(Default)]
struct StagePlan {
    adds: Vec<String>,
    /// Entries below a folder that has become a file, a link or a pointer: Git drops them when it adds the new name.
    replaced: Vec<String>,
    deletes: Vec<String>,
    embedded: Vec<String>,
    ignored: Vec<String>,
    /// Paths of the request that only match entries outside the sparse checkout.
    outside: Vec<String>,
    /// New files outside the sparse checkout.
    outside_new: Vec<String>,
    /// In a sparse checkout: the tracked files `git add` enters again by their stat data, changed or not. It then writes the
    /// index even when the entries end up the same, which saves that files outside the checkout are there.
    entered: HashSet<Vec<u8>>,
    /// Conflicts outside the sparse checkout whose file is not there: recorded as deleted only after a yes.
    gone_in_conflict: Vec<String>,
    /// Tracked files with a pipe, a socket or a device in their place: with one of them nothing is staged.
    special: Vec<String>,
    /// What could not be read in a folder of the request, with the reason: the rest is staged, and these are named.
    passed_over: Vec<String>,
}

impl StagePlan {
    fn lengths(&self) -> [usize; 4] {
        [self.adds.len(), self.replaced.len(), self.deletes.len(), self.embedded.len()]
    }
}

/// Files in conflict outside a sparse checkout that are not in the working folder: marking them as resolved records them as
/// deleted, whether the person deleted them or the merge left them without a file. Staging stops with this error, nothing
/// changed, until it is given back as what the person has agreed to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageDeletes {
    /// In the order of their paths.
    pub files: Vec<String>,
}

impl std::fmt::Display for StageDeletes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (these, they, files) = match self.files.len() {
            1 => ("This file is", "it is", "The file"),
            _ => ("These files are", "they are", "The files"),
        };
        write!(
            f,
            "{these} in conflict, outside this sparse checkout, and not in the working folder. Marked as resolved, {they} \
             recorded as deleted.\nNothing was staged yet. {files}:"
        )?;
        self.files.iter().try_for_each(|file| write!(f, "\n\t{file}"))
    }
}

impl std::error::Error for StageDeletes {}

/// The question of a stage inside `error`, if that is what it is.
pub fn stage_deletes(error: &anyhow::Error) -> Option<&StageDeletes> {
    error.chain().find_map(|cause| cause.downcast_ref::<StageDeletes>())
}

/// What the sparse checkout says about the entries of the index.
struct Outside<'a> {
    rules: SparseRules,
    index: &'a Index,
}

impl Outside<'_> {
    /// Whether Git leaves the entry of `path` alone: it has the skip-worktree bit, or the patterns do not hold it. Its file
    /// may be missing or changed; neither is staged.
    fn holds(&self, path: &str) -> bool {
        is_skip_worktree(self.index, path) || !self.rules.contains(path.as_bytes())
    }

    /// The conflict of a path that the request names itself, not through a folder: naming it marks it as resolved.
    fn resolves(&self, path: &str) -> bool {
        entries_named(self.index, path).iter().any(|entry| entry_stage(entry) != 0)
    }

    /// Takes out of `plan` what the request's `path` put there (from `before` on) and Git leaves alone: a tracked file
    /// outside the checkout silently, a new one by name (`outside_new`). A path that matches nothing but entries outside
    /// is named too (`outside`).
    fn leave_out(&self, plan: &mut StagePlan, before: [usize; 4], path: &str) -> Result<()> {
        let resolved = self.resolves(path);
        let left = |name: &str| self.holds(name) && !(resolved && name == path);
        let mut matched: Vec<String> = Vec::new();
        if !entries_named(self.index, path).is_empty() {
            matched.push(path.to_string());
        }
        matched.extend(paths_under(self.index, path));
        let mut seen = matched.iter().any(|name| !left(name));
        let adds = plan.adds.split_off(before[0]);
        let replaced = plan.replaced.split_off(before[1]);
        let deletes = plan.deletes.split_off(before[2]);
        let embedded = plan.embedded.split_off(before[3]);
        for name in adds {
            if !entries_named(self.index, &name).is_empty() {
                if !left(&name) {
                    plan.adds.push(name);
                }
                continue;
            }
            seen = true;
            if self.rules.contains(name.as_bytes()) { plan.adds.push(name) } else { plan.outside_new.push(name) }
        }
        for name in embedded {
            if !entries_named(self.index, &name).is_empty() {
                if !left(&name) {
                    plan.embedded.push(name);
                }
                continue;
            }
            seen = true;
            let folder = format!("{name}/");
            if self.rules.contains(folder.as_bytes()) {
                plan.embedded.push(name)
            } else {
                plan.outside_new.push(folder)
            }
        }
        if resolved && self.holds(path) && deletes.iter().any(|name| name == path) {
            plan.gone_in_conflict.push(path.to_string());
        }
        plan.deletes.extend(deletes.into_iter().filter(|name| !left(name)));
        if !matched.is_empty() && !seen {
            plan.outside.push(path.to_string());
        }
        // A new name that stands where entries outside the checkout have a folder, or the reverse: Git drops those entries,
        // which would commit files as deleted that the person cannot see.
        let sparse = !self.rules.is_off();
        for name in plan.adds[before[0]..].iter().chain(&plan.embedded[before[3]..]) {
            let below = if sparse { paths_under(self.index, name) } else { Vec::new() };
            let above = name.match_indices('/').map(|(at, _)| &name[..at]).filter(|_| sparse);
            let above = above.filter(|folder| !entries_named(self.index, folder).is_empty()).map(str::to_string);
            let lost: Vec<String> = below.into_iter().chain(above).filter(|entry| self.holds(entry)).collect();
            if !lost.is_empty() {
                return Err(unsupported_error(
                    STAGE,
                    format!(
                        "staging {name} would also stage the deletion of {}, outside the sparse checkout; nothing was \
                         changed",
                        listed(&lost)
                    ),
                ));
            }
        }
        // (without sparse rules everything below a name that is now a file goes, as Git drops it)
        let kept = plan.adds[before[0]..].iter().any(|name| name == path);
        plan.replaced.extend(replaced.into_iter().filter(|name| (kept && !sparse) || !self.holds(name)));
        Ok(())
    }
}

/// Some names for a message.
fn listed(names: &[String]) -> String {
    const SHOWN: usize = 20;
    let mut text = names.iter().take(SHOWN).cloned().collect::<Vec<_>>().join(", ");
    if names.len() > SHOWN {
        text.push_str(&format!(" and {} more", names.len() - SHOWN));
    }
    text
}

/// With a link in the place of a folder outside the sparse checkout Git's status shows the files of that folder as deleted.
/// The refusal that names those of the request; None when there are none.
fn behind_a_link(workdir: &Path, paths: &[String]) -> Result<Option<anyhow::Error>> {
    let repo = Repository::open(workdir)?;
    let rules = SparseRules::read(&repo, STAGE)?;
    // (an index that cannot be read here: Git's own message about the link stays)
    let Some(index) = repo.index().ok().filter(|_| !rules.is_off()) else { return Ok(None) };
    let outside = Outside { rules, index: &index };
    let mut files = paths.to_vec();
    files.retain(|path| {
        !entries_named(&index, path).is_empty() && outside.holds(path) && leading_link(workdir, path).is_some()
    });
    Ok((!files.is_empty()).then(|| {
        unsupported_error(
            STAGE,
            format!(
                "the link '{}' stands in the place of a folder outside the sparse checkout, and these files of that folder are \
                 not staged: {}; nothing was changed",
                files.first().and_then(|path| leading_link(workdir, path)).unwrap_or_default(),
                listed(&files)
            ),
        )
    }))
}

/// The tracked files `path` names or holds that `git add -A` enters, by their stat data.
fn entered_files(txn: &IndexTxn, workdir: &Path, outside: &Outside, path: &str) -> Vec<Vec<u8>> {
    let mut names = paths_under(&txn.index, path);
    names.push(path.to_string());
    names.retain(|name| {
        txn.index.get_path(Path::new(name), 0).is_some_and(|entry| {
            entry.mode != MODE_GITLINK
                && entry.flags & ASSUME_VALID == 0
                && !outside.holds(name)
                && std::fs::symlink_metadata(workdir.join(name))
                    .is_ok_and(|meta| !super::refresh::is_settled(txn, &entry, &meta))
        })
    });
    names.into_iter().map(String::into_bytes).collect()
}

/// `advice.updateSparsePath`, as [`advice_setting`].
fn sparse_advice(repo: &Repository) -> Option<bool> {
    let config = repo.config().ok()?;
    crate::config_value::flag(&config, "advice.updatesparsepath").ok().flatten()
}

/// `advice.addIgnoredFile`: off when it is a false boolean, `Some(true)` when it is set to true (Git then does not
/// add its "Disable this message" line), `None` when it is not set (Git hints, and says how to turn the hint off).
fn advice_setting(repo: &Repository) -> Option<bool> {
    repo.config().and_then(|config| config.get_bool("advice.addignoredfile")).ok()
}

/// Git's pathspec check of `git add`: a path with a symbolic link among its folders is refused, nothing is staged.
fn refuse_beyond_link(workdir: &Path, paths: &[String]) -> Result<()> {
    // (each folder is looked at once, not once for every file in it)
    let mut looked_at: HashSet<&str> = HashSet::new();
    let mut in_folders =
        paths.iter().filter(|path| path.rsplit_once('/').is_some_and(|(folder, _)| looked_at.insert(folder)));
    match in_folders.find(|path| leading_link(workdir, path).is_some()) {
        Some(path) => Err(git_error(format!("fatal: pathspec '{path}' is beyond a symbolic link"), 128)),
        None => Ok(()),
    }
}

/// As with `git add`, a path below a submodule pointer of the index is refused, nothing is staged.
fn refuse_inside_submodule(index: &Index, paths: &[String]) -> Result<()> {
    for path in paths {
        for (at, _) in path.match_indices('/') {
            let folder = &path[..at];
            if entries_named(index, folder).iter().any(|entry| entry.mode == MODE_GITLINK) {
                return Err(git_error(format!("fatal: Pathspec '{path}' is in submodule '{folder}'"), 128));
            }
        }
    }
    Ok(())
}

/// Whether a folder above `path` is another repository whose files the index does not hold. `known`: the answers for the folders
/// of the paths before it.
fn inside_untracked_repository<'p>(
    index: &Index,
    workdir: &Path,
    path: &'p str,
    known: &mut HashMap<&'p str, bool>,
) -> bool {
    path.match_indices('/').any(|(at, _)| {
        let folder = &path[..at];
        *known
            .entry(folder)
            .or_insert_with(|| is_embedded_repository(workdir, folder) && paths_under(index, folder).is_empty())
    })
}

fn no_match(path: &str) -> anyhow::Error {
    git_error(format!("fatal: pathspec '{path}' did not match any files"), 128)
}

/// The folders above `path`, from the top down to the last one that is there.
fn folders_still_there(workdir: &Path, path: &str) -> impl Iterator<Item = String> {
    let is_there = move |folder: &String| stands_at(workdir, &workdir.join(folder)) == Stands::Folder;
    ancestor_folders(path).into_iter().take_while(is_there)
}

fn is_embedded_repository(workdir: &Path, path: &str) -> bool {
    let inner = workdir.join(path);
    stands_at(workdir, &inner) == Stands::Folder && other_repository::is_at(&inner)
}

/// Whether Git's rules ignore each of `paths`, by lane A's reader (never libgit2's, which mishandles `!` rules): one
/// call reads the rule files once. The index it reads is the one on disk, which is the one `txn` holds locked and has
/// not changed yet. A path it cannot decide is refused by name.
fn ignored_by_git(
    git: &Git,
    location: &RepositoryLocation,
    txn: &IndexTxn,
    operation: &str,
    paths: &[&str],
) -> Result<Vec<bool>> {
    Rules::new(git, location, &txn.repo).ignored(operation, paths)
}

/// The index as the attribute reader asks about it while `git add` goes through its files: the `.gitattributes` files
/// that this call has already staged for deletion are gone.
struct StagedView<'a> {
    inner: IndexView<'a>,
    removed: std::cell::RefCell<HashSet<String>>,
}

impl IndexBlobs for StagedView<'_> {
    fn attribute_blob(&self, path: &str) -> std::result::Result<IndexBlob, Decline> {
        if self.removed.borrow().contains(path) {
            return Ok(IndexBlob::Removed);
        }
        self.inner.attribute_blob(path)
    }
}

/// The ignore rules of the checkout for all questions of one call: they are read when the first is asked.
struct Rules<'a> {
    git: &'a Git,
    location: &'a RepositoryLocation,
    repo: &'a Repository,
    setup: std::cell::OnceCell<std::result::Result<IgnoreSetup, Decline>>,
}

impl<'a> Rules<'a> {
    fn new(git: &'a Git, location: &'a RepositoryLocation, repo: &'a Repository) -> Self {
        Rules { git, location, repo, setup: Default::default() }
    }

    fn setup(&self) -> std::result::Result<&IgnoreSetup, &Decline> {
        self.setup.get_or_init(|| IgnoreSetup::of(self.git, self.location, self.repo)).as_ref()
    }

    /// [`ignored_by_git`]
    fn ignored(&self, operation: &str, paths: &[&str]) -> Result<Vec<bool>> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let undecided = |path: &str, reason: &str| {
            unsupported_error(
                operation.to_string(),
                format!("whether Git ignores {path} cannot be decided here ({reason}); nothing was changed"),
            )
        };
        let setup = self.setup().map_err(|decline| undecided(paths[0], &decline.to_string()))?;
        let answer = |(answer, path): (IgnoreAnswer, &&str)| match answer {
            IgnoreAnswer::Ignored => Ok(true),
            IgnoreAnswer::NotIgnored => Ok(false),
            IgnoreAnswer::CannotTell(reason) => Err(undecided(path, &reason)),
        };
        setup.answers(paths).into_iter().zip(paths).map(answer).collect()
    }
}

/// `a/`, `a/b/` for `a/b/c`: the folders above a path, topmost first.
fn ancestor_folders(path: &str) -> Vec<String> {
    path.match_indices('/').map(|(at, _)| path[..=at].to_string()).collect()
}

fn plan_stage(
    git: &Git,
    location: &RepositoryLocation,
    txn: &IndexTxn,
    workdir: &Path,
    paths: &[String],
    cancel: &Cancel,
) -> Result<StagePlan> {
    let mut plan = StagePlan::default();
    let rules = Rules::new(git, location, &txn.repo);
    let outside = Outside { rules: SparseRules::read(&txn.repo, STAGE)?, index: &txn.index };
    // Files that the index has under a name that differs only in capitals.
    let mut tracked_as_another: HashSet<&str> = HashSet::new();
    // (made when the first folder is met, and used for all of them)
    let tracked = std::cell::OnceCell::new();
    let compared = std::cell::OnceCell::new();
    // Another repository that a path of the request goes into: Git stages nothing for it, not even its pointer.
    let above: HashSet<&str> =
        paths.iter().flat_map(|path| path.match_indices('/').map(move |(at, _)| &path[..at])).collect();
    let is_entered =
        |folder: &&str| is_embedded_repository(workdir, folder) && paths_under(&txn.index, folder).is_empty();
    let entered: HashSet<&str> = above.into_iter().filter(is_entered).collect();
    // What Git's rules are asked about, all at once: the files the index does not know, the folders named, and the
    // folders above each of them (Git reports the topmost ignored folder, not the file inside it).
    let mut asked: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for (position, path) in paths.iter().enumerate() {
        if position % CANCEL_EVERY == 0 {
            cancel.check()?;
        }
        let Ok(meta) = std::fs::symlink_metadata(workdir.join(path)) else {
            // A path that is gone: Git still walks the folders above it that exist.
            asked.extend(folders_still_there(workdir, path));
            continue;
        };
        if super::leading_link::is_folder(&workdir.join(path), &meta) {
            asked.insert(format!("{path}/"));
        } else if entries_named(&txn.index, path).is_empty() {
            if txn.has_in_other_capitals(path).map_err(|e| super::fatal(&e))? {
                tracked_as_another.insert(path);
            } else {
                asked.insert(path.clone());
            }
        }
        // (a tracked file asks only about the folders above it: Git names an ignored one even then)
        for folder in ancestor_folders(path) {
            asked.insert(folder);
        }
    }
    let asked: Vec<String> = asked.into_iter().collect();
    let asked_refs: Vec<&str> = asked.iter().map(String::as_str).collect();
    let answers: std::collections::HashMap<&str, bool> =
        asked_refs.iter().copied().zip(rules.ignored(STAGE, &asked_refs)?).collect();
    // The name Git reports for a named path: the topmost folder above it (or the folder itself) that its rules
    // exclude, even when the index holds files in it; else, for an untracked file the rules ignore, the file itself.
    let reported = |path: &str, folder: bool| -> Option<String> {
        let own = if folder { format!("{path}/") } else { path.to_string() };
        let top = ancestor_folders(path)
            .into_iter()
            .chain(folder.then(|| own.clone()))
            .find(|dir| answers.get(dir.as_str()).copied().unwrap_or(false));
        let found = match top {
            Some(dir) => Some(dir.trim_end_matches('/').to_string()),
            None if !folder && answers.get(own.as_str()).copied().unwrap_or(false) => Some(path.to_string()),
            None => None,
        };
        // Git walks the names the disk has: a path spelled in another case (a folder `d` that is `D` on a
        // case-insensitive disk) is not walked as it was spelled, so nothing is reported for it.
        found.filter(|_| spelled_as_on_disk(workdir, path))
    };
    let mut repositories: HashMap<&str, bool> = HashMap::new();
    for (position, path) in paths.iter().enumerate() {
        if position % CANCEL_EVERY == 0 {
            cancel.check()?;
        }
        // Another repository that the index does not track is not part of this one: Git stages nothing below it.
        if inside_untracked_repository(&txn.index, workdir, path, &mut repositories) {
            continue;
        }
        let named = entries_named(&txn.index, path);
        if named.iter().any(|entry| entry.flags_extended & SKIP_WORKTREE != 0 && entry_stage(entry) != 0) {
            return Err(unsupported_error(
                STAGE,
                format!("{path} is in conflict and marked skip-worktree; nothing was changed"),
            ));
        }
        let before = plan.lengths();
        match std::fs::symlink_metadata(workdir.join(path)) {
            Ok(meta)
                if super::leading_link::is_folder(&workdir.join(path), &meta)
                    && entered.contains(path.as_str())
                    && is_embedded_repository(workdir, path) =>
            {
                // (its files are not staged either: see `inside_untracked_repository`; an ignore rule that matches the
                // folder is still reported)
                plan.ignored.extend(reported(path, true));
            }
            Ok(meta) if super::leading_link::is_folder(&workdir.join(path), &meta) => {
                // An ignored folder is named in Git's hint, and what is tracked in it is still staged.
                plan.ignored.extend(reported(path, true));
                let setup = rules.setup().map_err(|decline| undecided_rules(path, decline))?;
                let tracked = tracked.get_or_init(|| setup.tracked().naming_closed_folders());
                if compared.get().is_none() {
                    // (another repository is not looked into)
                    let is_folder = |path: &&str| {
                        let full = workdir.join(path);
                        std::fs::symlink_metadata(&full).is_ok_and(|meta| super::leading_link::is_folder(&full, &meta))
                            && !is_embedded_repository(workdir, path)
                    };
                    let folders: Vec<&str> = paths.iter().map(String::as_str).filter(is_folder).collect();
                    // (an empty list would ask about everything)
                    let _ = compared.set(if folders.is_empty() {
                        Compared { rows: Vec::new(), fold: false }
                    } else {
                        Compared::read(&txn.repo, &folders, txn.settings.ignorecase)?
                    });
                }
                let compared = compared.get().expect("it was read just now");
                plan_folder(&rules, setup, tracked, compared, txn, workdir, path, &named, &mut plan, cancel)?
            }
            Ok(meta) if crate::native_ignore::is_special(&meta.file_type()) => {
                // (a new one is passed over, as is a file Git is told not to look at)
                if named.iter().any(|entry| entry.flags & ASSUME_VALID == 0) {
                    plan.special.push(path.clone());
                }
                continue;
            }
            Ok(_) => {
                // Git matches the path as it was spelled, so a tracked file asked for in another case is left alone.
                if tracked_as_another.contains(path.as_str()) {
                    continue;
                }
                let hint = reported(path, false);
                let own_ignored = named.is_empty() && answers.get(path.as_str()).copied().unwrap_or(false);
                plan.ignored.extend(hint);
                if !own_ignored {
                    plan.adds.push(path.clone());
                    plan.replaced.extend(paths_under(&txn.index, path));
                } else {
                    // The file itself is left out, but what the index holds below the name is gone from the disk: Git
                    // stages those deletions (as it does for every other path that no longer exists).
                    plan.replaced.extend(
                        paths_under(&txn.index, path).into_iter().filter(|name| !is_skip_worktree(&txn.index, name)),
                    );
                }
            }
            Err(e) if crate::not_there::is_absent(&e) => {
                let below = paths_under(&txn.index, path);
                if named.is_empty() && below.is_empty() {
                    return Err(no_match(path));
                }
                plan.ignored.extend(reported(path, false));
                if !named.is_empty() {
                    plan.deletes.push(path.clone());
                }
                plan.deletes.extend(below);
            }
            Err(e) => return Err(git_error(format!("fatal: unable to stat '{path}': {e}"), 128)),
        }
        outside.leave_out(&mut plan, before, path)?;
        if !outside.rules.is_off() {
            plan.entered.extend(entered_files(txn, workdir, &outside, path));
        }
    }
    match plan.special.iter().min() {
        Some(first) => Err(cannot_add(first)), // (Git goes through the index in its order)
        None => Ok(plan),
    }
}

/// Whether `path` is not spelled on the disk in another case than written here (only a case-insensitive disk can say
/// no); a part that is not there at all passes.
fn spelled_as_on_disk(workdir: &Path, path: &str) -> bool {
    let mut folder = workdir.to_path_buf();
    for part in path.split('/') {
        let Ok(entries) = std::fs::read_dir(&folder) else { return true };
        let names: Vec<_> = entries.flatten().map(|entry| entry.file_name()).collect();
        if names.iter().any(|name| name.to_str() == Some(part)) {
            folder.push(part);
            continue;
        }
        // Not there at all (a deleted file) is not a spelling question; there in another case is.
        return !names.iter().any(|name| name.to_string_lossy().to_lowercase() == part.to_lowercase());
    }
    true
}

fn undecided_rules(path: &str, decline: &Decline) -> anyhow::Error {
    unsupported_error(STAGE, format!("{path}: {decline}; nothing was changed"))
}

/// What libgit2 says of the tracked files of the folders that an action names.
struct Compared {
    /// Path as it is compared (small letters with `core.ignoreCase`), path, answer: sorted.
    rows: Vec<(String, String, Status)>,
    fold: bool,
}

impl Compared {
    /// One look for all `folders`, because each goes through the whole index. HEAD is not asked about.
    fn read(repo: &Repository, folders: &[&str], fold: bool) -> Result<Compared> {
        let mut options = StatusOptions::new();
        options
            .show(git2::StatusShow::Workdir)
            .include_untracked(false)
            .include_ignored(false)
            .include_unmodified(false)
            .renames_index_to_workdir(false)
            .disable_pathspec_match(true);
        for folder in folders {
            options.pathspec(*folder).map_err(|e| super::fatal(&e))?;
        }
        let statuses = repo.statuses(Some(&mut options)).map_err(|e| super::fatal(&e))?;
        let row = |entry: git2::StatusEntry<'_>| {
            let path = entry.path().ok()?.to_string();
            Some((Compared::key(&path, fold), path, entry.status()))
        };
        let mut rows: Vec<_> = statuses.iter().filter_map(row).collect();
        rows.sort_by(|left, right| left.0.cmp(&right.0));
        Ok(Compared { rows, fold })
    }

    fn key(path: &str, fold: bool) -> String {
        if fold { path.to_ascii_lowercase() } else { path.to_string() }
    }

    /// The answers for `folder` itself and for what is below it.
    fn of(&self, folder: &str) -> impl Iterator<Item = (&str, Status)> {
        let itself = Compared::key(folder, self.fold);
        let below = format!("{itself}/");
        let from = |name: &str| self.rows.partition_point(|row| row.0.as_str() < name);
        let own = self.rows[from(&itself)..].iter().take_while(move |row| row.0 == itself);
        let inside = self.rows[from(&below)..].iter().take_while(move |row| row.0.starts_with(&below));
        own.chain(inside).map(|(_, path, status)| (path.as_str(), *status))
    }
}

/// A folder given by name: its own repository becomes a pointer; otherwise what changed below it.
#[allow(clippy::too_many_arguments)]
fn plan_folder(
    rules: &Rules<'_>,
    setup: &IgnoreSetup,
    tracked: &Tracked<'_>,
    compared: &Compared,
    txn: &IndexTxn,
    workdir: &Path,
    path: &str,
    named: &[IndexEntry],
    plan: &mut StagePlan,
    cancel: &Cancel,
) -> Result<()> {
    let below = paths_under(&txn.index, path);
    if is_embedded_repository(workdir, path) {
        if !named.iter().all(|entry| entry.mode == MODE_GITLINK) || !below.is_empty() {
            return Err(unsupported_error(
                STAGE,
                format!("{path} is a repository and the index also has files of the same name; nothing was changed"),
            ));
        }
        plan.embedded.push(path.to_string());
        return Ok(());
    }
    // The new files are listed by Git's rules, as the status lists them; libgit2 compares the tracked ones.
    let new = setup.untracked_below(tracked, path).map_err(|decline| undecided_rules(path, &decline))?;
    let new = new.unwrap_or_default();
    plan.embedded.extend(new.nested.iter().map(|folder| folder.trim_end_matches('/').to_string()));
    // Git for Windows treats a junction as the folder it is and stages what is inside
    let mut inside = Vec::new();
    for (link, _) in &new.unread {
        let full = workdir.join(link);
        if std::fs::symlink_metadata(&full).is_ok_and(|meta| super::leading_link::is_folder(&full, &meta)) {
            junction_files(workdir, link, 0, &mut inside, plan);
        } else {
            plan.passed_over.push(format!("{link} (its name is not text)"));
        }
    }
    let both_spellings = crate::same_names::both_spellings();
    let accents = crate::same_names::both_accents();
    let closed = Closed::new(new.closed.iter().map(|(folder, _)| folder.as_str()), accents);
    plan.passed_over.extend(new.closed.iter().map(|(folder, reason)| format!("{folder}/ ({reason})")));
    let asked: Vec<&str> = inside.iter().map(String::as_str).collect();
    let answers = rules.ignored(STAGE, &asked)?;
    let mut adds = new.files;
    adds.extend(inside.into_iter().zip(answers).filter(|(_, ignored)| !ignored).map(|(file, _)| file));

    for (position, (found, status)) in compared.of(path).enumerate() {
        if position % CANCEL_EVERY == 0 {
            cancel.check()?;
        }
        // (nobody can say what a closed folder holds: its files are not deleted)
        if closed.holds(found) {
            continue;
        }
        let gone = status.contains(Status::WT_DELETED);
        let touched =
            status.intersects(Status::WT_MODIFIED | Status::WT_TYPECHANGE) || status.contains(Status::CONFLICTED);
        // (a link that leads nowhere is there)
        let is_there = || std::fs::symlink_metadata(workdir.join(found)).is_ok();
        if gone || (status.contains(Status::CONFLICTED) && !is_there()) {
            // a skip-worktree file is absent on purpose: it is not a deletion
            if is_skip_worktree(&txn.index, found) {
                continue;
            }
            match what_is_left(workdir, found, both_spellings) {
                Left::Nothing => plan.deletes.push(found.to_string()),
                Left::Special => plan.special.push(found.to_string()),
                Left::File => adds.push(found.to_string()),
                Left::Submodule => plan.embedded.push(found.to_string()),
            }
        } else if touched {
            adds.push(found.to_string());
        }
    }
    adds.sort();
    plan.adds.extend(adds);
    Ok(())
}

/// The folders that may not be opened. Each is named as it is listed, which on macOS can be another spelling of its accents than
/// the index has.
struct Closed {
    folders: HashSet<String>,
    both_accents: bool,
}

impl Closed {
    fn new<'a>(folders: impl Iterator<Item = &'a str>, both_accents: bool) -> Closed {
        Closed { folders: folders.map(|folder| spelled(folder, both_accents).into_owned()).collect(), both_accents }
    }

    /// Whether the file `path` is in one of them.
    fn holds(&self, path: &str) -> bool {
        if self.folders.is_empty() {
            return false;
        }
        let path = spelled(path, self.both_accents);
        path.match_indices('/').any(|(at, _)| self.folders.contains(&path[..at]))
    }
}

fn spelled(path: &str, both_accents: bool) -> std::borrow::Cow<'_, str> {
    if both_accents { crate::same_names::composed(path) } else { path.into() }
}

/// What stands at a path that libgit2 calls deleted.
#[derive(Debug, PartialEq)]
enum Left {
    /// Nothing, or a folder with files of its own.
    Nothing,
    /// A pipe, a socket or a device in the place of the file.
    Special,
    /// The file: the disk has it under another spelling (an accent, a capital), and libgit2 looks for the name in the
    /// folder's list.
    File,
    /// The same with a submodule.
    Submodule,
}

fn what_is_left(workdir: &Path, path: &str, both_spellings: bool) -> Left {
    match std::fs::symlink_metadata(workdir.join(path)) {
        Ok(there) if crate::native_ignore::is_special(&there.file_type()) => Left::Special,
        Ok(there) if both_spellings && !path.is_ascii() => match there.is_dir() {
            false => Left::File,
            true if is_embedded_repository(workdir, path) => Left::Submodule,
            true => Left::Nothing,
        },
        _ => Left::Nothing,
    }
}

/// The files below the junction `folder`, in order, as paths from the top of `workdir`: what Git for Windows lists when it
/// walks a junction like any folder. One with a repository of its own is a pointer (`plan.embedded`). A walk
/// stops 32 folders down, so a junction that leads back to a folder above it cannot run forever.
fn junction_files(workdir: &Path, folder: &str, depth: usize, found: &mut Vec<String>, plan: &mut StagePlan) {
    if depth > 32 {
        return;
    }
    let Ok(listing) = std::fs::read_dir(workdir.join(folder)) else { return };
    let mut names: Vec<String> = listing.filter_map(|entry| entry.ok()?.file_name().into_string().ok()).collect();
    names.sort();
    if other_repository::is_at(&workdir.join(folder)) {
        plan.embedded.push(folder.to_string());
        return;
    }
    names.retain(|name| name != ".git");
    for name in names {
        let path = format!("{folder}/{name}");
        let full = workdir.join(&path);
        match std::fs::symlink_metadata(&full) {
            Ok(meta) if meta.is_dir() || super::leading_link::is_folder(&full, &meta) => {
                junction_files(workdir, &path, depth + 1, found, plan)
            }
            Ok(_) => found.push(path),
            Err(_) => {}
        }
    }
}

/// A junction above a submodule, or in its place, is a folder for the files behind it, but no way to a submodule: the commit
/// that would be staged is that of another repository, while the patch shows the submodule as deleted. (A symbolic link above
/// it is refused before, as with Git.) A repository that is no submodule yet is staged as Git for Windows does.
fn refuse_submodules_behind_a_link(index: &Index, workdir: &Path, paths: &[String]) -> Result<()> {
    for path in paths {
        if entries_named(index, path).iter().any(|entry| entry.mode == MODE_GITLINK) {
            SubmoduleFolder::of(workdir, path)
                .map_err(|error| git_error(format!("{error:#}; nothing was changed"), 128))?;
        }
    }
    Ok(())
}

/// The repositories a pointer is staged for, opened before anything is written: one with other object names than this
/// repository is refused as Git refuses it.
fn open_embedded<'a>(workdir: &Path, ids: Format, paths: &'a [String]) -> Result<Vec<(&'a str, Repository)>> {
    let mut opened = Vec::with_capacity(paths.len());
    for path in paths {
        match other_repository::open_for_pointer(&workdir.join(path), ids) {
            Ok(Some(repository)) => {
                refuse_unreadable_head(path, &repository)?;
                opened.push((path.as_str(), repository));
            }
            Ok(None) => {
                return Err(git_error(
                    format!(
                        "error: cannot add a submodule of a different hash algorithm\nerror: unable to index file \
                         '{path}/'\nfatal: adding files failed"
                    ),
                    128,
                ));
            }
            Err(NotOpened::Format(format)) => {
                return Err(unsupported_error(
                    STAGE,
                    format!("the repository in {path} {}; nothing was changed", format.reason()),
                ));
            }
            Err(NotOpened::Untrusted(why)) => return Err(git_error(why, 128)),
            Err(NotOpened::Git(error)) => return Err(super::fatal(&error)),
        }
    }
    Ok(opened)
}

/// A HEAD in a table that cannot be read is said by name; Git says the same of it as of a branch without a commit.
fn refuse_unreadable_head(path: &str, inner: &Repository) -> Result<()> {
    if !crate::ref_store::has_tables(inner.commondir()) {
        return Ok(());
    }
    match inner.head() {
        Err(error) if !matches!(error.code(), git2::ErrorCode::UnbornBranch | git2::ErrorCode::NotFound) => {
            let reason = format!("the HEAD of the repository in {path} cannot be read ({})", error.message());
            Err(unsupported_error(STAGE, format!("{reason}; nothing was changed")))
        }
        _ => Ok(()),
    }
}

/// What `git add` records for a folder that is a repository: a pointer at its HEAD commit.
fn stage_pointer(txn: &mut IndexTxn, workdir: &Path, path: &str, inner: &Repository) -> Result<()> {
    let head = inner.head().and_then(|head| head.peel_to_commit()).map_err(|_| {
        // Git 2.56 adds the `unable to index file` line between the two
        git_error(
            format!(
                "error: '{path}/' does not have a commit checked out\nerror: unable to index file '{path}/'\nfatal: adding files failed"
            ),
            128,
        )
    })?;
    // Git records the folder's own stat data for a pointer (it changes nothing about what is staged).
    let entry = match std::fs::symlink_metadata(workdir.join(path)) {
        Ok(meta) => IndexEntry { mode: MODE_GITLINK, path: path.as_bytes().to_vec(), ..stat_entry(&meta, head.id()) },
        Err(_) => zero_entry(path, MODE_GITLINK, head.id()),
    };
    txn.index.add(&entry).map_err(|e| super::fatal(&e))
}

/// A file bigger than this is not held in memory for a conversion; one that Git does not convert is streamed whatever
/// its size.
const READ_LIMIT: u64 = 256 * 1024 * 1024;

/// Another thread stores files when there are so many for each.
const FILES_FOR_A_THREAD: usize = 10;

/// So many threads for so many files, and never more than `at_once`.
pub(super) fn threads_for(files: usize, at_once: usize) -> usize {
    match files / FILES_FOR_A_THREAD {
        0 | 1 => 1,
        threads => std::thread::available_parallelism().map_or(2, |n| n.get().max(2)).min(at_once).min(threads),
    }
}

/// The threads that still read files.
#[derive(Default)]
struct Readers {
    count: std::sync::Mutex<usize>,
    changed: std::sync::Condvar,
}

struct Reader<'a>(&'a Readers);

impl Readers {
    /// Before the thread takes its first file, and until it finds none.
    fn begin(&self) -> Reader<'_> {
        *self.count.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        Reader(self)
    }

    /// For a thread that found no file any more: until nobody has one. (Who begins after that finds none either.)
    fn wait(&self) {
        let count = self.count.lock().unwrap_or_else(|e| e.into_inner());
        let _none = self.changed.wait_while(count, |count| *count > 0).unwrap_or_else(|e| e.into_inner());
    }
}

/// (also after a panic, so that nobody waits for ever)
impl Drop for Reader<'_> {
    fn drop(&mut self) {
        *self.0.count.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
        self.0.changed.notify_all();
    }
}

/// Does `work` on this thread with its `own` store, or on several, each with a store of its own of the same `objects`. Those flush
/// and share what they write as this thread does.
pub(super) fn with_stores(
    objects: &super::Objects,
    own: &git2::Odb<'_>,
    threads: usize,
    work: impl Fn(&git2::Odb<'_>) + Sync,
) -> Result<()> {
    if threads == 1 {
        work(own);
        return Ok(());
    }
    let opened: Vec<git2::Odb<'_>> =
        (0..threads).map(|_| objects.open().map_err(|e| super::fatal(&e))).collect::<Result<_>>()?;
    let flushes = super::flush::here();
    let sharing = super::sharing::here();
    std::thread::scope(|scope| {
        let (work, sharing) = (&work, &sharing);
        for odb in opened {
            scope.spawn(move || {
                flushes.follow();
                sharing.follow();
                work(&odb);
            });
        }
    });
    Ok(())
}

/// What a worker made of one file: its object is stored, or the file is left to libgit2's `add_path` (a link, a
/// file that vanished, an assume-unchanged file: `stage` does nothing with that one).
enum Added {
    Stored(Stored, Box<std::fs::Metadata>),
    LeftToLibgit2,
}

impl Added {
    fn id(&self) -> Option<git2::Oid> {
        match self {
            Added::Stored(blob, _) => Some(blob.id()),
            Added::LeftToLibgit2 => None,
        }
    }
}

/// What the converter asks about the index's copy of a file: the content of the entry that `git add` would replace
/// (None when there is no regular file entry).
fn index_copy<'a>(
    odb: &'a git2::Odb<'_>,
    existing: Option<&'a IndexEntry>,
) -> impl FnMut() -> std::result::Result<Option<Vec<u8>>, String> + 'a {
    move || match existing.filter(|entry| entry.mode & 0o170000 == 0o100000) {
        None => Ok(None),
        Some(entry) => super::find_blob(odb, entry.id)
            .map(|blob| Some(blob.data().to_vec()))
            .map_err(|e| format!("the index's copy could not be read ({})", e.message())),
    }
}

/// A stop of the converter as the error of the operation: Git's sentence for `core.safecrlf=true`.
fn stopped_error(stopped: Stopped) -> anyhow::Error {
    match stopped {
        Stopped::Safecrlf(sentence) => git_error(format!("fatal: {sentence}"), 128),
        Stopped::Cannot(reason) => anyhow::anyhow!(reason),
    }
}

/// How `git add` tells from a file's data alone that its content is the entry's.
#[cfg_attr(not(unix), allow(dead_code, reason = "Windows has neither a change time nor an executable bit"))]
struct Looks {
    /// The change time counts (`core.trustctime`, and not `core.checkStat=minimal`).
    change_time: bool,
    /// The executable bit counts (`core.filemode`).
    executable: bool,
    /// The second the index was written in: a file of that second or later is read.
    index: Option<i32>,
}

/// A time as an entry of the index has it.
fn whole_seconds(time: std::io::Result<std::time::SystemTime>) -> Option<i32> {
    Some(time.ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i32)
}

impl Looks {
    fn of(txn: &IndexTxn, operation: &str) -> Result<Looks> {
        let config = txn.repo.config().map_err(|e| super::fatal(&e))?;
        let unusable = |value: crate::config_value::Unusable| value.unsupported(operation);
        let trusted = crate::config_value::flag(&config, "core.trustctime").map_err(unusable)? != Some(false);
        let check = crate::config_value::text(&config, "core.checkstat").map_err(unusable)?;
        let minimal = check.is_some_and(|value| value.eq_ignore_ascii_case("minimal"));
        let written = std::fs::metadata(txn.repo.path().join("index")).and_then(|meta| meta.modified());
        Ok(Looks { change_time: trusted && !minimal, executable: txn.settings.filemode, index: whole_seconds(written) })
    }

    /// Whether `git add` reads the content of a file: not of a link, of one that is marked, or of one that looks as its entry
    /// says and is older than the index (`tests/native_staging/attributes_gone.rs`).
    fn is_read(&self, txn: &IndexTxn, workdir: &Path, path: &str) -> bool {
        let Ok(meta) = std::fs::symlink_metadata(workdir.join(path)) else { return false };
        if !meta.is_file() {
            return false;
        }
        // (an unmerged file has no such entry, and is read)
        let Some(entry) = txn.index.get_path(Path::new(path), 0) else { return true };
        if entry.flags & ASSUME_VALID != 0 || entry.flags_extended & SKIP_WORKTREE != 0 {
            return false;
        }
        #[cfg(unix)]
        let looks_other = {
            use std::os::unix::fs::MetadataExt;
            self.change_time && meta.ctime() as i32 != entry.ctime.seconds()
                || self.executable && (meta.mode() & 0o100 != 0) != (entry.mode & 0o100 != 0)
        };
        #[cfg(not(unix))]
        let looks_other = false;
        looks_other
            || meta.len() as u32 != entry.file_size
            || whole_seconds(meta.modified()) != Some(entry.mtime.seconds())
            || self.index.is_none_or(|index| index <= entry.mtime.seconds())
    }
}

/// What is done to each file on its way into the index. `order` is the order in which the attributes are asked for: a file with
/// its place among the `count` answers, or a path that is staged as deleted at that moment.
#[allow(clippy::too_many_arguments)]
fn plans_in_order(
    names: &ConversionNames,
    operation: &str,
    txn: &IndexTxn,
    workdir: &Path,
    view: &StagedView,
    order: &[(&str, Option<usize>)],
    count: usize,
    cancel: &Cancel,
) -> Result<Vec<Way>> {
    let mut plans: Vec<Option<Way>> = vec![None; count];
    // folders whose `.gitattributes` was deleted while its rules may still hold
    let mut left: Vec<String> = Vec::new();
    let mut looks: Option<Looks> = None;
    for (position, (path, at)) in order.iter().enumerate() {
        if position % CANCEL_EVERY == 0 {
            cancel.check()?;
        }
        let Some(at) = at else {
            if file_name(path) == ".gitattributes" {
                view.removed.borrow_mut().insert(path.to_string());
                // (nothing is outside the top folder)
                left.extend(path.rsplit_once('/').map(|(folder, _)| folder.to_string()));
            }
            continue;
        };
        let below = |folder: &str| path.strip_prefix(folder).is_some_and(|rest| rest.starts_with('/'));
        if left.iter().any(|folder| !below(folder)) && {
            if looks.is_none() {
                looks = Some(Looks::of(txn, operation)?);
            }
            looks.as_ref().is_some_and(|looks| looks.is_read(txn, workdir, path))
        } {
            left.iter().filter(|folder| !below(folder)).for_each(|folder| names.forget(folder));
            left.retain(|folder| below(folder));
        }
        let conversion = names.way(operation, workdir, path, view)?;
        if let Some(slot) = plans.get_mut(*at) {
            *slot = Some(conversion);
        }
    }
    Ok(plans.into_iter().map(|plan| plan.expect("every file has its place in the order")).collect())
}

/// The `.gitattributes` files a stash asks where the working folder has none.
#[derive(Clone, Copy)]
pub(crate) enum StashRules<'a> {
    /// Those of the index, without these that are deleted in the same step, each at its turn by path.
    IndexWithout(&'a [&'a str]),
    /// None: the untracked files go into an index of their own.
    None,
}

/// Git's words for a pipe, a socket or a device in the place of a tracked file.
fn cannot_add(path: &str) -> anyhow::Error {
    let reason = "can only add regular files, symbolic links or git-directories";
    git_error(format!("error: {path}: {reason}\nfatal: updating files failed"), 128)
}

/// How the contents of a write are stored.
struct Store<'a> {
    /// What is known of those that are there already.
    known: Option<Known>,
    /// Where the new ones go, if not into files of their own.
    pack: Option<ObjectPack<'a>>,
}

impl Store<'_> {
    const FILES: Store<'static> = Store { known: None, pack: None };

    /// Stores the blob `content`. One that is there already is made young instead (its file or its pack), so that a `git prune`
    /// or `git gc` before the index names it leaves it (test `an_old_object_that_is_staged_is_young_again`).
    fn take(&self, odb: &git2::Odb<'_>, content: &[u8]) -> Result<Stored> {
        let blob = match &self.pack {
            Some(pack) => pack.add(odb, content)?,
            None => Stored::write(odb, content).map_err(|e| super::fatal(&e))?,
        };
        self.known.as_ref().inspect(|known| known.learn(odb, blob, content));
        Ok(blob)
    }
}

/// Reads `path`, converts it as Git does and stores the blob (unless it is there). A file that Git does not convert
/// is streamed into the object store without being held.
#[allow(clippy::too_many_arguments)]
fn store_file(
    odb: &git2::Odb<'_>,
    store: &Store<'_>,
    workdir: &Path,
    path: &str,
    plan: Plan,
    existing: Option<&IndexEntry>,
    left: bool,
    converter: &Converter,
    cancel: &Cancel,
) -> Result<Added> {
    if left {
        return Ok(Added::LeftToLibgit2);
    }
    let full = workdir.join(path);
    let Ok(meta) = std::fs::symlink_metadata(&full) else { return Ok(Added::LeftToLibgit2) };
    if crate::native_ignore::is_special(&meta.file_type()) {
        return Err(cannot_add(path)); // (libgit2 would open it)
    }
    if !meta.is_file() {
        return Ok(Added::LeftToLibgit2);
    }
    if meta.len() > READ_LIMIT {
        if !plan.is_identity() {
            return Err(unsupported_error(
                STAGE.to_string(),
                format!(
                    "{} is larger than {} MiB and Git converts its content (line ends or $Id$), which this engine does not do \
                     for a file that large yet; nothing was changed",
                    file_name(path),
                    READ_LIMIT / (1024 * 1024)
                ),
            ));
        }
        let id = stream_blob(odb, &full, meta.len(), cancel)?;
        return Ok(Added::Stored(id.into(), Box::new(meta)));
    }
    let bytes = match crate::plain_file::read(&full) {
        Ok(bytes) => bytes,
        Err(error) if crate::plain_file::is_other_kind(&error) => return Err(cannot_add(path)),
        Err(_) => return Ok(Added::LeftToLibgit2),
    };
    let id = store_content(odb, store, path, plan, bytes, existing, converter)?;
    Ok(Added::Stored(id, Box::new(meta)))
}

/// Converts `bytes`, the content of `path`, and stores the blob.
fn store_content(
    odb: &git2::Odb<'_>,
    store: &Store<'_>,
    path: &str,
    plan: Plan,
    bytes: Vec<u8>,
    existing: Option<&IndexEntry>,
    converter: &Converter,
) -> Result<Stored> {
    let content = converter.to_git(plan, path, bytes, &mut index_copy(odb, existing)).map_err(stopped_error)?;
    store.take(odb, &content)
}

/// What Git LFS makes of `file`, as far as the line ends of it go: the answer to `core.safecrlf` before anything is stored.
fn pointer_ahead(file: &Path, size: u64) -> Option<Vec<u8>> {
    if size <= pointer::LIMIT as u64 {
        let content = crate::plain_file::read(file).ok()?;
        if content.is_empty() || pointer::decode(&content).is_some() {
            return Some(content);
        }
    }
    Some(pointer::text(&digest::of(b""), size).into_bytes())
}

/// The blob of a large file that is stored as it is: copied in pieces, never held.
///
/// While it is compressed, another thread reads it and looks whether its content is there: that takes much less time, and ends
/// the writing. (Git looks first, up to its `core.bigFileThreshold`; a new file would wait for it.) What is there is made
/// young.
///
/// Each of the two names only what it has read itself, and that is whole in the store: what the look found there, or what was
/// written. So the file may change meanwhile. The look is over when this returns or panics: the file is not open then. (Tests:
/// `native_large_contents`.)
fn stream_blob(odb: &git2::Odb<'_>, file: &Path, len: u64, cancel: &Cancel) -> Result<git2::Oid> {
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicBool, Ordering};
    let look = |stops: &dyn Fn() -> bool| -> Result<Option<git2::Oid>> {
        let mut input = crate::plain_file::open(file)?;
        let mut read = |buffer: &mut [u8]| if stops() { Ok(0) } else { input.read(buffer) };
        Ok(odb.freshen_content(ObjectType::Blob, len, &mut read).map_err(|e| super::fatal(&e))??)
    };
    // (the store could not take it, as on a full disk)
    let is_stuck = std::cell::Cell::new(false);
    let stuck = |error: anyhow::Error| {
        is_stuck.set(true);
        error
    };
    let write = |there: &dyn Fn() -> Option<git2::Oid>| -> Result<git2::Oid> {
        let mut input = crate::plain_file::open(file)?;
        let mut writer = odb.writer(len as usize, ObjectType::Blob).map_err(|e| stuck(super::fatal(&e)))?;
        let mut buffer = vec![0u8; 1024 * 1024];
        let mut left = len;
        let changed = || git_error(format!("fatal: '{}' changed while it was read", file.display()), 128);
        loop {
            cancel.check()?;
            if let Some(id) = there() {
                return Ok(id);
            }
            let count = input.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            left = left.checked_sub(count as u64).ok_or_else(changed)?;
            writer.write_all(&buffer[..count]).map_err(|e| stuck(git_error(format!("fatal: {e}"), 128)))?;
        }
        if left > 0 {
            return Err(changed());
        }
        writer.finalize().map_err(|e| stuck(super::fatal(&e)))
    };
    if super::failpoint_armed() {
        // (a test, which wants one after the other)
        super::failpoint("stage:hash")?;
        let there = look(&|| cancel.is_cancelled())?;
        cancel.check()?;
        if let Some(id) = there {
            super::failpoint("stage:found")?;
            return Ok(id);
        }
        super::failpoint("stage:write")?;
        return write(&|| None);
    }
    struct Over<'a>(&'a AtomicBool);
    impl Drop for Over<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }
    let (is_over, found) = (AtomicBool::new(false), std::sync::OnceLock::new());
    std::thread::scope(|scope| {
        let _over = Over(&is_over); // (also after a panic: the scope waits for the thread)
        // (what goes wrong there, or no thread to be had, leaves it to the writing)
        let looking = std::thread::Builder::new().spawn_scoped(scope, || {
            if let Ok(Some(id)) = look(&|| is_over.load(Ordering::Relaxed) || cancel.is_cancelled()) {
                let _ = found.set(id);
            }
        });
        let written = write(&|| found.get().copied());
        if written.is_err() && is_stuck.get() {
            // (a content that is there needs no room: as with Git, which looks first)
            let _ = looking.map(|thread| thread.join());
            cancel.check()?;
            if let Some(id) = found.get() {
                return Ok(*id);
            }
        }
        written
    })
}

/// Adds the files of `paths`: each is read, converted as Git does and its blob stored by a few worker threads (what
/// takes the time is the file system: each object is a new file); then the entries are made one after the other, with
/// the file's own stat data. What a worker does not do itself (a link, a vanished file) is left to libgit2's
/// `add_path`. An error is the first one in the order of `paths`, as the one Git stops at; nothing is staged then (the
/// index is only written by `finish`).
///
/// The contents of Git LFS files go first, all of them into the store (`large`), and only then the pointers.
#[allow(clippy::too_many_arguments)]
fn add_files(
    txn: &mut IndexTxn,
    operation: &str,
    workdir: &Path,
    paths: &[String],
    plans: &[Way],
    converter: &Converter,
    (storing, large): (&Storing, Option<Entering>),
    cancel: &Cancel,
) -> Result<()> {
    let trace = std::env::var_os("SGD_CORE_TRACE").is_some();
    let started = std::time::Instant::now();
    let pack = (storing.packs && paths.len() >= object_pack::AT_LEAST).then(|| ObjectPack::new(&txn.repo, cancel));
    let store = Store { known: txn.known_objects(), pack: pack.transpose()? };
    // The safecrlf check is made beforehand for the files Git would look at, so the workers only convert.
    let converter = converter.without_safecrlf();
    let jobs: Vec<(Option<IndexEntry>, bool)> = paths
        .iter()
        .map(|path| {
            let named = entries_named(&txn.index, path);
            // An assume-unchanged file is not even looked at. A conflicted path is read like any other, and the entry
            // that Git compares with is stage 2 ("ours") when there is no stage 0.
            let assumed = named.iter().any(|entry| entry.flags & ASSUME_VALID != 0);
            let chosen = named
                .iter()
                .position(|entry| entry_stage(entry) == 0)
                .or_else(|| named.iter().position(|entry| entry_stage(entry) >= 2));
            let existing = chosen.and_then(|at| named.into_iter().nth(at));
            (existing, assumed)
        })
        .collect();
    let results: Vec<std::sync::Mutex<Option<Result<Added>>>> =
        paths.iter().map(|_| std::sync::Mutex::new(None)).collect();
    // (the content of an assume-unchanged file is not read)
    let is_large = |at: usize| matches!(plans[at], Way::Large(_)) && !jobs[at].1;
    if let Some(entering) = large {
        let of_large: Vec<usize> = (0..paths.len()).filter(|at| is_large(*at)).collect();
        let names: Vec<&str> = of_large.iter().map(|at| paths[*at].as_str()).collect();
        let entered = entering.all(workdir, &names, storing.progress)?;
        storing.is_used.set(!of_large.is_empty());
        storing.reading.knows(&entering.arrived());
        cancel.check()?;
        for (at, entered) in of_large.into_iter().zip(entered) {
            let (Way::AsGit(plan) | Way::Large(plan)) = plans[at];
            let Entered { blob, meta, is_extended } = entered;
            if is_extended && !storing.takes_extended {
                return Err(unsupported_error(
                    operation.to_string(),
                    format!(
                        "Git LFS: the pointer in {} names an extension, a program that is not run, so the file could not be \
                         brought back; nothing was changed",
                        paths[at]
                    ),
                ));
            }
            let odb = txn.repo.odb().map_err(|e| super::fatal(&e))?;
            let existing = jobs[at].0.as_ref();
            let id = store_content(&odb, &store, &paths[at], plan, blob, existing, &converter)?;
            *results[at].lock().unwrap_or_else(|e| e.into_inner()) = Some(Ok(Added::Stored(id, Box::new(meta))));
        }
    }
    let at_once = if store.pack.is_some() { object_pack::AT_ONCE } else { STORING_AT_ONCE };
    let workers = threads_for(paths.len(), at_once);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let (readers, has_failed) = (Readers::default(), std::sync::atomic::AtomicBool::new(false));
    let read = |odb: &git2::Odb<'_>| {
        let _reader = readers.begin();
        loop {
            let at = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if at >= paths.len() {
                return;
            }
            if is_large(at) {
                continue;
            }
            let (Way::AsGit(plan) | Way::Large(plan)) = plans[at];
            let outcome = cancel.check().map_err(anyhow::Error::from).and_then(|()| {
                let (existing, is_left) = (jobs[at].0.as_ref(), jobs[at].1);
                store_file(odb, &store, workdir, &paths[at], plan, existing, is_left, &converter, cancel)
            });
            let failed = outcome.is_err();
            *results[at].lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome);
            if failed {
                // the first error in the order of the paths decides: later files need not be read
                has_failed.store(true, std::sync::atomic::Ordering::Relaxed);
                next.store(paths.len(), std::sync::atomic::Ordering::Relaxed);
            }
        }
    };
    let ids = || {
        let id = |slot: &std::sync::Mutex<Option<Result<Added>>>| {
            slot.lock().unwrap_or_else(|e| e.into_inner()).iter().flatten().find_map(Added::id)
        };
        results.iter().filter_map(id).collect()
    };
    let work = |odb: &git2::Odb<'_>| {
        read(odb);
        if let Some(pack) = &store.pack {
            readers.wait();
            // (nothing is written when one of them could not be read)
            if !has_failed.load(std::sync::atomic::Ordering::Relaxed) {
                pack.settle(odb, ids);
            }
        }
    };
    let odb = txn.repo.odb().map_err(|e| super::fatal(&e))?;
    with_stores(&super::Objects::of(&txn.repo), &odb, workers, work)?;
    if trace {
        eprintln!("stage: objects stored by {workers} workers at {:.0} ms", started.elapsed().as_secs_f64() * 1000.0);
    }
    let is_packing = store.pack.is_some();
    let mut packs = None;
    if let Some(pack) = store.pack {
        let failed = results.iter().find_map(|slot| {
            slot.lock().unwrap_or_else(|e| e.into_inner()).take_if(|outcome| outcome.is_err()).and_then(Result::err)
        });
        failed.map_or(Ok(()), Err)?;
        packs = pack.finish(&odb)?;
    }
    drop(odb);
    let are_files = is_packing && packs.is_none();
    if is_packing {
        txn.keep_packs(packs);
    }
    for (position, (path, slot)) in paths.iter().zip(&results).enumerate() {
        if position % CANCEL_EVERY == 0 {
            cancel.check()?;
        }
        match slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
            Some(Err(error)) => return Err(error),
            Some(Ok(Added::Stored(id, meta))) => {
                let id = if are_files { id.in_a_file() } else { id };
                txn.stage_stored(path, id, &meta).map_err(|e| super::fatal(&e))?;
            }
            Some(Ok(Added::LeftToLibgit2)) | None => {
                txn.stage(path).map_err(|e| super::fatal(&e))?;
            }
        }
    }
    Ok(())
}

/// The adds that `core.safecrlf=true` makes Git refuse (the first, in the order Git adds them), as Git's own error. Git
/// does not look at a file whose stat data match the index: only what would really be staged is checked.
fn refuse_irreversible(
    txn: &IndexTxn,
    workdir: &Path,
    paths: &[String],
    plans: &[Way],
    converter: &Converter,
    cancel: &Cancel,
) -> Result<()> {
    if converter.safecrlf != SafeCrlf::Die {
        return Ok(());
    }
    let odb = txn.repo.odb().map_err(|e| super::fatal(&e))?;
    for (position, path) in paths.iter().enumerate() {
        if position % CANCEL_EVERY == 0 {
            cancel.check()?;
        }
        let Ok(meta) = std::fs::symlink_metadata(workdir.join(path)) else { continue };
        let (plan, is_large) = match plans[position] {
            Way::AsGit(plan) => (plan, false),
            Way::Large(plan) => (plan, true),
        };
        if !meta.is_file() || meta.len() > READ_LIMIT && !is_large || plan.is_identity() {
            continue;
        }
        let existing = txn.index.get_path(Path::new(path), 0);
        if existing.is_some() {
            let status = txn.repo.status_file(Path::new(path));
            // a given-up pattern match is a refusal, not "changed"
            if let Some(refusal) =
                status.as_ref().err().and_then(|error| crate::errors::match_limit("stage files", error))
            {
                return Err(refusal);
            }
            let unchanged = status.is_ok_and(|status| {
                !status.intersects(git2::Status::WT_MODIFIED | git2::Status::WT_NEW | git2::Status::WT_TYPECHANGE)
            });
            if unchanged {
                continue;
            }
        }
        let file = workdir.join(path);
        let bytes = if is_large { pointer_ahead(&file, meta.len()) } else { crate::plain_file::read(&file).ok() };
        let Some(bytes) = bytes else { continue };
        converter.to_git(plan, path, bytes, &mut index_copy(&odb, existing.as_ref())).map_err(stopped_error)?;
    }
    Ok(())
}

/// The files of `paths` (a tracked change or a new file each; the caller has decided that they are to be staged) put
/// into the transaction's index as `git add` puts them: the same conversion (`core.autocrlf`, `core.eol`, the `text`,
/// `eol` and `ident` attributes, `core.safecrlf=true` stopping with Git's sentence), the blobs stored by a few worker
/// threads and the entries made with the files' own stat data, instead of libgit2's `add_path` for each file (about
/// 6 ms a file on Windows, twice Git's own cost, and it converts by libgit2's rules and hashes whatever the file
/// holds). A Git LFS file goes into the store; one with another `filter` or a `working-tree-encoding` is refused by name.
/// Links, vanished and
/// assume-unchanged files are left to [`IndexTxn::stage`]. Nothing is written to the index file here; a cancelled or
/// failed call leaves the transaction's index as it was except for the entries made before the failure, which the
/// caller drops with the transaction.
#[allow(clippy::too_many_arguments)]
pub(crate) fn stage_files(
    txn: &mut IndexTxn,
    git: &Git,
    operation: &str,
    workdir: &Path,
    paths: &[&str],
    rules: StashRules,
    storing: &Storing,
    cancel: &Cancel,
) -> Result<()> {
    stage_or_check_files(txn, git, operation, workdir, paths, rules, storing, cancel, false)
}

/// What [`stage_files`] refuses (a filter, `core.safecrlf=true`), without staging anything: for a caller that must see
/// the refusals of a later step before an earlier one runs, in the order Git meets them.
pub(crate) fn check_files(
    txn: &mut IndexTxn,
    git: &Git,
    operation: &str,
    workdir: &Path,
    paths: &[&str],
    rules: StashRules,
    cancel: &Cancel,
) -> Result<()> {
    let reading = Reading::new(cancel);
    let storing = Storing::new(&reading, None);
    stage_or_check_files(txn, git, operation, workdir, paths, rules, &storing, cancel, true)
}

#[allow(clippy::too_many_arguments)]
fn stage_or_check_files(
    txn: &mut IndexTxn,
    git: &Git,
    operation: &str,
    workdir: &Path,
    paths: &[&str],
    rules: StashRules,
    storing: &Storing,
    cancel: &Cancel,
    only_check: bool,
) -> Result<()> {
    super::guards::refuse_filtered_staging_but_lfs(git, &txn.repo, &txn.index, operation, paths)?;
    if paths.is_empty() {
        return Ok(());
    }
    let owned: Vec<String> = paths.iter().map(|path| path.to_string()).collect();
    let (converter, plans) = {
        let names = ConversionNames::new(git, &txn.repo, operation)?;
        let converter = names.converter(operation)?;
        let view = StagedView { inner: IndexView::new(&txn.repo, &txn.index), removed: Default::default() };
        let mut order: Vec<(&str, Option<usize>)> =
            owned.iter().enumerate().map(|(at, path)| (path.as_str(), Some(at))).collect();
        match rules {
            StashRules::IndexWithout(deleted) => {
                order.extend(deleted.iter().map(|path| (*path, None)));
                order.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
            }
            StashRules::None => {
                let all = txn.index.iter().filter_map(|entry| String::from_utf8(entry.path).ok());
                view.removed.borrow_mut().extend(all.filter(|path| file_name(path) == ".gitattributes"));
            }
        }
        let plans = plans_in_order(&names, operation, txn, workdir, &view, &order, owned.len(), cancel)?;
        (converter, plans)
    };
    refuse_irreversible(txn, workdir, &owned, &plans, &converter, cancel)?;
    let large = storing.open(operation, &txn.repo, &plans)?;
    if only_check {
        return Ok(());
    }
    let batch = super::flush::batch(&txn.repo);
    add_files(txn, operation, workdir, &owned, &plans, &converter, (storing, large), cancel)?;
    batch.finish()
}

/// The entries of `path`, by what a commit takes from them.
fn recorded(index: &Index, path: &str) -> Vec<(i32, u32, git2::Oid, bool)> {
    let named = entries_named(index, path);
    let row = |entry: &IndexEntry| {
        (i32::from(entry_stage(entry)), entry.mode, entry.id, entry.flags_extended & INTENT_TO_ADD != 0)
    };
    named.iter().map(row).collect()
}

/// The sentence before Git's list, when a part of the request is staged all the same.
fn staged_in_part(names: &[String]) -> Option<String> {
    let what = match names {
        [] => return None,
        [one] => format!("'{one}' was staged"),
        [one, two] => format!("'{one}' and '{two}' were staged"),
        more => format!("{} files were staged", more.len()),
    };
    Some(format!("{what}, but not everything that was asked for:"))
}

/// `git add -A -- <paths>` for the files of the request (a renamed file's old path too). `agreed`: what the person has said
/// yes to (see [`StageDeletes`]).
pub fn stage(
    git: &Git,
    location: &RepositoryLocation,
    files: &[Change],
    agreed: Option<&StageDeletes>,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
) -> Result<()> {
    let paths = request_paths(files, false)?;
    cancel.check()?;
    let started = std::time::Instant::now();
    let trace = std::env::var_os("SGD_CORE_TRACE").is_some();
    let phase = |name: &str| {
        super::marks::mark(name);
        if trace {
            eprintln!("stage: {name} at {:.0} ms", started.elapsed().as_secs_f64() * 1000.0);
        }
    };
    let (repo, workdir, mut hooks) = prepare(git, location, STAGE)?;
    if let Err(beyond) = refuse_beyond_link(&workdir, &paths) {
        return Err(behind_a_link(&workdir, &paths)?.unwrap_or(beyond));
    }
    let mut txn = IndexTxn::begin_index_only(&repo, STAGE)?;
    txn.know_objects();
    phase("lock taken");
    let paths = as_they_count(&txn, &workdir, None, paths);
    refuse_inside_submodule(&txn.index, &paths)?;
    let plan = plan_stage(git, location, &txn, &workdir, &paths, cancel)?;
    phase("planned");
    refuse_submodules_behind_a_link(&txn.index, &workdir, &plan.embedded)?;
    let embedded = open_embedded(&workdir, txn.ids, &plan.embedded)?;
    let (converter, plans) = {
        let names = ConversionNames::new(git, &txn.repo, STAGE)?;
        let converter = names.converter(STAGE)?;
        // Attributes are asked for in this order: tracked files and staged deletions together by path, then new files.
        // Keep it: a folder's `.gitattributes` is read when the first file asks. One that this call stages as deleted is gone
        // for what is read after its turn; rules that were read before still hold, until a file outside the folder is read
        // (`tests/native_staging/attributes_gone.rs`).
        let view = StagedView { inner: IndexView::new(&txn.repo, &txn.index), removed: Default::default() };
        let mut tracked: Vec<(&str, usize)> = Vec::new();
        let mut new: Vec<(&str, usize)> = Vec::new();
        for (at, path) in plan.adds.iter().enumerate() {
            let known = !entries_named(&txn.index, path).is_empty();
            if known {
                tracked.push((path.as_str(), at));
            } else {
                new.push((path.as_str(), at));
            }
        }
        new.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
        let mut sequence: Vec<(&str, Option<usize>)> = tracked.into_iter().map(|(p, at)| (p, Some(at))).collect();
        sequence.extend(plan.deletes.iter().map(|path| (path.as_str(), None)));
        sequence.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
        let mut order = sequence;
        order.extend(new.into_iter().map(|(p, at)| (p, Some(at))));
        order.extend(plan.embedded.iter().map(|path| (path.as_str(), Some(usize::MAX))));
        let plans = plans_in_order(&names, STAGE, &txn, &workdir, &view, &order, plan.adds.len(), cancel)?;
        (converter, plans)
    };
    phase("attributes read");
    refuse_irreversible(&txn, &workdir, &plan.adds, &plans, &converter, cancel)?;
    phase("safecrlf checked");
    let reading = Reading::new(cancel);
    let storing = Storing { packs: true, ..Storing::new(&reading, progress) };
    let large = storing.open(STAGE, &txn.repo, &plans)?;
    if !plan.gone_in_conflict.is_empty() {
        let mut files = plan.gone_in_conflict.clone();
        files.sort();
        files.dedup();
        if agreed.is_none_or(|agreed| agreed.files != files) {
            return Err(StageDeletes { files }.into());
        }
    }
    // (compared at the end, only when something of the request is left out in a sparse checkout)
    let in_part = !(plan.outside.is_empty()
        && plan.outside_new.is_empty()
        && plan.ignored.is_empty()
        && plan.passed_over.is_empty())
        && !SparseRules::read(&txn.repo, STAGE)?.is_off();
    let touched: BTreeSet<&String> =
        [&plan.adds, &plan.replaced, &plan.deletes, &plan.embedded].into_iter().flatten().filter(|_| in_part).collect();
    let touched: Vec<_> = touched.into_iter().map(|name| (name, recorded(&txn.index, name))).collect();
    if !plan.entered.is_empty() {
        super::refresh::refresh_named(&mut txn, git, STAGE, &plan.entered).map_err(|e| super::fatal(&e))?;
    }
    // What stood below a folder that is now a file, a link or a pointer goes before the new entry comes in.
    for name in &plan.replaced {
        txn.index.remove_path(Path::new(name)).map_err(|e| super::fatal(&e))?;
    }
    // Git's order: what is gone from the index first, then what comes in (a folder renamed in capitals gives its new
    // files the new spelling).
    for (position, path) in plan.deletes.iter().enumerate() {
        if position % CANCEL_EVERY == 0 {
            cancel.check()?;
        }
        let assumed = entries_named(&txn.index, path).iter().any(|entry| entry.flags & ASSUME_VALID != 0);
        if !assumed {
            txn.stage_delete(path).map_err(|e| super::fatal(&e))?;
        }
    }
    {
        let batch = super::flush::batch(&txn.repo);
        add_files(&mut txn, STAGE, &workdir, &plan.adds, &plans, &converter, (&storing, large), cancel)?;
        batch.finish()?;
    }
    phase("files added");
    for (path, inner) in &embedded {
        stage_pointer(&mut txn, &workdir, path, inner)?;
    }
    cancel.check()?;
    if storing.is_used.get() {
        // (Cancel was offered for the contents, and what follows is not stopped)
        progress.inspect(|progress| progress(Progress::phase(Progress::FINISHING, false)));
    }
    let txn_advice = advice_setting(&txn.repo);
    let sparse_advice = sparse_advice(&txn.repo);
    phase("deletions done");
    let changed = touched.iter().filter(|(name, before)| recorded(&txn.index, name) != *before);
    let changed: Vec<String> = changed.map(|(name, _)| name.to_string()).collect();
    let know_them = txn.stored_objects();
    if !plan.entered.is_empty() || !txn.only_bits_cleared(true).map_err(|e| super::fatal(&e))? {
        finish(txn, git, STAGE, &mut hooks)?;
    }
    know_them();
    phase("index written");
    // What Git says at the end, in its order.
    let mut said: Vec<String> = Vec::new();
    if !plan.outside.is_empty() {
        said.push(super::sparse::left_alone(&plan.outside, sparse_advice));
    }
    if !plan.ignored.is_empty() {
        // Git lists each once, sorted.
        let mut ignored = plan.ignored.clone();
        ignored.sort();
        ignored.dedup();
        let mut message =
            format!("The following paths are ignored by one of your .gitignore files:\n{}", ignored.join("\n"));
        if txn_advice != Some(false) {
            message.push_str("\nhint: Use -f if you really want to add them.");
            if txn_advice.is_none() {
                message.push_str("\nhint: Disable this message with \"git config set advice.addIgnoredFile false\"");
            }
        }
        said.push(message);
    }
    if !plan.outside_new.is_empty() {
        let mut new = plan.outside_new.clone();
        new.sort();
        new.dedup();
        said.push(super::sparse::left_alone(&new, sparse_advice));
    }
    // (Git warns of these and ends as if nothing were missing)
    if !plan.passed_over.is_empty() {
        said.push(format!("These could not be read and are not staged:\n{}", plan.passed_over.join("\n")));
    }
    if said.is_empty() {
        return Ok(());
    }
    if let Some(first) = staged_in_part(&changed) {
        said.insert(0, first);
    }
    Err(git_error(said.join("\n"), 1))
}

// ------------------------------------------------------------------------------------------------ unstage

/// Whether the index holds exactly one entry for `name`, at stage 0, with HEAD's mode and id.
fn equals_head(index: &Index, name: &str, mode: u32, id: git2::Oid) -> bool {
    let named = entries_named(index, name);
    named.len() == 1 && entry_stage(&named[0]) == 0 && named[0].mode == mode && named[0].id == id
}

/// The blobs and pointers of HEAD's tree at `path` (a file, or everything below a folder): `(path, mode, id)`.
fn tree_entries_at(repo: &Repository, tree: &mut TreePaths<'_>, path: &str) -> Result<Vec<(String, u32, git2::Oid)>> {
    let Some((id, mode)) = tree.get(path).map_err(|e| super::fatal(&e))? else { return Ok(Vec::new()) };
    if mode != 0o040_000 {
        return Ok(vec![(path.to_string(), mode, id)]);
    }
    let subtree = repo.find_tree(id).map_err(|e| super::fatal(&e))?;
    let mut entries = Vec::new();
    subtree
        .walk(TreeWalkMode::PreOrder, |root, entry| {
            if entry.kind() != Some(ObjectType::Tree) {
                entries.push((
                    format!("{path}/{root}{}", text(entry.name_bytes())),
                    entry.filemode() as u32,
                    entry.id(),
                ));
            }
            TreeWalkResult::Ok
        })
        .map_err(|e| super::fatal(&e))?;
    Ok(entries)
}

/// `git restore --staged -- <paths>` (or `git rm --cached -f` while HEAD is unborn).
pub fn unstage(git: &Git, location: &RepositoryLocation, files: &[Change], cancel: &Cancel) -> Result<()> {
    let paths = request_paths(files, true)?;
    cancel.check()?;
    let started = std::time::Instant::now();
    let trace = std::env::var_os("SGD_CORE_TRACE").is_some();
    let phase = |name: &str| {
        super::marks::mark(name);
        if trace {
            eprintln!("unstage: {name} at {:.0} ms", started.elapsed().as_secs_f64() * 1000.0);
        }
    };
    let (repo, workdir, mut hooks) = prepare(git, location, UNSTAGE)?;
    // (`git restore --staged` runs it, with the same commit twice)
    hooks.ensure_runnable(UNSTAGE, &["post-checkout"])?;
    phase("prepared");
    let mut txn = IndexTxn::begin_index_only(&repo, UNSTAGE)?;
    phase("lock taken");
    // First what each path means, then the changes: a path that matches nothing stops the call with nothing done.
    let mut restore: Vec<(String, u32, git2::Oid)> = Vec::new();
    let mut remove: BTreeSet<String> = BTreeSet::new();
    let tree = head_tree(&txn.repo)?.map(|tree| TreePaths::of(&txn.repo, tree.id())).transpose();
    let tree = tree.map_err(|e| super::fatal(&e))?.map(RefCell::new);
    let paths = as_they_count(&txn, &workdir, tree.as_ref(), paths);
    let first_commit = tree.is_none();
    let mut planned: Vec<(String, Vec<String>, bool)> = Vec::new();
    let mut in_trees = std::time::Duration::ZERO;
    // Before the first commit (`git rm --cached`): the paths that only match entries outside the sparse checkout.
    let mut left_alone: Vec<String> = Vec::new();
    let outside = Outside { rules: SparseRules::read(&txn.repo, UNSTAGE)?, index: &txn.index };
    for (position, path) in paths.iter().enumerate() {
        if position % CANCEL_EVERY == 0 {
            cancel.check()?;
        }
        let named = !entries_named(&txn.index, path).is_empty();
        let mut names: Vec<String> = if named { vec![path.clone()] } else { Vec::new() };
        names.extend(paths_under(&txn.index, path));
        match &tree {
            None => {
                if names.is_empty() {
                    return Err(no_match(path));
                }
                names.retain(|name| !outside.holds(name));
                if names.is_empty() {
                    left_alone.push(path.clone());
                    continue;
                }
                if !names.contains(path) {
                    return Err(git_error(format!("fatal: not removing '{path}' recursively without -r"), 128));
                }
                remove.extend(names);
            }
            Some(tree) => {
                let asked = std::time::Instant::now();
                let from_head = tree_entries_at(&txn.repo, &mut tree.borrow_mut(), path)?;
                in_trees += asked.elapsed();
                // Git does not match a skip-worktree entry that HEAD lacks (it has no file to compare): "did not match".
                let names: Vec<String> = names.into_iter().filter(|name| !is_skip_worktree(&txn.index, name)).collect();
                // A path that only matches skip-worktree entries equal to HEAD's counts as matching nothing, and those
                // entries stay as they are, as with Git (test
                // `unstaging_an_entry_equal_to_head_leaves_it_alone`)
                let only_sparse_equals = !from_head.is_empty()
                    && from_head.iter().all(|(name, mode, id)| {
                        is_skip_worktree(&txn.index, name) && equals_head(&txn.index, name, *mode, *id)
                    });
                planned.push((path.clone(), names, from_head.is_empty() || only_sparse_equals));
                restore.extend(from_head);
            }
        }
    }
    phase(&format!("paths planned (HEAD's trees {:.0} of it)", in_trees.as_secs_f64() * 1000.0));
    super::path_rules::refuse_as_git(&txn.repo, restore.iter().map(|(name, ..)| name.as_str()))?;
    let left_alone = (!left_alone.is_empty())
        .then(|| git_error(super::sparse::left_alone(&left_alone, sparse_advice(&txn.repo)), 1));
    if tree.is_some() {
        // A path is judged by what is left once HEAD's entries are back: where HEAD has nothing under it and everything
        // it named gives way to a restored entry (a file where it has a folder, or the reverse), it matched nothing, as
        // with Git (test `a_file_becomes_a_folder_and_back`). This is checked before the index is
        // changed.
        let restored: BTreeSet<&str> = restore.iter().map(|(name, _, _)| name.as_str()).collect();
        // A name is displaced when a restored entry is a file where it has a folder, or a folder where it has a file:
        // one of its folders is restored, or it is a folder of a restored name (sets: the work stays linear).
        let restored_folders: HashSet<&str> =
            restored.iter().flat_map(|name| name.match_indices('/').map(move |(at, _)| &name[..at])).collect();
        let displaced = |name: &str| {
            restored_folders.contains(name) || name.match_indices('/').any(|(at, _)| restored.contains(&name[..at]))
        };
        // Git names every pathspec that matched nothing, one line each, and stops after looking at all of them.
        let mut unmatched: Vec<String> = Vec::new();
        for (path, names, head_empty) in &planned {
            if *head_empty && names.iter().all(|name| displaced(name)) {
                unmatched.push(format!("error: pathspec '{path}' did not match any file(s) known to git"));
                continue;
            }
            for name in names {
                if !restored.contains(name.as_str()) {
                    remove.insert(name.clone());
                }
            }
        }
        if !unmatched.is_empty() {
            return Err(git_error(unmatched.join("\n"), 1));
        }
        // A conflict in a file that HEAD does not have: there is nothing to go back to, and without its entries nothing would
        // tell of the conflict any more (test `a_conflict_in_a_file_that_head_lacks_is_not_unstaged`).
        let unmerged: Vec<String> = remove
            .iter()
            .filter(|name| entries_named(&txn.index, name).iter().any(|entry| entry_stage(entry) != 0))
            .map(|name| format!("error: path '{name}' is unmerged"))
            .collect();
        if !unmerged.is_empty() {
            return Err(git_error(unmerged.join("\n"), 1));
        }
    }
    drop(tree);
    phase("displaced checked");
    // A conflicted path: its stages go (into resolve-undo), then HEAD's entry comes back.
    for (name, _, _) in &restore {
        if entries_named(&txn.index, name).iter().any(|entry| entry_stage(entry) != 0) {
            txn.index.remove_path(Path::new(name)).map_err(|e| super::fatal(&e))?;
        }
    }
    let mut restored_entries: Vec<IndexEntry> = Vec::with_capacity(restore.len());
    for (name, mode, id) in &restore {
        remove.remove(name);
        if equals_head(&txn.index, name, *mode, *id) {
            continue;
        }
        restored_entries.push(zero_entry(name, *mode, *id));
    }
    // HEAD's tree names these ids: they exist, and the index need not look each one up
    txn.add_trusted(&restored_entries).map_err(|e| super::fatal(&e))?;
    phase("entries restored");
    // (the last one first: what is behind an entry moves up when it goes, and so this is only what stays)
    for name in remove.iter().rev() {
        txn.index.remove_path(Path::new(name)).map_err(|e| super::fatal(&e))?;
    }
    phase("entries removed");
    cancel.check()?;
    // (`git restore --staged` always writes, `git rm --cached` only what it changed)
    let head = if first_commit { None } else { txn.repo.head().ok().and_then(|head| head.target()) };
    if !first_commit || !txn.only_bits_cleared(true).map_err(|e| super::fatal(&e))? {
        finish(txn, git, UNSTAGE, &mut hooks)?;
    }
    phase("index written");
    // `git restore --staged` ends with it, HEAD's commit twice and 0 (files, not a branch); `git rm --cached` has none. The
    // index is written: a hook that fails makes the call fail with its exit code, and the files stay unstaged. (Nothing is
    // `left_alone` then: that is only before the first commit, where there is no such hook)
    if let Some(head) = head {
        let arguments = [head.to_string(), head.to_string(), "0".to_string()];
        let ran = hooks.run("post-checkout", &arguments, None, &[], Strength::Reports, &Cancel::new())?;
        if let Some(run) = ran.filter(|run| run.code != 0) {
            let said = run.output.trim_end();
            let text = format!("The changes were unstaged, but the post-checkout hook failed.\n{said}");
            return Err(git_error(text.trim_end(), run.code));
        }
    }
    left_alone.map_or(Ok(()), Err)
}

// ------------------------------------------------------------------------------------------------ lines

/// Why the lines of `path` cannot be staged one by one, or None: Git runs a clean or smudge filter on it (LFS), converts
/// its encoding, or converts it with a diff driver's `textconv` for comparison.
pub fn line_staging_blocker(git: &Git, location: &RepositoryLocation, path: &str) -> Result<Option<String>> {
    if let Err(reason) = git.config_context().activate() {
        return Err(unsupported_error(LINES.to_string(), reason.reason().to_string()));
    }
    let Some(workdir) = location.worktree_path.as_ref() else {
        return Err(unsupported_error(LINES.to_string(), "the repository has no working folder (it is bare)"));
    };
    let repo = Repository::open(resolved_folder(workdir)).map_err(|e| super::fatal(&e))?;
    let index = repo.index().map_err(|e| super::fatal(&e))?;
    blocker_in(git, &repo, &index, path)
}

fn blocker_in(git: &Git, repo: &Repository, index: &Index, path: &str) -> Result<Option<String>> {
    let names = ConversionNames::new(git, repo, LINES)?;
    let resolved = names.resolved(LINES, path, &IndexView::new(repo, index))?;
    let name = file_name(path);
    if entries_named(index, path).iter().any(|entry| entry.flags_extended & INTENT_TO_ADD != 0) {
        return Ok(Some(format!(
            "Lines of {name} can't be staged one by one yet: it is marked intent-to-add. Stage the whole file."
        )));
    }
    if crate::native_patch::convert::is_ident(&resolved) {
        return Ok(Some(format!(
            "Lines of {name} can't be staged one by one yet: Git expands $Id$ in it. Stage the whole file."
        )));
    }
    if let Setting::Value(value) = resolved.get("filter") {
        return Ok(Some(format!(
            "Lines of {name} can't be staged one by one: Git runs the “{value}” filter on it. Stage the whole file."
        )));
    }
    if let Some(value) = crate::native_patch::convert::encoding_outside(&resolved) {
        if value.is_empty() {
            return Ok(Some(format!(
                "Lines of {name} can't be staged: its working-tree-encoding attribute names no encoding, which stops Git too."
            )));
        }
        return Ok(Some(format!(
            "Lines of {name} can't be staged one by one: Git converts it from the “{value}” text encoding. Stage the \
             whole file."
        )));
    }
    if let Setting::Value(driver) = resolved.get("diff") {
        let config = repo.config().and_then(|mut config| config.snapshot()).map_err(|e| super::fatal(&e))?;
        let key = format!("diff.{driver}.textconv");
        if config.get_string(&key).is_ok_and(|value| !value.trim().is_empty()) {
            return Ok(Some(format!(
                "Lines of {name} can't be staged one by one: Git converts it with the “{driver}” diff driver. Stage \
                 the whole file."
            )));
        }
    }
    Ok(None)
}

/// A mode in a patch header line ("new file mode 100755").
fn header_mode(line: Option<&[u8]>) -> Option<u32> {
    let line = without_line_feed(line?);
    let at = line.iter().rposition(|byte| *byte == b' ')?;
    u32::from_str_radix(std::str::from_utf8(&line[at + 1..]).ok()?, 8).ok()
}

/// Applies the hunks of `patch` to `base` in memory, the way `git apply` (`--reverse` when `reverse`) applies a patch
/// whose line numbers are exact: the lines each hunk expects (context, and the lines it removes) must be at its place
/// byte for byte, a line feed included, or the request is stale. The other side's lines are the patch's own bytes.
pub(crate) fn apply_cut(base: &[u8], patch: &FilePatch<'_>, reverse: bool, name: &str) -> Result<Vec<u8>> {
    let base_lines = split_lines(base);
    let mut out: Vec<u8> = Vec::with_capacity(base.len() + 256);
    let mut cursor = 0usize;
    for hunk in &patch.hunks {
        let (start, count) = if reverse { (hunk.new_start, hunk.new_count) } else { (hunk.old_start, hunk.old_count) };
        let at = (if count > 0 { start.saturating_sub(1) } else { start }) as usize;
        if at < cursor || at > base_lines.len() {
            return Err(changed(name));
        }
        for line in &base_lines[cursor..at] {
            out.extend_from_slice(line);
        }
        let mut position = at;
        for line in &hunk.lines {
            let (from, to) = match (line.kind, reverse) {
                (Kind::Context, _) => (true, true),
                (Kind::Removed, false) | (Kind::Added, true) => (true, false),
                (Kind::Added, false) | (Kind::Removed, true) => (false, true),
            };
            let mut bytes = without_line_feed(line.body).to_vec();
            if line.no_newline.is_none() {
                bytes.push(b'\n');
            }
            if from {
                if base_lines.get(position).copied() != Some(bytes.as_slice()) {
                    return Err(changed(name));
                }
                position += 1;
            }
            if to {
                out.extend_from_slice(&bytes);
            }
        }
        cursor = position;
    }
    for line in &base_lines[cursor..] {
        out.extend_from_slice(line);
    }
    Ok(out)
}

fn stop_error(stop: Stop) -> anyhow::Error {
    match stop {
        Stop::Unsupported(reason) => unsupported_error(LINES.to_string(), reason),
        Stop::Busy(reason) => busy_error(LINES, reason),
        Stop::Failed(reason) => git_error(format!("fatal: {reason}"), 128),
    }
}

/// `git apply --cached [--reverse]` of the picked lines (see the module's description and `line_staging`'s).
/// `request.kind`: `Worktree` and `Untracked` stage, `Index` unstages; `Git::apply_lines` has checked that.
pub fn apply_lines(
    git: &Git,
    location: &RepositoryLocation,
    request: &DiffRequest,
    pick: &LinePick,
    cancel: &Cancel,
) -> Result<()> {
    let reverse = request.kind == DiffKind::Index;
    let untracked = request.kind == DiffKind::Untracked;
    let path = clean_path(&request.path)?;
    let name = file_name(&path);
    cancel.check()?;
    let (repo, workdir, mut hooks) = prepare(git, location, LINES)?;
    if !reverse && let Some(link) = leading_link(&workdir, &path) {
        // Git's `diff` does not read the file through the link (it shows the file as deleted); this engine does not
        // show that, so the lines are not staged.
        return Err(unsupported_error(
            LINES,
            format!("{path} is beyond the symbolic link {link}, which Git does not read through; nothing was changed"),
        ));
    }
    let mut txn = IndexTxn::begin_index_only(&repo, LINES)?;
    if let Some(reason) = blocker_in(git, &txn.repo, &txn.index, &path)? {
        return Err(git_error(reason, -1));
    }
    let entries = entries_named(&txn.index, &path);
    if entries.iter().any(|entry| entry_stage(entry) != 0) {
        return Err(git_error("Resolve the conflict first: a conflicted file is staged whole.", -1));
    }
    if !reverse && entries.iter().any(|entry| entry.flags_extended & SKIP_WORKTREE != 0) {
        return Err(unsupported_error(
            LINES,
            format!("{path} is outside the sparse checkout (skip-worktree); nothing was changed"),
        ));
    }
    if untracked
        && (!entries.is_empty()
            || !paths_under(&txn.index, &path).is_empty()
            || ignored_by_git(git, location, &txn, LINES, &[path.as_str()])?[0])
    {
        return Err(changed(name));
    }
    // The same patch as the comparison, without its display options, read while the lock is ours.
    let read = DiffRequest { full_context: false, ignore_whitespace: false, ..request.clone() };
    let bytes = try_export_patch(git, location, &read).map_err(stop_error)?;
    let patch = parse(&bytes)?;
    if patch.binary {
        return Err(git_error(format!("{name} is a binary file: it is staged whole."), -1));
    }
    if patch.submodule {
        return Err(git_error(format!("{name} is a submodule: it is staged whole."), -1));
    }
    if patch.symlink {
        return Err(git_error(format!("{name} is a symbolic link: it is staged whole."), -1));
    }
    let cut_bytes = cut(&patch, pick, reverse, name)?.ok_or_else(|| changed(name))?;
    let cut_patch = parse(&cut_bytes)?;

    // What the cut patch does to the index: creates the entry, removes it, or edits it in place.
    let creation = cut_patch.new_file_mode.is_some();
    let deletion = cut_patch.deleted_file_mode.is_some();
    let existing = entries.into_iter().next();
    let present = existing.as_ref().is_some_and(|entry| entry.flags_extended & INTENT_TO_ADD == 0);
    let creates = (creation && !reverse) || (deletion && reverse);
    let removes = (deletion && !reverse) || (creation && reverse);
    if creates && present {
        return Err(changed(name));
    }
    if !creates && existing.is_none() {
        return Err(changed(name));
    }
    let base: Vec<u8> = match (&existing, creates) {
        (Some(entry), false) => txn.repo.find_blob(entry.id).map_err(|e| super::fatal(&e))?.content().to_vec(),
        _ => Vec::new(),
    };
    let applied = apply_cut(&base, &cut_patch, reverse, name)?;
    cancel.check()?;
    if removes {
        if !applied.is_empty() {
            return Err(changed(name));
        }
        txn.index.remove_path(Path::new(&path)).map_err(|e| super::fatal(&e))?;
    } else {
        let mode = if creates {
            header_mode(if reverse { cut_patch.deleted_file_mode } else { cut_patch.new_file_mode })
                .filter(|mode| *mode == 0o100644 || *mode == 0o100755)
                .ok_or_else(|| git_error("Git's patch names no file mode.", -1))?
        } else {
            existing.as_ref().map(|entry| entry.mode).expect("an edit has an entry")
        };
        let id = txn.repo.blob(&applied).map_err(|e| super::fatal(&e))?;
        txn.index.add(&zero_entry(&path, mode, id)).map_err(|e| super::fatal(&e))?;
    }
    finish(txn, git, LINES, &mut hooks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_folder_is_known_in_the_spelling_of_the_index() {
        let listed = ["in/clos\u{e9}"];
        let closed = Closed::new(listed.into_iter(), true);
        assert!(closed.holds("in/close\u{301}/a") && closed.holds("in/clos\u{e9}/deeper/a"));
        assert!(!closed.holds("in/clos\u{e9}") && !closed.holds("in/close/a"));
        assert!(!Closed::new(listed.into_iter(), false).holds("in/close\u{301}/a"));
    }

    /// A search in the index finds the same place wherever it begins.
    #[test]
    fn a_place_in_the_index_does_not_depend_on_where_the_search_begins() {
        for count in [0usize, 1, 2, 3, 7, 40] {
            let mut index = Index::new().unwrap();
            let id = git2::Oid::hash_object(ObjectType::Blob, b"x").unwrap();
            for n in 0..count {
                // (every third path has the three sides of a conflict)
                for stage in if n % 3 == 2 { 1..4u16 } else { 0..1 } {
                    let entry = zero_entry(&format!("f{:02}", 2 * n + 1), 0o100644, id);
                    index.add(&IndexEntry { flags: stage << 12, ..entry }).unwrap();
                }
            }
            for asked in 0..2 * count + 2 {
                let key = format!("f{asked:02}");
                let place = index.iter().filter(|entry| entry.path.as_slice() < key.as_bytes()).count();
                for near in 0..index.len() + 3 {
                    assert_eq!(lower_bound_from(&index, key.as_bytes(), near), place, "{key} of {count} from {near}");
                }
            }
        }
    }

    #[test]
    fn a_file_in_another_spelling_is_not_staged_as_deleted() {
        let folder = std::env::temp_dir().join(format!("sgd-left-{}", crate::revisions::unique_name()));
        std::fs::create_dir_all(folder.join("folder\u{e9}")).unwrap();
        git2::Repository::init(folder.join("inner\u{e9}")).unwrap();
        for name in ["file\u{e9}", "file"] {
            std::fs::write(folder.join(name), "x").unwrap();
        }
        let left = |path: &str| what_is_left(&folder, path, true);
        assert_eq!(left("file\u{e9}"), Left::File);
        assert_eq!(left("inner\u{e9}"), Left::Submodule);
        for path in ["folder\u{e9}", "none\u{e9}", "none/\u{e9}", "file", "none"] {
            assert_eq!(left(path), Left::Nothing, "{path}");
        }
        assert_eq!(what_is_left(&folder, "file\u{e9}", false), Left::Nothing);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// Behind a link to a full path is neither a repository of the checkout nor a folder of it, whatever is there.
    #[cfg(unix)]
    #[test]
    fn what_is_behind_a_link_to_a_full_path_is_not_of_the_checkout() {
        let top = std::env::temp_dir().join(format!("sgd-staging-links-{}", crate::revisions::unique_name()));
        let (checkout, outside) = (top.join("co"), top.join("outside"));
        for repository in [checkout.join("own"), outside.clone()] {
            Repository::init(&repository).unwrap();
            std::fs::create_dir(repository.join("x")).unwrap();
        }
        std::os::unix::fs::symlink(&outside, checkout.join("full")).unwrap();
        let repositories = ["own", "full", "own/x"].map(|path| is_embedded_repository(&checkout, path));
        let there = |path: &str| folders_still_there(&checkout, path).collect::<Vec<_>>();
        let folders = [there("own/x/gone/f"), there("full/x/f"), there("gone/f")];
        std::fs::remove_dir_all(&top).unwrap();
        assert_eq!(repositories, [true, false, false]);
        assert_eq!(folders, [vec!["own/", "own/x/"], vec![], vec![]]);
    }
}
