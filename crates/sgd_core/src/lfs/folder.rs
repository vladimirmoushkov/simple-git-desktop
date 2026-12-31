//! The remote is a folder on this computer or on a network disk: its large files are in its own store, and nobody is asked.
//! Each is copied into a [`Part`], so it is compared with its pointer, flushed and named as one from a server is, and a copy
//! that was stopped goes on. The folder is only read then.
//!
//! A push puts its contents there, before any branch moves: [`Folder::compare`], then [`Folder::take`]. (git-lfs 3.8.1 gives the same file a second name where both are on
//! one disk. Then a damage to one is a damage to both, and two repositories have one copy between them.)

use super::fetch::{Fetched, MOST_AT_ONCE, Missing, Told};
use super::outgoing::Outgoing;
use super::part::Part;
use super::send::Sent;
use super::store::{Held, Reading, Seen, Store, was_cancelled};
use super::{settings, space, waiting};
use crate::errors::git_error;
use crate::native_write::{flush, sharing};
use crate::{Cancel, Git};
use anyhow::Result;
use git2::{Config, Repository};
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError, mpsc};
use std::time::SystemTime;

const OTHER_CONTENT: &str = "the folder has something else under its name in lfs/objects";
const PIECE: usize = 1024 * 1024;
/// How many files go into a folder at a time. (More gain nothing: each is flushed, and the disk is one.)
const MOST_TO_PUT: usize = 4;

pub(crate) struct Folder {
    path: PathBuf,
    store: Store,
}

/// What a folder has of the contents that a push needs there.
#[derive(Default)]
pub(crate) struct Compared {
    pub wanted: Vec<Outgoing>,
    /// It does not have them, and they are not in the store here.
    pub lacking: Vec<Outgoing>,
    /// It has something else under their names, or can't be read; with the reason.
    pub refused: Vec<(String, String)>,
}

/// The folder that `address` names, and what it is called in a message. A relative one begins at the top of the working
/// folder, as for a fetch and a push, and the repository there is the one these find.
pub(crate) fn of_address(git: &Git, repo: &Repository, config: &Config, address: &str) -> Result<(PathBuf, String)> {
    crate::network_policy::check_protocol_allowed(git, config, address)?;
    let path = crate::network_policy::local_path(address).expect("the address of a folder");
    let path = crate::paths::full_path(repo.workdir().unwrap_or(repo.path()).join(path));
    let path = crate::network_policy::repository_folder(path);
    let shown = crate::network_policy::shown_folder(address, &path);
    Ok((path, shown))
}

/// The disk has no room for `needed` bytes below `folder`.
fn room_for(folder: &Path, needed: u64) -> Result<()> {
    match space::free(folder).filter(|free| needed > *free) {
        None => Ok(()),
        Some(free) => Err(git_error(
            format!(
                "fatal: Git LFS: the disk is too full: {} MB are needed for the large files and {} MB are free",
                needed.div_ceil(1_000_000),
                free / 1_000_000
            ),
            128,
        )),
    }
}

enum Lost {
    /// Not this object, and why.
    Object(String),
    /// The next one would meet the same.
    Everything(anyhow::Error),
}

impl Folder {
    /// The repository at `path` that a push goes to: its top folder, its Git folder, or a linked worktree of it. Err: why its
    /// large files can't be had.
    pub(crate) fn open(path: &Path, shown: &str) -> std::result::Result<Folder, String> {
        Folder::of(Repository::open_target(path), path, shown)
    }

    /// The same for one that is only read, by a fetch.
    pub(crate) fn open_source(path: &Path, shown: &str) -> std::result::Result<Folder, String> {
        Folder::of(Repository::open_source(path), path, shown)
    }

    fn of(
        opened: std::result::Result<Repository, git2::Error>,
        path: &Path,
        shown: &str,
    ) -> std::result::Result<Folder, String> {
        let failed = |error: git2::Error| {
            let why = crate::config_value::said(&error);
            format!("the large files are in the repository {shown}, which can't be opened ({why})")
        };
        let repo = opened.map_err(failed)?;
        let config = repo.config().and_then(|mut config| config.snapshot()).map_err(failed)?;
        if let Some(name) = settings::other_store(&config) {
            return Err(format!("{name} is set in the repository {shown}, which is not followed here yet"));
        }
        Ok(Folder { path: path.to_path_buf(), store: Store::of(repo.commondir()) })
    }

