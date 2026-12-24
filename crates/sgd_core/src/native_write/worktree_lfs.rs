//! The part of the proof of a move ([`super::worktree_guard`]) that is about Git LFS: what each written file gets, which
//! contents exist only in a working file that goes, and whether the disks have room. Nothing is changed before all of it
//! is settled; the contents that have to be kept go into the store last, when the move is sure to begin.

use super::worktree_writer::{Job, Kind, SYMLINK, parallel, parallel_with};
use super::{flush, worktree_guard};
use crate::Git;
use crate::lfs::leaving::{self, State};
use crate::lfs::pointer::Pointer;
use crate::lfs::smudge::{Smudge, Unwritable, Written};
use crate::lfs::store::{Reading, Store, named};
use crate::lfs::{pointer, settings, space};
use crate::native_patch::attributes::{Resolved, Setting};
use crate::native_patch::convert::{Converter, Plan};
use crate::process::unsupported_error;
use anyhow::Result;
use git2::{Oid, Repository};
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

/// Whether the repository shows that a working file may hold a content that only Git LFS has. git-lfs makes its folder and
/// writes its setting in every repository where it handles a file, a clone without the contents too
/// (tests/native_lfs_switch.rs asks it), and the app makes the folder. With neither of them no file is read for it. That is
/// likely and not certain: both can be deleted. The removal of a worktree knows its pointers and asks again
/// ([`Reading::finds_pointers`]).
pub(super) fn may_have_contents(repo: &Repository, config: &git2::Config) -> bool {
    std::fs::symlink_metadata(Store::of(repo.commondir()).root()).is_ok()
        || !matches!(crate::config_value::setting(config, "lfs.repositoryformatversion"), Ok(None))
}

/// A blob of the size of a pointer that is one.
pub(super) fn is_pointer(repo: &Repository, id: Oid) -> bool {
    let small = repo.odb().and_then(|odb| odb.read_header(id)).is_ok_and(|(size, _)| size < pointer::LIMIT);
    small && repo.find_blob(id).is_ok_and(|blob| pointer::decode(blob.content()).is_some())
}

/// Reads the working file of a Git LFS file and compares it with its entry in the index.
pub(super) fn state(
    repo: &Repository,
    converter: &Converter,
    file: &Path,
    id: Oid,
    plan: Plan,
    reading: &Reading,
) -> std::result::Result<State, String> {
    let blob = repo.find_blob(id).map_err(|error| error.message().to_string())?;
    let worktree = converter.to_worktree(plan, blob.content(), id);
    leaving::state(file, blob.content(), &worktree, reading).map_err(|error| super::path_removal::reason(&error))
}

/// Whether the working `file` holds what the move writes there: the content of the pointer, or the pointer itself.
pub(super) fn holds(
    repo: &Repository,
    converter: &Converter,
    file: &Path,
    id: Oid,
    plan: Plan,
    reading: &Reading,
) -> bool {
    let Ok(blob) = repo.find_blob(id) else { return false };
    let worktree = converter.to_worktree(plan, blob.content(), id);
    leaving::state(file, blob.content(), &worktree, reading).is_ok_and(|state| state != State::Changed)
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
    let written: Vec<(usize, Oid, u32, Plan)> = written
        .iter()
        .filter(|&&at| !jobs[at].already)
        .filter_map(|&at| jobs[at].new.map(|(id, mode)| (at, id, mode, jobs[at].plan.unwrap_or(VERBATIM))))
        .filter(|(_, id, mode, _)| *mode != SYMLINK && is_pointer(repo, *id))
        .collect();
    let mut arriving = 0u64;
    if !written.is_empty() {
        let smudge = Smudge::of(git, repo, &config).map_err(|reason| refuse(format!("Git LFS: {reason}")))?;
        let decided = parallel_with(
            &written,
            &stop,
            || Repository::open(workdir).ok(),
            |worker_repo, (_, id, mode, plan)| {
                let blob = worker_repo
                    .as_ref()
                    .and_then(|repo| worktree_guard::expected_bytes(repo, converter, *plan, *id, *mode));
                match blob {
                    Some(blob) => smudge.decide(&blob, reading),
                    None => Err(Unwritable::Other("its pointer could not be read".to_string())),
                }
            },
        );
        reading.check()?;
        let (mut missing, mut other) = (Vec::new(), Vec::new());
        for ((at, ..), decision) in written.iter().zip(decided) {
            let job = &mut jobs[*at];
            match decision.unwrap_or_else(|| Err(Unwritable::Other("it was not looked at".to_string()))) {
                Ok(Written::Blob) => {}
                Ok(Written::Content(source)) => {
                    job.size = source.pointer.size;
                    arriving = arriving.saturating_add(source.pointer.size);
                    job.lfs = Some(source);
                }
                Err(Unwritable::Missing) if reading.gets_a_pointer(&job.path) => {}
                Err(Unwritable::Missing) => missing.push(job.path.clone()),
                Err(Unwritable::Other(reason)) => other.push(format!("{} ({reason})", job.path)),
            }
        }
        if !other.is_empty() {
            return Err(refuse(format!("Git LFS: {}", named(&other))));
        }
        if !missing.is_empty() {
            return Err(refuse(format!(
                "Git LFS: the content of {} is not in this repository yet ({}), and Simple Git Desktop can't download it \
                 yet. To get it, run “git lfs fetch <remote> <branch>” in a terminal and try again",
                if missing.len() == 1 { "1 file".to_string() } else { format!("{} files", missing.len()) },
                named(&missing)
            )));
        }
    }

    // what goes, and is nowhere else (what a merge wrote into a file in conflict is no loss)
    let going: Vec<&(usize, Pointer)> = going.iter().filter(|(at, _)| !reading.may_go(&jobs[*at].path)).collect();
    let looked = parallel(&going, &stop, |(_, pointer)| leaving::is_only_copy(&store, pointer, reading));
    reading.check()?;
    let mut only: Vec<(usize, &Pointer)> = Vec::new();
    for ((at, pointer), answer) in going.iter().zip(looked) {
        match answer {
            Some(Ok(false)) => {}
            // (an object that cannot be read is as good as none: the file is stored)
            Some(Ok(true) | Err(_)) | None => only.push((*at, pointer)),
        }
    }
    only.sort_by(|one, other| one.1.oid.cmp(&other.1.oid));
    only.dedup_by(|one, other| one.1.oid == other.1.oid);

    // the room for both; what a removed file had is free before the first write
    let keeping = only.iter().fold(0u64, |sum, (_, pointer)| sum.saturating_add(pointer.size));
    if arriving != 0 || keeping != 0 {
        let gone = |job: &Job| if job.seen.kind == Kind::File && job.old.is_some() { job.seen.len } else { 0 };
        let removed = jobs.iter().filter(|job| job.new.is_none()).fold(0u64, |sum, job| sum.saturating_add(gone(job)));
        let written: Vec<(u64, u64)> =
            jobs.iter().filter(|job| job.lfs.is_some()).map(|job| (job.size, gone(job))).collect();
        let growing = space::needed(&written, removed, MOST_WRITERS);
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
                return Err(refuse(format!(
                    "Git LFS: the disk is too full: {} MB are needed and {} MB are free",
                    needed.div_ceil(1_000_000),
                    free / 1_000_000
                )));
            }
        }
    }
    let flushes = flush::here();
    let kept = parallel_with(
        &only,
        &stop,
        || flushes.follow(),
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
    for (at, pointer) in going {
        reading.is_kept(&jobs[*at].path, store.shown(&pointer.oid, workdir));
    }
    Ok(())
}
