//! The part of the proof of a move ([`super::worktree_guard`]) that is about Git LFS: what each written file gets, which
//! contents exist only in a working file that goes, and whether the disks have room. Nothing is changed before all of it
//! is settled; the contents that have to be kept go into the store last, when the move is sure to begin.

use super::checkout_guards::Change;
use super::guards::FilterCheck;
use super::worktree_writer::{Job, Kind, SYMLINK, parallel_lent, parallel_with};
use super::{flush, worktree_guard};
use crate::Git;
use crate::errors::unsupported_error;
use crate::lfs::fetch::Missing;
use crate::lfs::leaving::{self, State};
use crate::lfs::left_out::{self, LeftOut};
use crate::lfs::pointer::Pointer;
use crate::lfs::smudge::{Smudge, Unwritable, Written};
use crate::lfs::store::{Reading, Store, named};
use crate::lfs::{pointer, settings, space};
use crate::native_patch::attributes::{IndexBlob, IndexBlobs, ReadOrder, Resolved, Setting};
use crate::native_patch::convert::{Converter, Plan};
use anyhow::Result;
use git2::{Oid, Repository};
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::AtomicBool;

/// As many files are written at a time at most (`worktree_writer::worker_count`).
const MOST_WRITERS: usize = 8;

const VERBATIM: Plan = Plan::UNTOUCHED;

/// `resolved` without `filter=lfs`, and whether it had it. Any other filter stays, and so does this one when it is not
/// `ours` (the setting names another program): the caller refuses it.
pub(super) fn without_lfs(resolved: Resolved, ours: bool) -> (Resolved, bool) {
    let lfs = ours && matches!(resolved.get("filter"), Setting::Value(filter) if filter == settings::FILTER);
    (if lfs { resolved.without("filter") } else { resolved }, lfs)
}

/// A blob of the size of a pointer that is one.
pub(super) fn is_pointer(odb: &git2::Odb<'_>, id: Oid) -> bool {
    pointer_of(odb, id).is_some()
}

/// The most bytes that the file of a loose object has when its text may be a pointer. Such a text has at most 1,023 bytes, with
/// the object's own header (`blob 1023` and a zero) 1,033. Where a writer compresses nothing, zlib adds 6 bytes and 5 for each
/// block: 1,044 with one. The format sets no limit to the blocks; that nobody writes so short a text in more than twelve is
/// an assumption, with room.
const POINTERS_OBJECT: u64 = 1_033 + 6 + 12 * 5 + 1;

/// Those of the blobs `ids` that may be pointers of Git LFS: all but those of which it is known that they are none.
///
/// No file of the working folder is opened for it, and no object's own file: on Windows opening a file is dear.
/// A loose object whose file is too large for a pointer is none. One that is not stays in: the caller opens the working
/// file, which costs the same. An object in a pack has no file of its own. (Only the loose ones of another repository that
/// this one borrows from are opened.)
pub(super) fn may_be_pointers(repo: &Repository, ids: &[Oid], stop: &AtomicBool) -> HashSet<Oid> {
    let objects = super::Objects::of(repo);
    let own = || objects.open().ok();
    let folder = repo.commondir().join("objects");
    let look = |odb: &mut Option<git2::Odb<'_>>, id: &Oid| {
        let name = id.to_string();
        if let Ok(meta) = std::fs::symlink_metadata(folder.join(&name[..2]).join(&name[2..])) {
            return !meta.is_file() || meta.len() <= POINTERS_OBJECT;
        }
        let Some(Ok((size, kind))) = odb.as_ref().map(|odb| odb.read_header(*id)) else { return true };
        kind == git2::ObjectType::Blob
            && (pointer::SHORTEST..pointer::LIMIT).contains(&size)
            && odb.as_ref().and_then(|odb| odb.read(*id).ok()).is_none_or(|blob| pointer::decode(blob.data()).is_some())
    };
    let answers = parallel_lent(0, ids, stop, Some(repo.odb().ok()), own, look, &|| {}, 64);
    ids.iter().zip(answers).filter(|(_, answer)| answer.unwrap_or(true)).map(|(id, _)| *id).collect()
}

fn pointer_of(odb: &git2::Odb<'_>, id: Oid) -> Option<Pointer> {
    let small = odb.read_header(id).is_ok_and(|(size, _)| size < pointer::LIMIT);
    if small { pointer::decode(super::find_blob(odb, id).ok()?.data()) } else { None }
}

