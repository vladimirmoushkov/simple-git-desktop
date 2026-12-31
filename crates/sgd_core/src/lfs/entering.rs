//! The way of a Git LFS file into the index: its content goes into the store, and the pointer is what Git keeps.
//!
//! The digest is that of the bytes that were copied, so a pointer never names something else than its object, also when
//! somebody writes to the file meanwhile. No pointer is given out before [`Entering::all`] has the objects on the disk.
//! What git-lfs 3.8.1 does with each kind of file is in `artifacts/nogit/design/lfs.md`.

use super::pointer::{self, Pointer};
use super::store::{Arrived, Reading, Seen, Store, one_more, open_to_flush, seen, was_cancelled};
use super::waiting::{self, Waiting};
use super::{digest, settings, space};
use crate::errors::unsupported_error;
use crate::native_write::{failpoint, marks, worktree_writer};
use crate::plain_file;
use crate::progress::Progress;
use anyhow::Result;
use git2::{Config, Repository};
use std::fs::{File, Metadata};
use std::io::{ErrorKind, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

/// A file up to this size is held, and an object that is there already is known before anything is written.
const HELD: u64 = 1024 * 1024;

/// How often a file is read that is written to meanwhile.
const TRIES: usize = 3;

/// Longer than a step of the clock that a system gives its files the time with (4 to 16 ms).
const CLOCK_STEP: Duration = Duration::from_millis(20);

/// The same for a disk that keeps whole seconds, or every other one.
const COARSE_STEP: Duration = Duration::from_secs(2);

/// A file that was last changed before this is not waited for: no clock is that far from ours, or it is ahead.
const LONG_AGO: Duration = Duration::from_secs(60 * 60);

/// What the index gets for a working file.
pub(crate) struct Entered {
    /// The text Git LFS makes of the content. (Git's own conversions, of line ends for example, come after it.)
    pub blob: Vec<u8>,
    /// The file as it was before and after it was read.
    pub meta: Metadata,
    /// It is a pointer already, and names programs that change the content.
    pub is_extended: bool,
}

/// One operation that takes files in.
pub(crate) struct Entering<'a> {
    operation: &'a str,
    store: Store,
    reading: &'a Reading,
    /// What the copies under way still need.
    needed: AtomicU64,
    arrived: Mutex<Arrived>,
    /// Held while a small content is put into the store, where [`ONE_AT_A_TIME`] says so.
    turn: Mutex<()>,
    /// (Probe.) Written out, not flushed, without a name.
    unnamed: Mutex<Vec<Waiting>>,
}

/// Threads that put many small contents into the store wait for each other on Windows, as each makes a file in one and the same
/// folder, flushes it and gives it its name: 1,000 files of 4 KB took four threads four times as long as one. They are still read
/// on several.
const ONE_AT_A_TIME: bool = cfg!(windows);

/// What a file is like now: the same before and after it was read, or somebody wrote to it.
#[derive(PartialEq)]
struct Look(Option<Seen>, u64, Option<SystemTime>);

impl Look {
    fn at(path: &Path) -> std::io::Result<Option<(Look, Metadata)>> {
        let meta = std::fs::symlink_metadata(path)?;
        let look = Look(seen(path), meta.len(), meta.modified().ok());
        Ok(meta.is_file().then_some((look, meta)))
    }

    /// A look that every later change differs from. Two changes within one step of the disk's clock have the same time, so a
    /// file has to look the same twice, a step apart. (Which clock it is does not count: a server's can be ahead of ours or
    /// behind.) `first` is an earlier look, so that many files wait once together. None: it changes all the time.
    fn settled(path: &Path, first: &mut First) -> std::io::Result<Option<Now>> {
        let mut changes = 0;
        loop {
            let now = Instant::now();
            let Some((look, meta)) = Look::at(path)? else { return Ok(Some(Now::NoFile)) };
            let step = clock_step(&meta);
            match first {
                _ if is_long_ago(&meta) => return Ok(Some(Now::File(look, meta))),
                Some((known, _)) if *known != look => {
                    changes += 1;
                    if changes == TRIES {
                        return Ok(None);
                    }
                    *first = Some((look, Instant::now()));
                }
                Some((_, since)) => {
                    let waited = now.saturating_duration_since(*since);
                    if waited >= step {
                        return Ok(Some(Now::File(look, meta)));
                    }
                    failpoint("lfs:wait")?;
                    std::thread::sleep(step - waited);
                }
                None => *first = Some((look, Instant::now())),
            }
        }
    }
}

/// An earlier look at a file, and when it was over.
type First = Option<(Look, Instant)>;

#[allow(clippy::large_enum_variant)] // there is one at a time
enum Now {
    File(Look, Metadata),
    NoFile,
}

