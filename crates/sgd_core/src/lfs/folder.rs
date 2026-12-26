//! The remote is a folder on this computer or on a network disk: its large files are in its own store, and nobody is asked.
//! Each is copied into a [`Part`], so it is compared with its pointer, flushed and named as one from a server is, and a copy
//! that was stopped goes on. The folder is only read. (git-lfs 3.8.1 gives the same file a second name where both are on
//! one disk. Then a damage to one is a damage to both, and two repositories have one copy between them.)

use super::fetch::{Fetched, MOST_AT_ONCE, Missing, Told};
use super::part::Part;
use super::store::{Seen, Store};
use super::{settings, space};
use crate::Cancel;
use crate::native_write::{flush, sharing};
use crate::process::git_error;
use anyhow::Result;
use git2::Repository;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

const PIECE: usize = 1024 * 1024;

pub(crate) struct Folder {
    store: Store,
}

enum Lost {
    /// Not this object, and why.
    Object(String),
    /// The next one would meet the same.
    Everything(anyhow::Error),
}

impl Folder {
    /// The repository at `path`: its top folder, its Git folder, or a linked worktree of it. Err: why its large files can't
    /// be had.
    pub(crate) fn open(path: &Path, shown: &str) -> std::result::Result<Folder, String> {
        let failed = |error: git2::Error| {
            let why = crate::config_value::said(&error);
            format!("the large files are in the repository {shown}, which can't be opened ({why})")
        };
        let repo = Repository::open(path).map_err(failed)?;
        let config = repo.config().and_then(|mut config| config.snapshot()).map_err(failed)?;
        if let Some(name) = settings::other_store(&config) {
            return Err(format!("{name} is set in the repository {shown}, which is not followed here yet"));
        }
        Ok(Folder { store: Store::of(repo.commondir()) })
    }

    /// Brings `wanted`, in which each object is once, into the store `to`. An error is one that ends everything: the person's
    /// Cancel, or a disk that is full.
    pub(crate) fn fetch(&self, to: &Store, wanted: &[Missing], cancel: &Cancel, told: Told<'_>) -> Result<Fetched> {
        let total = wanted.iter().fold(0, |sum: u64, missing| sum.saturating_add(missing.pointer.size));
        let here = wanted.iter().filter(|missing| self.store.seems_to_have(&missing.pointer));
        let coming = here.fold(0, |sum: u64, missing| sum.saturating_add(missing.pointer.size));
        if let Some(free) = space::free(to.root()).filter(|free| coming > *free) {
            return Err(git_error(
                format!(
                    "fatal: Git LFS: the disk is too full: {} MB are needed for the large files and {} MB are free",
                    coming.div_ceil(1_000_000),
                    free / 1_000_000
                ),
                128,
            ));
        }
        let (next, there, is_over) = (AtomicUsize::new(0), AtomicU64::new(0), AtomicBool::new(false));
        let done = Mutex::new(Vec::new());
        let copy = || {
            while let Some(missing) = wanted.get(next.fetch_add(1, Ordering::Relaxed)) {
                let stops = || is_over.load(Ordering::Relaxed) || cancel.is_cancelled();
                if stops() {
                    return;
                }
                let count = |bytes: u64| told(there.fetch_add(bytes, Ordering::Relaxed) + bytes, total);
                let got = self.bring(to, missing, &stops, &count);
                if matches!(got, Err(Lost::Everything(_))) {
                    is_over.store(true, Ordering::Relaxed);
                }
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
        count: &dyn Fn(u64),
    ) -> std::result::Result<Option<Seen>, Lost> {
        let pointer = &missing.pointer;
        let Some(from) = self.store.file_of(pointer) else {
            let other = std::fs::metadata(self.store.path(&pointer.oid)).is_ok();
            let why = if other { "the folder has a file of another size" } else { "the folder does not have it" };
            return Err(Lost::Object(why.to_string()));
        };
        let of_the_disk = |error: std::io::Error| match super::store::was_cancelled(&error) {
            true => Lost::Everything(crate::Cancelled.into()),
            false => Lost::Everything(anyhow::Error::new(error).context("A large file could not be stored")),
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
                    // (it is what fills the disk)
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