    /// Looks for the contents of `files` there. What is there already is read whole and flushed: whoever put it there may have
    /// done neither, and the push may be the end of the only other copy. Nothing is written.
    pub(crate) fn compare(&self, here: &Store, files: &[Outgoing], reading: &Reading) -> Result<Compared> {
        let mut found = Compared::default();
        for file in files {
            reading.check()?;
            let held = self.store.look(&file.pointer, reading).and_then(|held| {
                if matches!(held, Held::Good(_)) {
                    self.is_durable(&file.pointer.oid, reading)?;
                }
                Ok(held)
            });
            match held {
                Ok(Held::Good(_)) => {}
                Ok(Held::Missing) if here.file_of(&file.pointer).is_none() => found.lacking.push(file.clone()),
                Ok(Held::Missing) => found.wanted.push(file.clone()),
                Ok(Held::Damaged) => found.refused.push((file.path.clone(), OTHER_CONTENT.to_string())),
                Err(error) if was_cancelled(&error) => return Err(crate::Cancelled.into()),
                Err(error) => found.refused.push((file.path.clone(), format!("it can't be read there: {error}"))),
            }
        }
        reading.settle_folders(&self.store).map_err(|error| {
            git_error(format!("fatal: Git LFS: the folder of the remote could not be flushed ({error})"), 128)
        })?;
        Ok(found)
    }

    /// (What belongs to somebody else can't be opened for a flush on every system.)
    fn is_durable(&self, oid: &str, reading: &Reading) -> std::io::Result<()> {
        match self.store.settle(oid, None, reading) {
            Err(error) if error.kind() == ErrorKind::PermissionDenied => Ok(()),
            done => done,
        }
    }

    /// Puts the contents of `wanted` there, from the store `here`: each goes into a file in `lfs/tmp`, is compared with its
    /// pointer and flushed, and only then gets its name. When this returns without a failure, the names are on the disk too.
    /// What has the name already is never written to. The rights are those that the settings of that repository give, whoever
    /// pushes. The first one that fails ends it, as the next would meet the same: what the others have half done goes.
    ///
    /// `at_once` go at a time, four at most; `has` is called in this thread.
    pub(crate) fn take(
        &self,
        here: &Store,
        wanted: &[Outgoing],
        at_once: usize,
        reading: &Reading,
        has: &dyn Fn(u64),
    ) -> Result<Sent> {
        room_for(self.store.root(), wanted.iter().fold(0, |sum: u64, file| sum.saturating_add(file.pointer.size)))?;
        let _sharing = sharing::enter();
        let fatal = |error: git2::Error| crate::native_write::fatal(&error);
        let repo = Repository::open_target(&self.path).map_err(fatal)?;
        let config = repo.config().and_then(|mut config| config.snapshot()).map_err(fatal)?;
        sharing::read(&repo, &config, "push")?;
        waiting::sweep(&self.store, SystemTime::now());
        let (next, has_failed) = (AtomicUsize::new(0), AtomicBool::new(false));
        let done = Mutex::new(Vec::new());
        let stops = || has_failed.load(Ordering::Relaxed) || reading.is_cancelled();
        let put = |has: &dyn Fn(u64)| {
            while !stops() {
                let at = next.fetch_add(1, Ordering::Relaxed);
                let Some(file) = wanted.get(at) else { return };
                let went = self.put(here, file, reading, &stops, has);
                if went.is_err() {
                    has_failed.store(true, Ordering::Relaxed);
                }
                done.lock().unwrap_or_else(PoisonError::into_inner).push((at, went));
            }
        };
        match at_once.min(MOST_TO_PUT).min(wanted.len()) {
            0 | 1 => put(has),
            workers => {
                let (flushes, shares) = (flush::here(), sharing::here());
                let (tell, hear) = mpsc::channel();
                std::thread::scope(|scope| {
                    for _ in 0..workers {
                        let (tell, put, flushes, shares) = (tell.clone(), &put, &flushes, &shares);
                        scope.spawn(move || {
                            flushes.follow();
                            shares.follow();
                            put(&|bytes| {
                                let _ = tell.send(bytes);
                            });
                        });
                    }
                    drop(tell);
                    // (until the last thread is done)
                    hear.iter().for_each(has);
                });
            }
        }
        reading.check()?;
        let mut done = done.into_inner().unwrap_or_else(PoisonError::into_inner);
        done.sort_by_key(|(at, _)| *at);
        let mut sent = Sent::default();
        for (at, went) in done {
            let file = &wanted[at];
            let failed = match went {
                Ok(()) => {
                    sent.arrived.push(file.pointer.oid.clone());
                    continue;
                }
                // (it stopped because of another one)
                Err(error) if was_cancelled(&error) => continue,
                Err(error) if error.kind() == ErrorKind::InvalidData => {
                    "what is in this repository is not the file that the pointer names".to_string()
                }
                Err(error) => format!("it could not be written there: {error}"),
            };
            sent.failed.push((file.path.clone(), failed));
        }
        reading.settle_folders(&self.store).map_err(|error| {
            git_error(format!("fatal: Git LFS: the folder of the remote could not be flushed ({error})"), 128)
        })?;
        Ok(sent)
    }