/// Reads the working file of a Git LFS file and compares it with its entry in the index.
pub(super) fn state(
    odb: &git2::Odb<'_>,
    converter: &Converter,
    file: &Path,
    id: Oid,
    plan: Plan,
    reading: &Reading,
) -> std::result::Result<State, String> {
    let blob = super::find_blob(odb, id).map_err(|error| error.message().to_string())?;
    let worktree = converter.to_worktree(plan, blob.data(), id);
    leaving::state(file, blob.data(), &worktree, reading).map_err(|error| super::path_removal::reason(&error))
}

/// Whether the working `file` holds what the move writes there: the content of the pointer, or the pointer itself.
pub(super) fn holds(
    odb: &git2::Odb<'_>,
    converter: &Converter,
    file: &Path,
    id: Oid,
    plan: Plan,
    reading: &Reading,
) -> bool {
    let Ok(blob) = super::find_blob(odb, id) else { return false };
    let worktree = converter.to_worktree(plan, blob.data(), id);
    leaving::state(file, blob.data(), &worktree, reading).is_ok_and(|state| state != State::Changed)
}

/// Settles what the files of `written` (places in `jobs`) get and puts the content of the files of `going`, which the
/// move replaces or removes, into the store where it is not there yet.
#[allow(clippy::too_many_arguments)]
pub(super) fn settle(
    git: &Git,
    repo: &Repository,
    converter: &Converter,
    operation: &str,
    jobs: &mut [Job],
    written: &[usize],
    going: &[(usize, Pointer)],
    reading: &Reading,
) -> Result<()> {
    let workdir = repo.workdir().expect("a move has a working folder");
    let refuse = |what: String| unsupported_error(operation.to_string(), format!("{what}; nothing was changed"));
    let stop = AtomicBool::new(false);
    let store = Store::of(repo.commondir());
    let config = repo.config().and_then(|mut config| config.snapshot()).map_err(|error| super::fatal(&error))?;
    if let Some(name) = settings::other_store(&config) {
        return Err(refuse(format!("Git LFS: {name} is set, which is not followed here yet")));
    }

    // what is written
    let odb = repo.odb().map_err(|error| super::fatal(&error))?;
    let written: Vec<(usize, Oid, u32, Plan)> = written
        .iter()
        .filter(|&&at| !jobs[at].already)
        .filter_map(|&at| jobs[at].new.map(|(id, mode)| (at, id, mode, jobs[at].plan.unwrap_or(VERBATIM))))
        .filter(|(_, id, mode, _)| *mode != SYMLINK && is_pointer(&odb, *id))
        .collect();
    let mut arriving = 0u64;
    let (mut missing, mut coming_to): (Vec<Missing>, Vec<usize>) = (Vec::new(), Vec::new());
    let mut damaged = std::collections::BTreeSet::new();
    if !written.is_empty() {
        // (what a file keeps in the store counts as if nothing of it were there)
        let size = |(_, id, ..): &(usize, Oid, u32, Plan)| pointer_of(&odb, *id).map_or(0, |pointer| pointer.size);
        let coming = written.iter().map(size).chain(going.iter().map(|(_, pointer)| pointer.size));
        reading.copies.allow(&store, workdir, coming.fold(0u64, u64::saturating_add));
        let smudge = Smudge::of(git, repo, &config).map_err(|reason| refuse(format!("Git LFS: {reason}")))?;
        let smudge = if reading.wants_contents() { smudge.with_contents() } else { smudge };
        let objects = super::Objects::of(repo);
        let decided = parallel_lent(
            0,
            &written,
            &stop,
            Some(repo.odb().ok()),
            || objects.open().ok(),
            |odb, (_, id, mode, plan)| {
                let blob =
                    odb.as_ref().and_then(|odb| worktree_guard::expected_bytes(odb, converter, *plan, *id, *mode));
                match blob {
                    // (which rights an executable file gets, only its making tells)
                    Some(blob) => smudge.decide(&blob, reading, *mode & 0o100 == 0),
                    None => Err(Unwritable::Other("its pointer could not be read".to_string())),
                }
            },
            &|| {},
            1,
        );
        reading.check()?;
        let brought = jobs.iter().find(|job| job.path == left_out::FILE).map(|job| job.new);
        let left_out = std::cell::LazyCell::new(|| LeftOut::of_move(repo, &config, brought));
        let is_left_out = |path: &str| {
            reading.check()?;
            let by = left_out.as_ref().map_err(String::clone).and_then(|left_out| left_out.by(path));
            by.map(|by| by.is_some()).map_err(|reason| refuse(format!("Git LFS: {reason}")))
        };
        let mut other = Vec::new();
        for ((at, ..), decision) in written.iter().zip(decided) {
            let job = &mut jobs[*at];
            match decision.unwrap_or_else(|| Err(Unwritable::Other("it was not looked at".to_string()))) {
                Ok(Written::Blob) => {}
                Ok(Written::Content(source)) => {
                    job.size = source.pointer.size;
                    arriving = arriving.saturating_add(source.pointer.size);
                    job.lfs = Some(source);
                }
                // (nobody is asked for it, and the setting is somebody's wish, so nothing is said)
                Err(Unwritable::Missing(_) | Unwritable::Damaged(_)) if is_left_out(&job.path)? => {}
                Err(Unwritable::Missing(_)) if !reading.can_ask() && reading.gets_a_pointer(&job.path) => {}
                Err(Unwritable::Missing(_)) if smudge.pointer_when_missing && !reading.can_ask() => {
                    reading.stays_a_pointer(&job.path);
                }
                Err(Unwritable::Damaged(_)) if !reading.can_ask() => {
                    other.push(format!("{} (its content in .git/lfs is damaged)", job.path));
                }
                Err(why @ (Unwritable::Missing(_) | Unwritable::Damaged(_))) => {
                    let (pointer, is_damaged) = match why {
                        Unwritable::Damaged(pointer) => (pointer, true),
                        Unwritable::Missing(pointer) => (pointer, false),
                        Unwritable::Other(_) => unreachable!("matched above"),
                    };
                    if is_damaged {
                        damaged.insert(job.path.clone());
                    }
                    job.size = pointer.size;
                    arriving = arriving.saturating_add(pointer.size);
                    missing.push(Missing { pointer, path: job.path.clone() });
                    coming_to.push(*at);
                }
                Err(Unwritable::Other(reason)) => other.push(format!("{} ({reason})", job.path)),
            }
        }
        if !other.is_empty() {
            return Err(refuse(format!("Git LFS: {}", named(&other))));
        }
    }
    let not_here = |missing: Vec<Missing>| not_here(operation, missing, &damaged, reading);
    // (before the look at the files that go, which reads them; with a download it comes after the look at the room)
    if !missing.is_empty() && !reading.can_ask() {
        return Err(not_here(missing));
    }

    // what goes, and is nowhere else (what a merge wrote into a file in conflict is no loss)
    let going: Vec<&(usize, Pointer)> = going.iter().filter(|(at, _)| !reading.may_go(&jobs[*at].path)).collect();
    // (each content once, however many files have it)
    let mut contents = going.clone();
    contents.sort_by(|one, other| one.1.oid.cmp(&other.1.oid));
    contents.dedup_by(|one, other| one.1.oid == other.1.oid);
    let flushes = flush::here();
    let looked = parallel_with(
        &contents,
        &stop,
        || flushes.follow(),
        |(), (_, pointer)| leaving::is_only_copy(&store, pointer, reading),
    );
    reading.check()?;
    let mut only: Vec<(usize, &Pointer)> = Vec::new();
    for ((at, pointer), answer) in contents.iter().zip(looked) {
        match answer {
            Some(Ok(false)) => {}
            // (an object that cannot be read or flushed is as good as none: the file is stored)
            Some(Ok(true) | Err(_)) | None => only.push((*at, pointer)),
        }
    }

    // the room for both; what a removed file had is free before the first write
    coming_to.sort_unstable();
    let mut coming: Vec<(&str, u64)> =
        missing.iter().map(|missing| (missing.pointer.oid.as_str(), missing.pointer.size)).collect();
    coming.sort_unstable();
    coming.dedup();
    let coming = coming.iter().fold(0u64, |sum, (_, size)| sum.saturating_add(*size));
    let keeping = only.iter().fold(coming, |sum, (_, pointer)| sum.saturating_add(pointer.size));
    if arriving != 0 || keeping != 0 {
        let gone = |job: &Job| if job.seen.kind == Kind::File && job.old.is_some() { job.seen.len } else { 0 };
        let removed = jobs.iter().filter(|job| job.new.is_none()).fold(0u64, |sum, job| sum.saturating_add(gone(job)));
        let is_large = |at: usize, job: &Job| job.lfs.is_some() || coming_to.binary_search(&at).is_ok();
        let large = jobs.iter().enumerate().filter(|(at, job)| is_large(*at, job));
        // (a copy that is there has its room already)
        let comes = |job: &Job| if job.lfs.as_ref().is_some_and(|of| of.ahead.is_there()) { 0 } else { job.size };
        let written: Vec<(u64, u64)> = large.map(|(_, job)| (comes(job), gone(job))).collect();
        let growing = space::needed(&written, removed, MOST_WRITERS);
        room_for(operation, workdir, &store, growing, keeping)?;
    }
    if !missing.is_empty() {
        return Err(not_here(missing));
    }
    let shares = super::sharing::here();
    let kept = parallel_with(
        &only,
        &stop,
        || {
            flushes.follow();
            shares.follow();
        },
        |(), (at, pointer)| {
            let path = &jobs[*at].path;
            leaving::keep(&store, &workdir.join(path), pointer, reading).map_err(|reason| format!("{path} ({reason})"))
        },
    );
    // (what is in the store already does no harm there)
    reading.check()?;
    let failed: Vec<String> = kept.into_iter().flatten().filter_map(std::result::Result::err).collect();
    if !failed.is_empty() {
        return Err(refuse(format!(
            "Git LFS: a file whose content is only in the working folder stays: {}",
            named(&failed)
        )));
    }
    reading.settle_folders(&store).map_err(|error| {
        refuse(format!("Git LFS: a content could not be stored with the Git LFS objects ({error})"))
    })?;
    for (at, pointer) in going {
        reading.is_kept(&jobs[*at].path, store.shown(&pointer.oid, workdir));
    }
    Ok(())
}

