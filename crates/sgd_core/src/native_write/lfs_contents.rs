//! "Download LFS files": the files of the working folder that still hold their Git LFS pointer get their content, as with
//! `git lfs pull`. After a clone, a download that failed, or a conflict that ended without a server.
//!
//! It is a move in which nothing changes for Git: each file goes from its entry to the same entry, through the proof and the
//! writer that every other write of the working folder goes through. Only a file that holds exactly its pointer takes part.
//! What the person changed or deleted stays as it is. (`git lfs pull` brings a deleted file back, and stages an executable bit
//! that was changed.)
//!
//! What can't be had is no reason to leave the others: they are written, and the answer names the rest.

use super::checkout_guards::Change;
use super::guards::{FileView, FilterCheck, IndexView};
use super::index_txn::{IndexTxn, Settings};
use super::leading_link::leading_link;
use super::sparse_move::SKIP_WORKTREE;
use super::worktree_guard::{self, MoveRequest, Wording};
use super::{fatal, worktree_lfs, worktree_writer};
use crate::index::IndexFile;
use crate::lfs::bring::{self, Round};
use crate::lfs::leaving::State;
use crate::lfs::left_out::{self, LeftOut};
use crate::lfs::pointer::{self, Pointer};
use crate::lfs::settings;
use crate::lfs::store::{Held, Reading, Store};
use crate::native_patch::attributes::{FolderRules, IndexBlobs, ReadOrder, Setting};
use crate::native_patch::convert::Converter;
use crate::object_id::Format;
use crate::process::{git_error, unsupported_error};
use crate::progress::Progress;
use crate::{Cancel, Git, RepositoryLocation, WriteKind};
use anyhow::Result;
use git2::{Index, Oid, Repository};
use std::borrow::Cow;

const OP: &str = "download LFS files";

const WORDING: Wording = Wording {
    verb: "the download",
    keep_advice: "They were changed while the files were downloaded. Try again.",
    move_advice: "",
    during: "it was still being written",
    working_file_attributes_first: true,
    ..Wording::SWITCH
};

/// `git update-index --assume-unchanged`.
const ASSUME_UNCHANGED: u16 = 0x8000;
const STAGE: u16 = 0x3000;

/// What [`Git::download_large_files`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LargeFilesDownloaded {
    /// The files that have their content now, in the order of their paths.
    pub written: Vec<String>,
    /// The files whose content could not be had. They keep their pointers.
    pub not_downloaded: Vec<String>,
    /// Sentences for the person: why some have no content, and what else was left as it is.
    pub notices: Vec<String>,
}

/// A file that holds its pointer.
struct Waiting {
    path: String,
    id: Oid,
    mode: u32,
    pointer: Pointer,
}

/// An entry of the index, whoever read it.
struct Entry<'a> {
    path: Cow<'a, str>,
    id: Oid,
    mode: u32,
    /// The size of the file when the entry was made.
    size: u32,
    is_left_out: bool,
    is_assumed: bool,
}

/// What libgit2 read. (No pointer of git-lfs has a name on every system that is no text, and a move names its files as text.)
fn entries_of(index: &Index) -> impl Iterator<Item = Option<Entry<'static>>> {
    index.iter().map(|entry| {
        if entry.flags & STAGE != 0 {
            return None;
        }
        Some(Entry {
            path: Cow::Owned(String::from_utf8(entry.path).ok()?),
            id: entry.id,
            mode: entry.mode,
            size: entry.file_size,
            is_left_out: entry.flags_extended & SKIP_WORKTREE != 0,
            is_assumed: entry.flags & ASSUME_UNCHANGED != 0,
        })
    })
}

/// What the engine read itself.
fn entries_in(index: &IndexFile) -> impl Iterator<Item = Option<Entry<'_>>> {
    index.entries.iter().map(|entry| {
        if entry.stage != 0 || entry.invalid_text {
            return None;
        }
        Some(Entry {
            path: Cow::Borrowed(&entry.path),
            id: index.oid(entry).ok()?,
            mode: entry.mode,
            size: entry.stat.size,
            is_left_out: entry.skip_worktree,
            is_assumed: entry.assume_valid,
        })
    })
}