/// Room on the disk that a copy under way still needs.
struct Room<'a> {
    of_all: &'a AtomicU64,
    left: std::cell::Cell<u64>,
}

impl Room<'_> {
    fn is_written(&self, now: u64, size: u64) {
        let left = size.saturating_sub(now);
        self.of_all.fetch_sub(self.left.replace(left).saturating_sub(left), Ordering::Relaxed);
    }
}

impl Drop for Room<'_> {
    fn drop(&mut self) {
        self.of_all.fetch_sub(self.left.get(), Ordering::Relaxed);
    }
}

impl<'a> Entering<'a> {
    /// Refuses a setting that is not followed here. (`GIT_LFS_SKIP_SMUDGE` and what is fetched say nothing about this way.)
    pub(crate) fn new(
        operation: &'a str,
        repo: &Repository,
        config: &Config,
        reading: &'a Reading,
    ) -> Result<Entering<'a>> {
        let refused = settings::foreign(config).or_else(|| {
            settings::other_store(config).map(|name| format!("{name} is set, which is not followed here yet"))
        });
        if let Some(reason) = refused {
            return Err(refuse(operation, &reason));
        }
        let store = Store::of(repo.commondir());
        waiting::sweep(&store, SystemTime::now());
        Ok(Entering {
            operation,
            store,
            reading,
            needed: AtomicU64::new(0),
            arrived: Mutex::default(),
            turn: Mutex::default(),
            unnamed: Mutex::default(),
        })
    }

    /// Takes in the plain files `paths` of `workdir`, in the order of the answer. When it returns, every object is on the
    /// disk under its name.
    pub(crate) fn all(
        &self,
        workdir: &Path,
        paths: &[&str],
        progress: Option<&dyn Fn(Progress)>,
    ) -> Result<Vec<Entered>> {
        let begun = Instant::now();
        let mut total = 0;
        let mut looked: Vec<(&str, Mutex<First>)> = Vec::with_capacity(paths.len());
        for path in paths {
            let look = Look::at(&workdir.join(path)).ok().flatten().map(|(look, _)| look);
            total += look.as_ref().map_or(0, |look| look.1);
            looked.push((path, Mutex::new(look.map(|look| (look, Instant::now())))));
        }
        let (done, stop) = (AtomicU64::new(0), AtomicBool::new(false));
        let last = std::cell::Cell::new(None);
        let tick = || {
            let now = done.load(Ordering::Relaxed).min(total);
            let percent = (u128::from(now) * 100).checked_div(u128::from(total)).unwrap_or(0) as i32;
            if let Some(progress) = progress.filter(|_| last.replace(Some(percent)) != Some(percent)) {
                progress(Progress {
                    percent: Some(percent),
                    detail: Some(format!("{} of {} MB", now / 1_000_000, total.div_ceil(1_000_000))),
                    ..Progress::phase(Progress::STORING_LARGE_FILES, true)
                });
            }
        };
        tick();
        let work = |(): &mut (), (path, first): &(&str, Mutex<First>)| {
            let before = AtomicU64::new(0);
            let told = |now: u64| {
                // (a file that is read again counts once)
                let known = before.fetch_max(now, Ordering::Relaxed);
                done.fetch_add(now.saturating_sub(known), Ordering::Relaxed);
            };
            let entered = self.one(workdir, path, first.lock().unwrap_or_else(PoisonError::into_inner).take(), &told);
            if entered.is_err() {
                stop.store(true, Ordering::Relaxed);
            }
            entered
        };
        let more = marks::threads("lfs");
        if more.is_some() {
            worktree_writer::set_workers(more);
        }
        let answers = worktree_writer::parallel_sized(total, &looked, &stop, || (), work, &tick, 1);
        if more.is_some() {
            worktree_writer::set_workers(None);
        }
        self.reading.check()?;
        let mut all = Vec::with_capacity(paths.len());
        let mut unanswered = false;
        for answer in answers {
            match answer {
                Some(answer) => all.push(answer?),
                None => unanswered = true,
            }
        }
        // (after a stop somebody's error has been returned above)
        if unanswered {
            return Err(refuse(self.operation, "not every file was read"));
        }
        let unnamed = std::mem::take(&mut *self.unnamed.lock().unwrap_or_else(PoisonError::into_inner));
        if !unnamed.is_empty() {
            let mut now = Instant::now();
            let named = || -> std::io::Result<()> {
                crate::native_write::flush::probe_all(&self.store.root().join("tmp"))?;
                marks::spent("lfs: flushed for all", &mut now);
                for waiting in unnamed {
                    let path = waiting.get_name(&self.store)?;
                    if let Some(seen) = self.reading.is_placed(&path) {
                        self.arrived().objects.insert(path, seen);
                    }
                }
                marks::spent("lfs: all named and noted", &mut now);
                Ok(())
            };
            named().map_err(|error| refuse(self.operation, &format!("the contents could not be stored ({error})")))?;
        }
        eprintln!("LFS|{:.1} ms|all threads together: {}", begun.elapsed().as_secs_f64() * 1000.0, marks::take_spent());
        self.reading.settle_folders(&self.store).map_err(|error| {
            refuse(self.operation, &format!("the content could not be stored with the Git LFS objects ({error})"))
        })?;
        Ok(all)
    }

    /// The objects that this operation has put there, or has compared: they need not be read again.
    pub(crate) fn arrived(&self) -> std::sync::MutexGuard<'_, Arrived> {
        self.arrived.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn one(&self, workdir: &Path, path: &str, mut first: First, told: &dyn Fn(u64)) -> Result<Entered> {
        let full = workdir.join(path);
        for _ in 0..TRIES {
            self.reading.check()?;
            let (before, meta) = match Look::settled(&full, &mut first).map_err(|error| self.failed(path, &error))? {
                Some(Now::File(look, meta)) => (look, meta),
                Some(Now::NoFile) => return Err(refuse(self.operation, &format!("{path} is not a file any more"))),
                None => break,
            };
            // (asked before an object gets its name: half a change is not kept)
            let is_still = || Look::at(&full).ok().flatten().is_some_and(|(after, _)| after == before);
            let entered = match self.take_in(&full, meta.len(), &is_still, told) {
                Ok(Some(entered)) => entered,
                Ok(None) => continue,
                Err(error) if was_cancelled(&error) => return Err(crate::Cancelled.into()),
                Err(error) => return Err(self.failed(path, &error)),
            };
            told(meta.len());
            let is_extended = pointer::decode(&entered).is_some_and(|pointer| pointer.extended);
            return Ok(Entered { blob: entered, meta, is_extended });
        }
        Err(refuse(self.operation, &format!("another program is writing to {path}. Try again when it has finished")))
    }

    /// Stores the content of `full` and gives the text for the index. None: it is not what it was before.
    fn take_in(
        &self,
        full: &Path,
        size: u64,
        is_still: &dyn Fn() -> bool,
        told: &dyn Fn(u64),
    ) -> std::io::Result<Option<Vec<u8>>> {
        let mut now = Instant::now();
        let mut file = plain_file::open(full)?;
        let stop = || self.reading.is_cancelled();
        let (mut content, mut _turn) = (Vec::new(), None);
        let waiting = if size <= HELD {
            content.reserve_exact(size as usize + 1);
            // (one byte more tells a file that grew)
            file.by_ref().take(HELD + 1).read_to_end(&mut content)?;
            failpoint("lfs:entered")?;
            if content.len() as u64 != size || !is_still() {
                return Ok(None);
            }
            if content.is_empty() || pointer::decode(&content).is_some() {
                return Ok(Some(content));
            }
            let pointer = Pointer { oid: digest::of(&content), size: content.len() as u64, extended: false };
            if self.is_there(&pointer, &mut &content[..], &stop)? {
                return Ok(Some(pointer::text(&pointer.oid, pointer.size).into_bytes()));
            }
            marks::spent("lfs: read, hashed, not there", &mut now);
            let is_free = ["lfs-free", "lfs-own", "lfs-last"].into_iter().any(marks::tries);
            _turn = (ONE_AT_A_TIME && !is_free).then(|| self.turn.lock().unwrap_or_else(PoisonError::into_inner));
            marks::spent("lfs: waited", &mut now);
            let room = self.room(size)?;
            marks::spent("lfs: room", &mut now);
            if marks::tries("lfs-last") {
                super::waiting::PLACE.set(self.store.path(&pointer.oid).parent().map(Path::to_path_buf));
            }
            Waiting::copy(&self.store, &content[..], &stop, &|now| {
                room.is_written(now, size);
                told(now);
            })?
        } else {
            let room = self.room(size)?;
            let waiting = Waiting::copy(&self.store, one_more(file, size), &stop, &|now| {
                room.is_written(now, size);
                told(now);
            })?;
            failpoint("lfs:entered")?;
            if waiting.size != size || !is_still() {
                return Ok(None);
            }
            waiting
        };
        marks::spent("lfs: copied", &mut now);
        let pointer = waiting.pointer();
        if marks::tries("lfs-batch") && !content.is_empty() {
            let mut waiting = waiting;
            waiting.write_out()?;
            self.unnamed.lock().unwrap_or_else(PoisonError::into_inner).push(waiting);
            marks::spent("lfs: written out", &mut now);
            return Ok(Some(pointer::text(&pointer.oid, pointer.size).into_bytes()));
        }
        let is_there = match &content[..] {
            [] => self.is_there(&pointer, &mut plain_file::open(waiting.path())?, &stop)?,
            mut content => self.is_there(&pointer, &mut content, &stop)?,
        };
        if !is_there {
            marks::spent("lfs: not there", &mut now);
            let path = waiting.into_object(&self.store)?;
            marks::spent("lfs: flushed and named", &mut now);
            if let Some(seen) = self.reading.is_placed(&path) {
                self.arrived().objects.insert(path, seen);
            }
            marks::spent("lfs: noted", &mut now);
        }
        Ok(Some(pointer::text(&pointer.oid, pointer.size).into_bytes()))
    }

    /// Whether the store has the object with the bytes of `copy` already. Then it is flushed: whoever wrote it may have been
    /// stopped before that.
    fn is_there(&self, pointer: &Pointer, copy: &mut dyn Read, stop: &dyn Fn() -> bool) -> std::io::Result<bool> {
        let path = self.store.path(&pointer.oid);
        // (asked before it is read: one that is replaced meanwhile is another one)
        let Some(known) = seen(&path) else { return Ok(false) };
        if !std::fs::metadata(&path).is_ok_and(|there| there.is_file() && there.len() == pointer.size) {
            return Ok(false);
        }
        // (one that can't be read or flushed is written again)
        let Ok(mut object) = open_to_flush(&path) else { return Ok(false) };
        if !holds_the_same(copy, &mut object, pointer.size, stop)? {
            return Ok(false);
        }
        if self.store.settle(&pointer.oid, Some(&object), self.reading).is_err() || seen(&path) != Some(known) {
            return Ok(false);
        }
        self.arrived().objects.insert(path, known);
        Ok(true)
    }

    /// Room for a copy of `size` bytes beside those that are under way.
    fn room(&self, size: u64) -> std::io::Result<Room<'_>> {
        let needed = self.needed.fetch_add(size, Ordering::Relaxed).saturating_add(size);
        let room = Room { of_all: &self.needed, left: std::cell::Cell::new(size) };
        let free = if failpoint("lfs:space").is_ok() { space::free(self.store.root()) } else { Some(0) };
        match free {
            Some(free) if free < needed => Err(std::io::Error::new(
                ErrorKind::StorageFull,
                format!(
                    "the disk is too full: {} MB are needed and {} MB are free",
                    needed.div_ceil(1_000_000),
                    free / 1_000_000
                ),
            )),
            _ => Ok(room),
        }
    }

    fn failed(&self, path: &str, error: &std::io::Error) -> anyhow::Error {
        refuse(self.operation, &format!("the content of {path} could not be stored with the Git LFS objects ({error})"))
    }
}