/// The refusal of a move whose contents are not here; `reading` gets the list when it can be asked for.
pub(super) fn not_here(
    operation: &str,
    missing: Vec<Missing>,
    damaged: &std::collections::BTreeSet<String>,
    reading: &Reading,
) -> anyhow::Error {
    let paths: Vec<String> = missing
        .iter()
        .map(|missing| match damaged.contains(&missing.path) {
            true => format!("{}, damaged in .git/lfs", missing.path),
            false => missing.path.clone(),
        })
        .collect();
    let (what_now, then) = match reading.can_ask() {
        // (shown where nobody can be asked)
        true => (
            "there is no remote to get it from",
            ". Add a remote, or set lfs.url to the address of the server that has it",
        ),
        false => {
            let what_now = "Simple Git Desktop can't download it here yet. To get it, run “git lfs fetch <remote> \
                            <branch>” in a terminal and try again";
            (what_now, "")
        }
    };
    if reading.can_ask() {
        reading.is_missing(missing);
    }
    let text = format!(
        "Git LFS: the content of {} is not in this repository yet ({}), and {what_now}; nothing was changed{then}",
        if paths.len() == 1 { "1 file".to_string() } else { format!("{} files", paths.len()) },
        named(&paths)
    );
    unsupported_error(operation.to_string(), text)
}