/// The files of the index that hold their pointers, and those that can't get a content, with the reason. No other file is
/// read, whatever its size: the index says which ones are small enough, and the rules which ones Git LFS has.
///
/// `and_half_done`: also those that have their content already but not the entry for it, as after a killed download. These are
/// read whole.
///
/// The app asks this after every write, and most repositories have no rule for Git LFS: there only the folders are looked at.
fn waiting<'a>(
    git: &Git,
    repo: &Repository,
    entries: impl Iterator<Item = Option<Entry<'a>>>,
    view: &dyn IndexBlobs,
    and_half_done: bool,
    reading: &Reading,
) -> Result<(Vec<Waiting>, Vec<String>)> {
    let (mut found, mut left) = (Vec::new(), Vec::new());
    let Some(workdir) = repo.workdir() else { return Ok((found, left)) };
    let config = repo.config().and_then(|mut config| config.snapshot()).map_err(|error| fatal(&error))?;
    let filemode = Settings::of(&config).filemode;
    let converter = Converter::from_config(&config).map_err(|reason| unsupported_error(OP, reason))?;
    let rules = FilterCheck::new(git, repo, OP, ReadOrder::FileThenIndex)?;
    // (there a file outside the patterns that is there all the same counts for Git)
    let is_sparse = super::sparse_move::is_on(repo, OP)?;
    let ids = Format::of(repo).map_err(|error| fatal(&error))?;
    let moved = worktree_writer::Record::load(repo.path(), ids).map(|record| record.files).unwrap_or_default();
    let odb = repo.odb().map_err(|error| fatal(&error))?;
    let could_be = |size: u32| size == 0 || (pointer::SHORTEST..pointer::LIMIT).contains(&(size as usize));
    let lfs = Setting::Value(settings::FILTER.to_string());
    let mut last: Option<(String, Option<FolderRules>)> = None;
    for (at, entry) in entries.enumerate() {
        if at % 1024 == 0 {
            reading.check()?;
        }
        let Some(entry) = entry else { continue };
        let is_left_out = entry.is_left_out;
        if entry.mode & 0o170000 != 0o100000 || !could_be(entry.size) || (is_left_out && !is_sparse) {
            continue;
        }
        let path = &*entry.path;
        let folder = path.rfind('/').map_or("", |slash| &path[..slash]);
        // (the files of a folder come one after the other)
        if last.as_ref().is_none_or(|(of, _)| of != folder) {
            let of_folder = rules.of_folder(folder, view).map_err(|decline| super::guards::undecided(OP, &decline))?;
            last = Some((folder.to_string(), Some(of_folder).filter(|rules| rules.can_give("filter", &lfs))));
        }
        let Some((_, Some(of_folder))) = &last else { continue };
        if !of_folder.may_give(path, "filter", &lfs) {
            continue;
        }
        let (resolved, true) = worktree_lfs::without_lfs(of_folder.resolve(path), true) else { continue };
        if !odb.read_header(entry.id).is_ok_and(|(size, _)| size < pointer::LIMIT) {
            continue;
        }
        let Some(pointer) = odb.read(entry.id).ok().and_then(|blob| pointer::decode(blob.data())) else { continue };
        let file = workdir.join(path);
        let meta = match std::fs::symlink_metadata(&file) {
            Ok(meta) => meta,
            // (a download that was killed between the two names: the person deleted nothing)
            Err(error)
                if crate::not_there::is_missing(&error)
                    && !is_left_out
                    && moved.get(path) == Some(&(entry.id, entry.mode)) =>
            {
                if !pointer.extended && leading_link(workdir, path).is_none() {
                    found.push(Waiting { path: path.to_string(), id: entry.id, mode: entry.mode, pointer });
                }
                continue;
            }
            Err(_) => continue,
        };
        let is_small = meta.len() < pointer::LIMIT as u64;
        let is_half_done = and_half_done && entry.size != 0 && meta.len() == pointer.size;
        if !meta.is_file() || leading_link(workdir, path).is_some() || !(is_small || is_half_done) {
            continue;
        }
        let Ok(plan) = converter.plan(&resolved) else {
            // (what the file holds is not known here)
            left.push(format!("{path} also has a text encoding set, so “Download LFS files” leaves it as it is"));
            continue;
        };
        let is_waiting = match worktree_lfs::state(repo, &converter, &file, entry.id, plan, reading) {
            Ok(State::Blob) => true,
            Ok(State::Content(_)) => and_half_done && meta.len() != u64::from(entry.size),
            Ok(State::Changed) | Err(_) => false,
        };
        reading.check()?;
        if !is_waiting {
            continue;
        }
        if pointer.extended {
            left.push(format!(
                "{path} needs a Git LFS extension program, which this app does not run; its pointer stays"
            ));
        } else if entry.is_assumed {
            left.push(format!("{path} is marked “assume unchanged” and keeps its Git LFS pointer"));
        } else if filemode && is_executable(&meta) != (entry.mode & 0o100 != 0) {
            left.push(format!("You changed whether {path} is executable; its Git LFS pointer stays"));
        } else {
            found.push(Waiting { path: path.to_string(), id: entry.id, mode: entry.mode, pointer });
        }
    }
    Ok((found, left))
}

#[cfg(unix)]
fn is_executable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o100 != 0
}

#[cfg(not(unix))]
fn is_executable(_: &std::fs::Metadata) -> bool {
    false
}