    fn put(
        &self,
        here: &Store,
        file: &Outgoing,
        reading: &Reading,
        stop: &dyn Fn() -> bool,
        has: &dyn Fn(u64),
    ) -> std::io::Result<()> {
        // (somebody else may have been faster since it was looked for)
        match self.store.look(&file.pointer, reading)? {
            Held::Good(_) => {
                has(file.pointer.size);
                return self.is_durable(&file.pointer.oid, reading);
            }
            Held::Damaged => return Err(std::io::Error::other(OTHER_CONTENT)),
            Held::Missing => {}
        }
        let from = here.file_of(&file.pointer).ok_or_else(|| std::io::Error::other("it is no longer here"))?;
        self.store.keep_telling(&from, &file.pointer, reading, stop, has)
    }

    /// Brings `wanted`, in which each object is once, into the store `to`. An error is one that ends everything: the person's
    /// Cancel, or a disk that is full.
    pub(crate) fn fetch(&self, to: &Store, wanted: &[Missing], cancel: &Cancel, told: Told<'_>) -> Result<Fetched> {
        let total = wanted.iter().fold(0, |sum: u64, missing| sum.saturating_add(missing.pointer.size));
        let here = wanted.iter().filter(|missing| self.store.seems_to_have(&missing.pointer));
        let coming = here.fold(0, |sum: u64, missing| sum.saturating_add(missing.pointer.size));
        room_for(to.root(), coming)?;
        let (next, there, disk_refuses) = (AtomicUsize::new(0), AtomicU64::new(0), AtomicBool::new(false));
        let done = Mutex::new(Vec::new());
        let copy = || {
            while let Some(missing) = wanted.get(next.fetch_add(1, Ordering::Relaxed)) {
                let stops = || disk_refuses.load(Ordering::Relaxed) || cancel.is_cancelled();
                if stops() {
                    return;
                }
                let count = |bytes: u64| told(there.fetch_add(bytes, Ordering::Relaxed) + bytes, total);
                let got = self.bring(to, missing, &stops, &disk_refuses, &count);
                done.lock().unwrap_or_else(PoisonError::into_inner).push((missing, got));
            }
        };
        let (flushes, shares) = (flush::here(), sharing::here());
        match MOST_AT_ONCE.min(wanted.len()) {
            0 | 1 => copy(),
            workers => std::thread::scope(|scope| {
                for _ in 0..workers {
                    scope.spawn(|| {
                        flushes.follow();
                        shares.follow();
                        copy();
                    });
                }
            }),
        }
        if cancel.is_cancelled() {
            return Err(crate::Cancelled.into());
        }
        let mut fetched = Fetched::default();
        let mut end: Option<anyhow::Error> = None;
        for (missing, got) in done.into_inner().unwrap_or_else(PoisonError::into_inner) {
            match got {
                Ok(seen) => {
                    fetched.arrived += 1;
                    fetched.seen.extend(seen.map(|seen| (to.path(&missing.pointer.oid), seen)));
                }
                Err(Lost::Object(why)) => fetched.failed.push((missing.path.clone(), why)),
                // (the others stop as after a Cancel)
                Err(Lost::Everything(error)) => {
                    if end.as_ref().is_none_or(crate::is_cancelled) {
                        end = Some(error);
                    }
                }
            }
        }
        if let Some(error) = end {
            return Err(error);
        }
        // (`wanted` is in the order of the files)
        fetched.failed.sort();
        Ok(fetched)
    }