/// Refuses when the disks have no room for what the working folder grows by and for what comes into the store.
fn room_for(operation: &str, workdir: &Path, store: &Store, growing: u64, keeping: u64) -> Result<()> {
    let needs = if space::same_disk(workdir, store.root()) {
        vec![(workdir, growing.saturating_add(keeping))]
    } else {
        vec![(workdir, growing), (store.root(), keeping)]
    };
    for (folder, needed) in needs {
        let free = if super::failpoint("lfs:space").is_ok() { space::free(folder) } else { Some(0) };
        if let Some(free) = free
            && needed > free
        {
            let text = format!(
                "Git LFS: the disk is too full: {} MB are needed and {} MB are free; nothing was changed",
                needed.div_ceil(1_000_000),
                free / 1_000_000
            );
            return Err(unsupported_error(operation.to_string(), text));
        }
    }
    Ok(())
}

/// Whether one of `changes` brings a pointer whose content is not here. Which files the rules name is not asked, so this can
/// say yes too often, and costs little where there is no large file.
pub(super) fn may_lack_contents(repo: &Repository, changes: &[Change]) -> bool {
    let Ok(odb) = repo.odb() else { return false };
    let store = Store::of(repo.commondir());
    changes.iter().filter_map(|change| change.new).any(|(id, mode)| {
        mode & 0o170000 == 0o100000
            && odb.read_header(id).is_ok_and(|(size, _)| size < pointer::LIMIT)
            && odb.read(id).ok().and_then(|blob| pointer::decode(blob.data())).is_some_and(|p| !store.seems_to_have(&p))
    })
}