/// When the file was last changed: on Unix also when only its times were set.
fn changed_at(meta: &Metadata) -> Option<SystemTime> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let seconds = u64::try_from(meta.ctime()).ok()?;
        SystemTime::UNIX_EPOCH.checked_add(Duration::new(seconds, u32::try_from(meta.ctime_nsec()).ok()?))
    }
    #[cfg(not(unix))]
    meta.modified().ok()
}

fn refuse(operation: &str, what: &str) -> anyhow::Error {
    unsupported_error(operation.to_string(), format!("Git LFS: {what}; nothing was changed"))
}

/// Two seconds where the time has no part below a second: the disk may not keep any.
fn clock_step(meta: &Metadata) -> Duration {
    let part =
        changed_at(meta).and_then(|at| at.duration_since(SystemTime::UNIX_EPOCH).ok()).map(|at| at.subsec_nanos());
    if part == Some(0) { COARSE_STEP } else { CLOCK_STEP }
}

fn is_long_ago(meta: &Metadata) -> bool {
    changed_at(meta).and_then(|at| SystemTime::now().duration_since(at).ok()).is_some_and(|age| age > LONG_AGO)
}

/// Whether `object` has every byte of `copy`, of `size` bytes. To compare is less work than another digest.
fn holds_the_same(copy: &mut dyn Read, object: &mut File, size: u64, stop: &dyn Fn() -> bool) -> std::io::Result<bool> {
    let mut remaining = size;
    let part = size.min(256 * 1024) as usize;
    let (mut left, mut right) = (vec![0u8; part], vec![0u8; part]);
    while remaining > 0 {
        if stop() {
            return Err(std::io::Error::other(crate::Cancelled));
        }
        let part = remaining.min(left.len() as u64) as usize;
        copy.read_exact(&mut left[..part])?;
        match object.read_exact(&mut right[..part]) {
            Ok(()) if left[..part] == right[..part] => {}
            // (an object that can't be read whole is no object)
            _ => return Ok(false),
        }
        remaining -= part as u64;
    }
    Ok(true)
}