    fn bring(
        &self,
        to: &Store,
        missing: &Missing,
        stops: &dyn Fn() -> bool,
        disk_refuses: &AtomicBool,
        count: &dyn Fn(u64),
    ) -> std::result::Result<Option<Seen>, Lost> {
        let pointer = &missing.pointer;
        let Some(from) = self.store.file_of(pointer) else {
            let other = std::fs::metadata(self.store.path(&pointer.oid)).is_ok();
            let why = if other { "the folder has a file of another size" } else { "the folder does not have it" };
            return Err(Lost::Object(why.to_string()));
        };
        let of_the_disk = |error: std::io::Error| match was_cancelled(&error) {
            true => Lost::Everything(crate::Cancelled.into()),
            false => {
                disk_refuses.store(true, Ordering::Relaxed);
                Lost::Everything(anyhow::Error::new(error).context("A large file could not be stored"))
            }
        };
        let mut counted = 0;
        loop {
            let mut part = Part::open(to, pointer, stops).map_err(of_the_disk)?;
            let went_on = part.have() > 0;
            if let Err(lost) = self.copy(&from, &mut part, stops, &mut |have| {
                count(have.saturating_sub(counted));
                counted = counted.max(have);
            }) {
                if matches!(&lost, Lost::Everything(error) if !crate::is_cancelled(error)) {
                    disk_refuses.store(true, Ordering::Relaxed);
                }
                // (they are what fills the disk: those of the other threads too, which stop because of it)
                if disk_refuses.load(Ordering::Relaxed) {
                    part.discard();
                }
                return Err(lost);
            }
            match part.finish(to) {
                Ok(seen) => return Ok(seen),
                // (what an earlier try left may be the wrong half; it is gone now)
                Err(error) if error.kind() == ErrorKind::InvalidData && went_on => {}
                Err(error) if error.kind() == ErrorKind::InvalidData => {
                    return Err(Lost::Object("what the folder has is not this file".to_string()));
                }
                Err(error) => return Err(of_the_disk(error)),
            }
        }
    }

    /// The bytes after those that `part` has.
    fn copy(
        &self,
        from: &Path,
        part: &mut Part,
        stops: &dyn Fn() -> bool,
        has: &mut dyn FnMut(u64),
    ) -> std::result::Result<(), Lost> {
        let unreadable =
            |error: std::io::Error| Lost::Object(format!("the file in the folder can't be read ({error})"));
        has(part.have());
        let mut source = crate::plain_file::open(from).map_err(unreadable)?;
        source.seek(SeekFrom::Start(part.have())).map_err(unreadable)?;
        let mut piece = vec![0u8; PIECE];
        while !part.is_whole() {
            if stops() {
                return Err(Lost::Everything(crate::Cancelled.into()));
            }
            let read = match source.read(&mut piece) {
                Ok(0) => return Err(Lost::Object("the file in the folder ends too early".to_string())),
                Ok(read) => read,
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) => return Err(unreadable(error)),
            };
            part.add(&piece[..read]).map_err(|error| match error.kind() {
                ErrorKind::InvalidData => Lost::Object("the file in the folder is longer than it was".to_string()),
                _ => Lost::Everything(anyhow::Error::new(error).context("A large file could not be stored")),
            })?;
            has(part.have());
        }
        Ok(())
    }
}