/// What [`look_ahead`] finds missing. Whatever else speaks against the move is not said: the move itself finds that.
pub(super) fn missing_ahead(
    git: &Git,
    repo: &Repository,
    tree: &git2::Tree<'_>,
    operation: &str,
    changes: &[Change],
    reading: &Reading,
) -> Vec<Missing> {
    let rules = PickRules { repo, tree: worktree_guard::TreeRules::of_tree(repo, tree) };
    let workdir = repo.workdir().expect("a pick has a working folder");
    let _ = look_ahead_by(git, repo, workdir, Some(tree), &rules, operation, changes, reading);
    reading.take_missing()
}

/// The rules that the pick itself follows ([`ReadOrder::IndexThenFile`]): the tree's, and in a folder where there are none a
/// `.gitattributes` that is only in the working folder. One that the index has goes with the commit that removes it.
struct PickRules<'a> {
    repo: &'a Repository,
    tree: worktree_guard::TreeRules<'a>,
}

impl IndexBlobs for PickRules<'_> {
    fn attribute_blob(&self, path: &str) -> std::result::Result<IndexBlob, crate::errors::Decline> {
        let found = self.tree.attribute_blob(path)?;
        let is_untracked = || {
            let file = self.repo.workdir()?.join(path);
            std::fs::symlink_metadata(file).ok()?;
            let index = self.repo.index().ok()?;
            Some([0, 2].iter().all(|stage| index.get_path(Path::new(path), *stage).is_none()))
        };
        match found {
            IndexBlob::Removed if is_untracked() == Some(true) => Ok(IndexBlob::Absent),
            found => Ok(found),
        }
    }
}

/// The large files that a move to `tree` needs and that are not here, before the person's changes are out of its way
/// ([`super::large_files_for_switch`]): only the trees are compared. An object counts as here when it has the right size; it is
/// not read, so that this costs little where nothing is missing. The move itself proves everything.
pub(super) fn look_ahead(
    git: &Git,
    repo: &Repository,
    tree: &git2::Tree<'_>,
    operation: &str,
    changes: &[Change],
    reading: &Reading,
) -> Result<()> {
    let workdir = repo.workdir().expect("a switch has a working folder");
    look_ahead_by(
        git,
        repo,
        workdir,
        None,
        &worktree_guard::TreeRules::of_tree(repo, tree),
        operation,
        changes,
        reading,
    )
}

/// The same for the files of a worktree that is still to be made, somewhere below `place`.
pub(crate) fn look_ahead_of_a_new_folder(
    git: &Git,
    repo: &Repository,
    place: &Path,
    tree: &git2::Tree<'_>,
    operation: &str,
    changes: &[Change],
    reading: &Reading,
) -> Result<()> {
    look_ahead_by(
        git,
        repo,
        place,
        Some(tree),
        &worktree_guard::TreeRules::of_tree(repo, tree),
        operation,
        changes,
        reading,
    )
}