/// One run of [`bring::rounds`].
fn download(
    git: &Git,
    location: &RepositoryLocation,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
    round: Round<'_>,
) -> Result<LargeFilesDownloaded> {
    cancel.check()?;
    let repo = super::open_for_write(git, location, OP)?;
    super::interrupted_merge::before_write(&repo, OP)?;
    super::stopped_switch::refuse(git, &repo, cancel)?;
    let config = repo.config().and_then(|mut config| config.snapshot()).map_err(|error| fatal(&error))?;
    if let Some(reason) = settings::foreign(&config) {
        return Err(unsupported_error(OP, format!("Git LFS: {reason}; nothing was changed")));
    }
    let mut txn = IndexTxn::begin(&super::resolved_folder(repo.path()), OP)?;
    let reading = Reading::that_wants_contents(cancel);
    let (mut files, notices) =
        waiting(git, &txn.repo, entries_of(&txn.index), &IndexView::new(&txn.repo, &txn.index), true, &reading)?;
    let mut done = LargeFilesDownloaded { notices, ..Default::default() };
    done.notices.extend(round.of_the_download().iter().cloned());
    let store = Store::of(txn.repo.commondir());
    let said = |reason: String| unsupported_error(OP, format!("Git LFS: {reason}; nothing was changed"));
    let left_out = LeftOut::here(&txn.repo, &config).map_err(said)?;
    let mut by = Vec::new();
    for file in std::mem::take(&mut files) {
        // (what is here is written all the same)
        match left_out.by(&file.path).map_err(said)? {
            Some(setting) if !matches!(store.find(&file.pointer, &reading, false), Ok(Held::Good(_))) => {
                by.push(setting)
            }
            _ => files.push(file),
        }
        reading.check()?;
    }
    let left = left_out::said(&by).into_iter();
    done.notices.extend(left.map(|said| format!("{said}: only the Git LFS pointer is there")));
    if let Some(why) = round.could_not_have() {
        // (each content is read here, and not again by the proof)
        let mut here = Vec::new();
        for file in files {
            match store.find(&file.pointer, &reading, false) {
                Ok(Held::Good(_)) => here.push(file),
                Ok(Held::Missing | Held::Damaged) | Err(_) => done.not_downloaded.push(file.path),
            }
            reading.check()?;
        }
        files = here;
        if files.is_empty() && !done.not_downloaded.is_empty() {
            return Err(bring::NothingWithoutIt.into());
        }
        if !done.not_downloaded.is_empty() {
            done.notices.insert(
                0,
                format!(
                    "{}. Only the Git LFS pointer is there. To try again, use “Download LFS files”",
                    why.said(&done.not_downloaded)
                ),
            );
        }
    }
    if files.is_empty() {
        return Ok(done);
    }

    super::failpoint("contents:listed")
        .map_err(|error| git_error(format!("fatal: {error}; nothing was changed"), 128))?;
    let changes: Vec<Change> = files
        .iter()
        .map(|file| Change {
            path: file.path.clone(),
            old: Some((file.id, file.mode)),
            new: Some((file.id, file.mode)),
        })
        .collect();
    let ids = Format::of(&txn.repo).map_err(|error| fatal(&error))?;
    // (the server is that of the branch the person is on)
    let head = txn.repo.head().and_then(|head| head.peel_to_commit()).map_or_else(|_| ids.zero(), |head| head.id());
    let from = bring::From { commit: head, reference: None, remote: None, stays: bring::NOTHING };
    let request = MoveRequest { git, location, operation: OP, wording: WORDING, changes: &changes, reading };
    let token = bring::listed_or_partly(&request.reading, &from, round, || {
        worktree_guard::prove_move(&request, &txn.repo, &txn.index)
    })?;
    cancel.check()?;

    let told = |done: usize, total: usize| {
        if let Some(progress) = progress {
            progress(Progress {
                percent: (total > 0).then(|| (done * 100 / total) as i32),
                completed: Some(done as i64),
                total: Some(total as i64),
                ..Progress::phase("Updating files", true)
            });
        }
    };
    let all = changes.len() + done.not_downloaded.len();
    let (written, stop) = match txn.move_files(token, Some(&told)) {
        Ok(applied) => {
            done.notices.extend(applied.notices);
            (applied.written, None)
        }
        Err(stopped) if !stopped.changed => {
            let error = git_error(format!("fatal: {}; no file was changed", stopped.cause), 128);
            return Err(stopped.unchanged(error));
        }
        // Each file that is written is whole. Its entry goes into the index all the same: without it Git takes the file for
        // changed, by its size.
        Err(mut stopped) => {
            let written = std::mem::take(&mut stopped.written);
            let paths = written.iter().map(|entry| entry.path.clone()).collect();
            for entry in &written {
                txn.index.add(entry).map_err(|error| fatal(&error))?;
            }
            (paths, Some(stopped))
        }
    };
    done.written = written.iter().filter_map(|path| String::from_utf8(path.clone()).ok()).collect();
    done.written.sort();
    txn.mark_fresh(written);
    let git_dir = txn.repo.path().to_path_buf();
    let saved = super::staging::smudge_racy_entries(&mut txn, git, OP).and_then(|()| txn.commit_if_changed());
    let tell = |cause: &str| {
        let count = done.written.len();
        let files =
            if count == 1 { "1 file has its content".to_string() } else { format!("{count} files have their content") };
        let others = if count < all { ", and the others keep their Git LFS pointers" } else { "" };
        super::partial_error(OP, format!("{files} now{others}. Cause: {cause}. Try again."))
    };
    if let Err(error) = saved {
        return Err(tell(&format!("the index could not be saved ({})", error.message())));
    }
    worktree_writer::forget_record(&git_dir);
    match stop {
        None => Ok(done),
        Some(stopped) if stopped.cancelled => Err(crate::Cancelled.into()),
        Some(stopped) => Err(tell(&stopped.cause)),
    }
}