/// `made`: the tree whose `.lfsconfig` counts, where the one that is here now does not (a new folder, a later pick).
#[allow(clippy::too_many_arguments)]
fn look_ahead_by(
    git: &Git,
    repo: &Repository,
    workdir: &Path,
    made: Option<&git2::Tree<'_>>,
    rules: &dyn IndexBlobs,
    operation: &str,
    changes: &[Change],
    reading: &Reading,
) -> Result<()> {
    let refuse =
        |what: String| unsupported_error(operation.to_string(), format!("Git LFS: {what}; nothing was changed"));
    let stop = AtomicBool::new(false);
    let files: Vec<(&str, Oid)> = changes
        .iter()
        .filter_map(|change| {
            change.new.filter(|(_, mode)| mode & 0o170000 == 0o100000).map(|(id, _)| (&*change.path, id))
        })
        .collect();
    let config = repo.config().and_then(|mut config| config.snapshot()).map_err(|error| super::fatal(&error))?;
    // (another program behind the filter: the switch refuses that)
    if files.is_empty() || settings::foreign(&config).is_some() {
        return Ok(());
    }
    // The rules come first: where they name no large file, no blob is read.
    let attributes = FilterCheck::new(git, repo, operation, ReadOrder::IndexThenFile)?;
    let mut named_large = Vec::new();
    for (path, id) in files {
        let resolved =
            attributes.resolve(path, rules).map_err(|reason| super::guards::undecided(operation, &reason))?;
        if without_lfs(resolved, true).1 {
            named_large.push((path, id));
        }
    }
    let objects = super::Objects::of(repo);
    let pointers = parallel_lent(
        0,
        &named_large,
        &stop,
        Some(repo.odb().ok()),
        || objects.open().ok(),
        |odb, (_, id)| {
            let odb = odb.as_ref()?;
            let is_small = odb.read_header(*id).is_ok_and(|(size, _)| size < pointer::LIMIT);
            is_small.then(|| odb.read(*id).ok()).flatten().and_then(|blob| pointer::decode(blob.data()))
        },
        &|| {},
        1,
    );
    reading.check()?;
    let large: Vec<(&str, Pointer)> =
        named_large.iter().zip(pointers).filter_map(|((path, _), pointer)| Some((*path, pointer.flatten()?))).collect();
    if large.is_empty() {
        return Ok(());
    }
    if let Some(name) = settings::other_store(&config) {
        return Err(refuse(format!("{name} is set, which is not followed here yet")));
    }
    let smudge = Smudge::of(git, repo, &config).map_err(&refuse)?;
    if !smudge.wants_contents() {
        return Ok(());
    }
    if let Some((path, _)) = large.iter().find(|(_, pointer)| pointer.extended) {
        return Err(refuse(format!("{path} (its pointer names an extension, a program that is not run)")));
    }
    let store = Store::of(repo.commondir());
    let mut missing: Vec<Missing> = large
        .iter()
        .filter(|(_, pointer)| !store.seems_to_have(pointer))
        .map(|(path, pointer)| Missing { pointer: pointer.clone(), path: path.to_string() })
        .collect();
    if !missing.is_empty() {
        let brought = || changes.iter().find(|change| change.path == left_out::FILE);
        let left_out = match made {
            Some(tree) => LeftOut::of_tree(repo, &config, tree),
            None => LeftOut::of_move(repo, &config, brought().map(|change| change.new)),
        };
        let said = |reason: String| refuse(format!("Git LFS: {reason}"));
        let left_out = left_out.map_err(said)?;
        for file in std::mem::take(&mut missing) {
            reading.check()?;
            if left_out.by(&file.path).map_err(said)?.is_none() {
                missing.push(file);
            }
        }
    }
    // (without a list to end with, the person gets pointers)
    if missing.is_empty() || !reading.can_ask() {
        return Ok(());
    }
    let on_disk = |path: &str| std::fs::symlink_metadata(workdir.join(path)).map_or(0, |found| found.len());
    let gone = |change: &&Change| change.old.is_some() && change.new.is_none();
    let removed = changes.iter().filter(gone).fold(0u64, |sum, change| sum.saturating_add(on_disk(&change.path)));
    let had: std::collections::HashSet<&str> =
        changes.iter().filter(|change| change.old.is_some()).map(|change| change.path.as_str()).collect();
    let old = |path: &str| if had.contains(path) { on_disk(path) } else { 0 };
    let written: Vec<(u64, u64)> = large.iter().map(|(path, pointer)| (pointer.size, old(path))).collect();
    let mut coming: Vec<(&str, u64)> =
        missing.iter().map(|missing| (missing.pointer.oid.as_str(), missing.pointer.size)).collect();
    coming.sort_unstable();
    coming.dedup();
    let coming = coming.iter().fold(0u64, |sum, (_, size)| sum.saturating_add(*size));
    room_for(operation, workdir, &store, space::needed(&written, removed, MOST_WRITERS), coming)?;
    Err(not_here(operation, missing, &std::collections::BTreeSet::new(), reading))
}

#[cfg(test)]
mod blob_tests {
    use super::*;
    use crate::index_tests::common::{self, Sandbox, run, run_input};

    /// The longest pointer there is: its extension has a long name.
    fn longest() -> String {
        let text = |name: usize| {
            let digest = "0123456789abcdef".repeat(4);
            let extension = format!("ext-0-{} sha256:{digest}", "n".repeat(name));
            let version = "version https://git-lfs.github.com/spec/v1";
            format!("{version}\n{extension}\noid sha256:{digest}\nsize 12345\n")
        };
        let text = text(pointer::LIMIT - 1 - text(0).len());
        assert_eq!(text.len(), pointer::LIMIT - 1);
        assert!(pointer::decode(text.as_bytes()).is_some());
        text
    }

    fn file_of(repo: &Path, id: &str) -> std::path::PathBuf {
        repo.join(".git/objects").join(&id[..2]).join(&id[2..])
    }

    #[test]
    fn the_longest_pointer_fits_into_the_bound_also_when_nothing_is_compressed() {
        crate::network_stage::in_own_process(
            "native_write::worktree_lfs::blob_tests::the_longest_pointer_fits_into_the_bound_also_when_nothing_is_compressed",
            || {
                let sandbox = Sandbox::new("longest_pointer");
                let repo = sandbox.init("repo");
                run(&repo, &["config", "core.looseCompression", "0"]);
                let id = run_input(&repo, &longest(), &["hash-object", "-w", "--stdin"]);
                let length = std::fs::metadata(file_of(&repo, id.trim())).unwrap().len();
                assert!((1_034..=POINTERS_OBJECT).contains(&length), "{length}");
                let opened = Repository::open(&repo).unwrap();
                let id = Oid::from_str(id.trim()).unwrap();
                assert_eq!(may_be_pointers(&opened, &[id], &AtomicBool::new(false)), HashSet::from([id]));
            },
        );
    }

    /// However the objects are stored, and in whose store: the pointers, what cannot be read, and the small ones that have a file
    /// of their own here, which is not opened.
    #[test]
    fn a_blob_that_is_no_pointer_is_known_for_what_it_is() {
        crate::network_stage::in_own_process(
            "native_write::worktree_lfs::blob_tests::a_blob_that_is_no_pointer_is_known_for_what_it_is",
            || {
                let sandbox = Sandbox::new("no_pointer");
                let repo = sandbox.init("repo");
                let large: String = (0..4_000u32).map(|n| format!("{:08x}\n", n.wrapping_mul(2_654_435_761))).collect();
                let as_long_as_one = "a line of a text that is as long as a pointer\n".repeat(12);
                let short = pointer::text(&"0123456789abcdef".repeat(4), 7);
                let nearly = short.replace("version", "Version");
                let texts = [("short", "text\n"), ("large", &large), ("as-long", &as_long_as_one), ("nearly", &nearly)];
                for (name, text) in texts.into_iter().chain([("pointer", short.as_str()), ("longest", &longest())]) {
                    sandbox.write(&repo, name, text);
                }
                sandbox.commit(&repo, "one");
                let id = |name: &str| Oid::from_str(run(&repo, &["rev-parse", name]).trim()).unwrap();
                let others = texts.map(|(name, _)| id(&format!("HEAD:{name}")));
                let missing = Oid::from_str(&"1".repeat(common::id_digits())).unwrap();
                let wanted = HashSet::from([id("HEAD:pointer"), id("HEAD:longest"), missing]);
                let all: Vec<Oid> =
                    others.into_iter().chain([id("HEAD^{tree}")]).chain(wanted.iter().copied()).collect();
                let all_but_the_large: HashSet<Oid> = all.iter().copied().filter(|id| *id != others[1]).collect();
                let ask =
                    |folder: &Path| may_be_pointers(&Repository::open(folder).unwrap(), &all, &AtomicBool::new(false));
                assert!(std::fs::metadata(file_of(&repo, &others[1].to_string())).unwrap().len() > POINTERS_OBJECT);
                assert_eq!(ask(&repo), all_but_the_large, "each in a file");
                let borrower = sandbox.path(&["borrower"]);
                run(&repo, &["clone", "--quiet", "--shared", ".", &borrower.to_string_lossy()]);
                assert_eq!(ask(&borrower), wanted, "in the store of another repository");
                run(&repo, &["gc", "--quiet"]);
                assert!(!file_of(&repo, &others[1].to_string()).exists());
                assert_eq!(ask(&repo), wanted, "in a pack");
            },
        );
    }
}