impl Git {
    /// Downloads the large files (Git LFS) of this checkout that are not here yet, and gives every file that holds only its
    /// pointer its content, as `git lfs pull` does. A file that the person changed or deleted stays as it is, and so does what a
    /// sparse checkout leaves out. HEAD, the branches and what is staged stay as they are.
    ///
    /// What can't be had does not stop the others: they get their content, and the answer names the rest with the reason. It
    /// is an error when nothing could be had, and when the server asks for a sign-in or its certificate is not trusted
    /// ([`crate::needs_sign_in`], [`crate::untrusted_certificate`]); then no file was changed.
    ///
    /// `progress`: [`Progress::LARGE_FILES`] with the percent and "x of y MB" while the contents arrive, then "Updating files"
    /// with the number of files. `cancel` works at every moment, and the error is then [`crate::Cancelled`]: files that were
    /// written by then have their content, the others their pointers, and what arrived is kept for the next try.
    pub fn download_large_files(
        &self,
        location: &RepositoryLocation,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<LargeFilesDownloaded> {
        if !self.is_native() {
            return Err(unsupported_error(OP, "only the built-in engine does it; nothing was changed"));
        }
        self.in_write_lock_with_large_files(location, WriteKind::DownloadLargeFiles, cancel, progress, |round| {
            crate::repository::require_worktree(location)?;
            download(self, location, progress, cancel, round)
        })
    }

    /// The files of this checkout that hold only their Git LFS pointer, whether their content was downloaded or not: whether
    /// "Download LFS files" has something to do, also after a restart. One that `lfs.fetchexclude` or `lfs.fetchinclude` leaves
    /// out is not among them, unless its content is here. It asks no server and changes nothing, and it reads no
    /// file but those that can hold a pointer. Empty with Git.
    pub fn large_files_not_here(&self, location: &RepositoryLocation, cancel: &Cancel) -> Result<Vec<String>> {
        if !self.is_native() || location.worktree_path.is_none() {
            return Ok(Vec::new());
        }
        cancel.check()?;
        let repo = Repository::open(&location.git_directory).map_err(|error| fatal(&error))?;
        let config = repo.config().and_then(|mut config| config.snapshot()).map_err(|error| fatal(&error))?;
        if settings::foreign(&config).is_some() {
            return Ok(Vec::new());
        }
        let reading = Reading::new(cancel);
        // (the status has read the index after the same write, and keeps what it read. A split index names another file, and a
        // sparse one has folders for entries.)
        let ids = Format::of(&repo).map_err(|error| fatal(&error))?;
        let read =
            self.engine().indexes.read_unless(&location.git_directory.join("index"), ids, &|| cancel.is_cancelled());
        let whole = read.filter(|index| !index.has_extension("link") && !index.has_extension("sdir"));
        cancel.check()?;
        let (files, _) = match &whole {
            Some(index) => waiting(self, &repo, entries_in(index), &FileView(&repo, index), false, &reading)?,
            None => {
                let index = repo.index().map_err(|error| fatal(&error))?;
                waiting(self, &repo, entries_of(&index), &IndexView::new(&repo, &index), false, &reading)?
            }
        };
        // (a list that can't be followed is the download's to report)
        if !files.is_empty()
            && let Ok(left_out) = LeftOut::here(&repo, &config)
        {
            let store = Store::of(repo.commondir());
            let mut waiting = Vec::new();
            for file in &files {
                cancel.check()?;
                match left_out.by(&file.path) {
                    Ok(Some(_)) if !store.seems_to_have(&file.pointer) => {}
                    Ok(_) => waiting.push(file.path.clone()),
                    Err(_) => return Ok(files.into_iter().map(|file| file.path).collect()),
                }
            }
            return Ok(waiting);
        }
        Ok(files.into_iter().map(|file| file.path).collect())
    }
}
