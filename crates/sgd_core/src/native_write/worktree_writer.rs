//! The one place that changes files of the working folder for a move (a switch now; discard, restore, merge, cherry-pick
//! and a worktree's removal later). libgit2's checkout is not used: it writes through a hard link, stops halfway on a
//! file another program holds, and does not know the converter, the attribute reader or the ignore reader of this engine.
//!
//! **One way in.** [`worktree_guard::prove_move`](super::worktree_guard::prove_move) runs every check (staged and
//! unmerged entries, submodules, conversion rules, capitals, what is on the disk, what can be replaced) and returns a
//! [`Token`]. [`apply`] takes only that token; nothing else in this crate writes a working file for a move.
//!
//! **Each file:** the converted content goes to a temporary file in the same folder, the target is looked at once more
//! (the kind, the size and the time of the proof), and the temporary file is renamed over it. A hard link therefore
//! keeps its other name's content, and a crash never leaves half a file. A parent that is a link, a junction or any
//! other reparse point is never followed, at the moment of writing.
//!
//! **When one file fails,** the move goes on, as Git's does, and the file is named in a notice; a file that changed
//! between the proof and the write is kept as it is and named too. Only what really stops the move (a full disk) leaves
//! the move halfway; the paths it meant to write are then in a record (`sgd-written` in the Git folder), so that the
//! same move, tried again, accepts the files that already hold the target's content.

use super::index_txn::Settings;
use crate::native_patch::convert::{Converter, Plan};
use git2::{Index, IndexEntry, IndexTime, Oid, Repository};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::SystemTime;

pub(super) const GITLINK: u32 = 0o160000;
pub(super) const SYMLINK: u32 = 0o120000;
const TEMP_PREFIX: &str = ".sgd-write-";
const TEMP_SUFFIX: &str = ".tmp";
const RECORD: &str = "sgd-written";

/// What the disk had at one path when it was looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Missing,
    File,
    Link,
    Dir,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Seen {
    pub kind: Kind,
    pub len: u64,
    pub modified: Option<SystemTime>,
}

pub(super) fn is_link(meta: &std::fs::Metadata, path: &Path) -> bool {
    meta.file_type().is_symlink() || crate::native::is_reparse_point(path)
}

pub(super) fn see(path: &Path) -> Seen {
    match std::fs::symlink_metadata(path) {
        Err(_) => Seen { kind: Kind::Missing, len: 0, modified: None },
        Ok(meta) => {
            let kind = if is_link(&meta, path) {
                Kind::Link
            } else if meta.is_dir() {
                Kind::Dir
            } else {
                Kind::File
            };
            Seen { kind, len: meta.len(), modified: meta.modified().ok() }
        }
    }
}

/// An index entry as the proof saw it: if it is the same under the lock, the proof still holds.
pub(super) type Print = (Oid, u32, u16, u16, i32, u32, u32);

pub(super) fn print_of(entry: &IndexEntry) -> Print {
    (entry.id, entry.mode, entry.flags, entry.flags_extended, entry.mtime.seconds(), entry.mtime.nanoseconds(), entry.file_size)
}

/// One path the move changes, and what is known about it.
pub(super) struct Job {
    pub path: String,
    pub old: Option<(Oid, u32)>,
    pub new: Option<(Oid, u32)>,
    pub seen: Seen,
    /// How the target's content is written (a regular file).
    pub plan: Option<Plan>,
    /// An earlier attempt already wrote it: nothing to write, the index entry is made from the file.
    pub already: bool,
}

pub(super) struct Prepared {
    pub workdir: PathBuf,
    pub git_dir: PathBuf,
    pub settings: Settings,
    pub converter: Converter,
    pub jobs: Vec<Job>,
    pub prints: Vec<(String, Option<Print>)>,
}

/// The proof of a move: only [`worktree_guard::prove_move`](super::worktree_guard::prove_move) makes one.
pub struct Token(pub(super) Prepared);

impl Token {
    /// Whether the index under the lock is what the proof saw, for every path of the move (nothing was staged or
    /// committed in between).
    pub fn still_valid(&self, index: &Index) -> bool {
        if index.has_conflicts() {
            return false;
        }
        self.0
            .prints
            .iter()
            .all(|(path, print)| index.get_path(Path::new(path), 0).map(|entry| print_of(&entry)) == *print)
    }

    /// The paths the move writes or removes.
    pub fn paths(&self) -> Vec<&str> {
        self.0.jobs.iter().map(|job| job.path.as_str()).collect()
    }
}

/// Why a move stopped halfway, with what is known.
#[derive(Debug)]
pub struct Stopped {
    pub notices: Vec<String>,
    pub cause: String,
    /// Whether any file was changed before it stopped.
    pub changed: bool,
}

/// What a finished move reports.
#[derive(Debug, Default)]
pub struct Applied {
    /// Files that could not be handled and were left as they are or as the old branch had them.
    pub notices: Vec<String>,
}

// ----------------------------------------------------------------------------------------------- small helpers

/// Whether `error` means the disk (or a quota) is full: the one failure that stops a move.
pub(super) fn disk_full(error: &std::io::Error) -> bool {
    matches!(error.raw_os_error(), Some(112 | 39 | 28 | 122)) || error.kind() == std::io::ErrorKind::StorageFull
}

fn time_parts(time: std::io::Result<SystemTime>) -> (i32, u32) {
    time.ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map_or((0, 0), |d| (d.as_secs() as i32, d.subsec_nanos()))
}

/// The fields of a stat that an index entry keeps.
pub(super) struct Stat {
    pub ctime: (i32, u32),
    pub mtime: (i32, u32),
    pub dev: u32,
    pub ino: u32,
    pub uid: u32,
    pub gid: u32,
    pub size: u32,
}

pub(super) fn stat_of(meta: &std::fs::Metadata) -> Stat {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Stat {
            ctime: (meta.ctime() as i32, meta.ctime_nsec() as u32),
            mtime: (meta.mtime() as i32, meta.mtime_nsec() as u32),
            dev: meta.dev() as u32,
            ino: meta.ino() as u32,
            uid: meta.uid(),
            gid: meta.gid(),
            size: meta.len() as u32,
        }
    }
    #[cfg(not(unix))]
    {
        Stat {
            ctime: time_parts(meta.created()),
            mtime: time_parts(meta.modified()),
            dev: 0,
            ino: 0,
            uid: 0,
            gid: 0,
            size: meta.len() as u32,
        }
    }
}

fn entry_from(path: &str, mode: u32, id: Oid, stat: Option<&Stat>) -> IndexEntry {
    let zero = Stat { ctime: (0, 0), mtime: (0, 0), dev: 0, ino: 0, uid: 0, gid: 0, size: 0 };
    let stat = stat.unwrap_or(&zero);
    IndexEntry {
        ctime: IndexTime::new(stat.ctime.0, stat.ctime.1),
        mtime: IndexTime::new(stat.mtime.0, stat.mtime.1),
        dev: stat.dev,
        ino: stat.ino,
        mode,
        uid: stat.uid,
        gid: stat.gid,
        file_size: stat.size,
        id,
        flags: 0,
        flags_extended: 0,
        path: path.as_bytes().to_vec(),
    }
}

#[cfg(windows)]
fn clear_readonly(path: &Path) {
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        let mut permissions = meta.permissions();
        if permissions.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            permissions.set_readonly(false);
            let _ = std::fs::set_permissions(path, permissions);
        }
    }
}

#[cfg(not(windows))]
fn clear_readonly(_: &Path) {}

/// Whether the file at `path` can be removed or replaced now. On Windows that is opening it with delete access, which
/// fails while another program holds it open without sharing delete. Elsewhere a held file is no obstacle.
pub(super) fn can_replace(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const DELETE: u32 = 0x0001_0000;
        const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        match std::fs::OpenOptions::new().access_mode(DELETE).share_mode(7).custom_flags(OPEN_REPARSE_POINT).open(path)
        {
            Ok(_) => Ok(()),
            Err(error) if matches!(error.raw_os_error(), Some(32 | 33)) => {
                Err("another program holds it open".to_string())
            }
            // a read-only file is made writable just before it is replaced
            Err(error)
                if error.raw_os_error() == Some(5)
                    && std::fs::symlink_metadata(path).is_ok_and(|m| m.permissions().readonly()) =>
            {
                Ok(())
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Ok(())
    }
}

// ------------------------------------------------------------------------------------- temporary files, dead owners

pub(super) fn temp_name(counter: &AtomicUsize) -> String {
    format!("{TEMP_PREFIX}{}-{}{TEMP_SUFFIX}", std::process::id(), counter.fetch_add(1, Ordering::Relaxed))
}

/// The process id in a temporary name of ours, if `name` is one.
pub(super) fn temp_owner(name: &str) -> Option<u32> {
    let rest = name.strip_prefix(TEMP_PREFIX)?.strip_suffix(TEMP_SUFFIX)?;
    rest.split('-').next()?.parse().ok()
}

#[cfg(windows)]
pub(crate) fn process_alive(pid: u32) -> bool {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, process_id: u32) -> *mut c_void;
        fn GetExitCodeProcess(process: *mut c_void, code: *mut u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    const QUERY_LIMITED: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;
    // SAFETY: plain Win32 calls; the handle is closed before returning and `code` is a valid location.
    unsafe {
        let handle = OpenProcess(QUERY_LIMITED, 0, pid);
        if handle.is_null() {
            // no such process, or one that may not be asked about: only the first means dead
            return std::io::Error::last_os_error().raw_os_error() != Some(87);
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok == 0 || code == STILL_ACTIVE
    }
}

#[cfg(unix)]
pub(crate) fn process_alive(pid: u32) -> bool {
    unsafe extern "C" {
        #[link_name = "kill"]
        fn sys_kill(pid: i32, signal: i32) -> i32;
    }
    // SAFETY: `kill(2)` with signal 0 only asks whether the process exists.
    let answer = unsafe { sys_kill(pid as i32, 0) };
    answer == 0 || std::io::Error::last_os_error().raw_os_error() == Some(1)
}

/// Removes a temporary file of ours that no running process owns (a dead process's, or an earlier call's in this one).
/// True when `name` was one of ours, whatever became of it.
pub(super) fn sweep_temp(folder: &Path, name: &str) -> bool {
    let Some(owner) = temp_owner(name) else { return false };
    if owner == std::process::id() || !process_alive(owner) {
        clear_readonly(&folder.join(name));
        let _ = std::fs::remove_file(folder.join(name));
    }
    true
}

// ------------------------------------------------------------------------------------------------- the record

/// The paths a move meant to write, with what each becomes: what a second try accepts when the file already holds it.
pub(super) fn load_record(git_dir: &Path) -> HashMap<String, (Oid, u32)> {
    let mut out = HashMap::new();
    let Ok(text) = std::fs::read_to_string(git_dir.join(RECORD)) else { return out };
    let mut lines = text.lines();
    if lines.next() != Some("sgd-written 1") {
        return out;
    }
    for line in lines {
        let mut parts = line.splitn(3, ' ');
        let (Some(mode), Some(id), Some(path)) = (parts.next(), parts.next(), parts.next()) else { continue };
        if let (Ok(mode), Ok(id)) = (u32::from_str_radix(mode, 8), Oid::from_str(id)) {
            out.insert(path.to_string(), (id, mode));
        }
    }
    out
}

fn save_record(git_dir: &Path, jobs: &[Job]) -> std::io::Result<()> {
    let mut text = String::from("sgd-written 1\n");
    for job in jobs {
        if let Some((id, mode)) = job.new
            && !job.path.contains(['\n', '\r'])
        {
            text.push_str(&format!("{mode:o} {id} {}\n", job.path));
        }
    }
    let temporary = git_dir.join(format!("{RECORD}.{}.tmp", std::process::id()));
    std::fs::write(&temporary, text)?;
    std::fs::rename(&temporary, git_dir.join(RECORD)).inspect_err(|_| {
        let _ = std::fs::remove_file(&temporary);
    })
}

/// A finished move needs no record.
pub fn forget_record(git_dir: &Path) {
    let _ = std::fs::remove_file(git_dir.join(RECORD));
}

// ------------------------------------------------------------------------------------------------ one file

/// What became of one path.
enum Outcome {
    /// Written (or already right): the index entry to put in.
    Wrote(IndexEntry),
    /// Written, but the target changed after the proof or the stat is not to be trusted: the entry is the target's with a
    /// stat that never matches, so the file shows as changed.
    WroteUntrusted(IndexEntry),
    /// A removal done (or the file was already gone).
    Removed,
    /// Left alone: a notice, and for a removal the entry is dropped (the file stays, untracked); for a write the entry is
    /// the target's with a stat that never matches.
    Kept(String),
    /// The write failed: a notice and the same entry as `Kept`.
    Failed(String),
    /// The disk is full: the move stops.
    Full(String),
}

struct Worker<'a> {
    prepared: &'a Prepared,
    repo: Option<Repository>,
    counter: &'a AtomicUsize,
}

impl Worker<'_> {
    fn repo(&mut self) -> Result<&Repository, String> {
        if self.repo.is_none() {
            self.repo = Some(Repository::open(&self.prepared.workdir).map_err(|e| e.message().to_string())?);
        }
        Ok(self.repo.as_ref().expect("opened"))
    }

    fn target(&self, job: &Job) -> PathBuf {
        self.prepared.workdir.join(&job.path)
    }

    /// Checks that nothing from the workdir down to the parent of `path` is a link, creating the missing folders.
    fn parent(&self, path: &str) -> Result<PathBuf, String> {
        let mut current = self.prepared.workdir.clone();
        let parts: Vec<&str> = path.split('/').collect();
        for part in &parts[..parts.len() - 1] {
            current.push(part);
            loop {
                match std::fs::symlink_metadata(&current) {
                    Ok(meta) => {
                        if is_link(&meta, &current) {
                            return Err(format!("{} is a link, which is not followed", rel(&self.prepared.workdir, &current)));
                        }
                        if !meta.is_dir() {
                            return Err(format!("{} is a file where a folder is needed", rel(&self.prepared.workdir, &current)));
                        }
                        break;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => match std::fs::create_dir(&current) {
                        Ok(()) => {}
                        // another worker made it: look again
                        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                        Err(error) => return Err(format!("{}: {error}", rel(&self.prepared.workdir, &current))),
                    },
                    Err(error) => return Err(format!("{}: {error}", rel(&self.prepared.workdir, &current))),
                }
            }
        }
        Ok(current)
    }

    fn remove(&mut self, job: &Job) -> Outcome {
        let path = self.target(job);
        let now = see(&path);
        if now.kind == Kind::Missing {
            return Outcome::Removed;
        }
        let was_gitlink = job.old.is_some_and(|(_, mode)| mode == GITLINK);
        if was_gitlink {
            // a submodule's folder goes only when it is empty; the proof refused anything else
            let _ = std::fs::remove_dir(&path);
            return Outcome::Removed;
        }
        if now != job.seen {
            return Outcome::Kept(format!("{} changed while the branch was being switched and was left as it is", job.path));
        }
        clear_readonly(&path);
        let removed = match now.kind {
            Kind::Dir => std::fs::remove_dir(&path),
            _ => std::fs::remove_file(&path).or_else(|first| {
                // a link to a folder on Windows is removed as a folder
                std::fs::remove_dir(&path).map_err(|_| first)
            }),
        };
        match removed {
            Ok(()) => Outcome::Removed,
            Err(error) if disk_full(&error) => Outcome::Full(error.to_string()),
            Err(error) => Outcome::Kept(format!("{} could not be removed ({error}) and was left as it is", job.path)),
        }
    }

    fn write(&mut self, job: &Job) -> Outcome {
        let (id, mode) = job.new.expect("a write has a target");
        let path = self.target(job);
        if job.already {
            return match std::fs::symlink_metadata(&path) {
                Ok(meta) => Outcome::Wrote(entry_from(&job.path, mode, id, Some(&stat_of(&meta)))),
                Err(error) => Outcome::Failed(format!("{} could not be looked at ({error})", job.path)),
            };
        }
        let parent = match self.parent(&job.path) {
            Ok(parent) => parent,
            Err(reason) => return Outcome::Failed(format!("{} was not written ({reason})", job.path)),
        };
        if mode == GITLINK {
            return match std::fs::create_dir(&path) {
                Ok(()) => Outcome::Wrote(entry_from(&job.path, mode, id, None)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    Outcome::Wrote(entry_from(&job.path, mode, id, None))
                }
                Err(error) => Outcome::Failed(format!("{} was not made ({error})", job.path)),
            };
        }
        let temporary = parent.join(temp_name(self.counter));
        let made = self.make_temporary(job, &temporary, id, mode);
        let made = match made {
            Ok(made) => made,
            Err(error) => {
                let _ = std::fs::remove_file(&temporary);
                return if disk_full(&error) {
                    Outcome::Full(error.to_string())
                } else {
                    Outcome::Failed(format!("{} was not written ({error})", job.path))
                };
            }
        };
        let temporary_meta = made;
        // the second look: the target is what the proof saw, or it stays
        let now = see(&path);
        if now != job.seen {
            // a folder that the proof saw (its files were removed, it may be gone or left empty) is not a change
            let folder_went = job.seen.kind == Kind::Dir && matches!(now.kind, Kind::Dir | Kind::Missing);
            if !folder_went {
                let _ = std::fs::remove_file(&temporary);
                return Outcome::Kept(format!(
                    "{} changed while the branch was being switched and was left as it is; it shows as changed",
                    job.path
                ));
            }
        }
        if now.kind == Kind::Dir && remove_empty_tree(&path).is_err() {
            let _ = std::fs::remove_file(&temporary);
            return Outcome::Failed(format!("{} is a folder with files in it and was not replaced", job.path));
        }
        if now.kind != Kind::Missing && now.kind != Kind::Dir {
            clear_readonly(&path);
        }
        let renamed = super::index_txn::rename_with_retry(&temporary, &path, std::time::Duration::from_millis(300));
        if let Err(error) = renamed {
            let _ = std::fs::remove_file(&temporary);
            let text = error.message().to_string();
            return Outcome::Failed(format!("{} was not written ({text}); it shows as changed", job.path));
        }
        let entry = entry_from(&job.path, mode, id, Some(&stat_of(&temporary_meta)));
        // the stat of the file we wrote, unless somebody saved it between the rename and now
        match std::fs::symlink_metadata(&path) {
            Ok(after) if after.len() == temporary_meta.len() && after.modified().ok() == temporary_meta.modified().ok() => {
                Outcome::Wrote(IndexEntry { ctime: IndexTime::new(stat_of(&after).ctime.0, stat_of(&after).ctime.1), ..entry })
            }
            _ => Outcome::WroteUntrusted(entry_from(&job.path, mode, id, None)),
        }
    }

    /// Writes the content (or the link) to `temporary`; the metadata of what was made.
    fn make_temporary(&mut self, job: &Job, temporary: &Path, id: Oid, mode: u32) -> std::io::Result<std::fs::Metadata> {
        let other = |text: String| std::io::Error::other(text);
        let blob_bytes = {
            let repo = self.repo().map_err(other)?;
            repo.find_blob(id).map(|blob| blob.content().to_vec()).map_err(|e| std::io::Error::other(e.message().to_string()))?
        };
        if mode == SYMLINK {
            return self.make_link(&blob_bytes, temporary);
        }
        let plan = job.plan.unwrap_or(Plan { crlf: crate::native_patch::convert::Crlf::Binary, ident: false });
        let content = self.prepared.converter.to_worktree(plan, &blob_bytes, id);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(if mode & 0o100 != 0 { 0o777 } else { 0o666 });
        }
        let mut file = options.open(temporary)?;
        std::io::Write::write_all(&mut file, &content)?;
        drop(file);
        std::fs::symlink_metadata(temporary)
    }

    fn make_link(&mut self, target_text: &[u8], temporary: &Path) -> std::io::Result<std::fs::Metadata> {
        if self.prepared.settings.symlinks {
            let text = std::str::from_utf8(target_text)
                .map_err(|_| std::io::Error::other("the link's target is not text".to_string()))?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(text, temporary)?;
            #[cfg(windows)]
            {
                // Windows resolves a link's target only with backslashes in it; Git writes it that way too
                let text = text.replace('/', "\\");
                let folder = temporary.parent().unwrap_or(Path::new("")).join(&text);
                if folder.is_dir() {
                    std::os::windows::fs::symlink_dir(&text, temporary)?;
                } else {
                    std::os::windows::fs::symlink_file(&text, temporary)?;
                }
            }
        } else {
            std::fs::write(temporary, target_text)?;
        }
        std::fs::symlink_metadata(temporary)
    }
}

fn rel(workdir: &Path, path: &Path) -> String {
    path.strip_prefix(workdir).unwrap_or(path).to_string_lossy().replace('\\', "/")
}

/// Removes a folder that holds only empty folders; refuses (and changes only the empty ones) when a file is in it.
pub(super) fn remove_empty_tree(path: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let meta = std::fs::symlink_metadata(entry.path())?;
        if meta.is_dir() && !is_link(&meta, &entry.path()) {
            remove_empty_tree(&entry.path())?;
        } else {
            return Err(std::io::Error::other("not empty"));
        }
    }
    std::fs::remove_dir(path)
}

// ---------------------------------------------------------------------------------------------- parallel run

pub(super) fn worker_count(items: usize) -> usize {
    let cpus = std::thread::available_parallelism().map_or(2, |n| n.get());
    (items / 24 + 1).min(cpus).min(8)
}

/// Runs `work` for every item on several threads and returns the answers in the order of the items.
pub(super) fn parallel<T: Sync, R: Send>(items: &[T], stop: &AtomicBool, work: impl Fn(&T) -> R + Sync) -> Vec<Option<R>> {
    parallel_with(items, stop, || (), |(), item| work(item))
}

/// The same, with a state of its own for each thread (`init` makes it when the thread starts).
pub(super) fn parallel_with<T: Sync, R: Send, S>(
    items: &[T],
    stop: &AtomicBool,
    init: impl Fn() -> S + Sync,
    work: impl Fn(&mut S, &T) -> R + Sync,
) -> Vec<Option<R>> {
    let workers = worker_count(items.len());
    let next = AtomicUsize::new(0);
    let mut out: Vec<Option<R>> = Vec::with_capacity(items.len());
    out.resize_with(items.len(), || None);
    let run = |next: &AtomicUsize| -> Vec<(usize, R)> {
        let mut state = init();
        let mut done = Vec::new();
        loop {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let at = next.fetch_add(1, Ordering::Relaxed);
            if at >= items.len() {
                break;
            }
            done.push((at, work(&mut state, &items[at])));
        }
        done
    };
    if workers <= 1 {
        for (at, answer) in run(&next) {
            out[at] = Some(answer);
        }
        return out;
    }
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers).map(|_| scope.spawn(|| run(&next))).collect();
        for handle in handles {
            for (at, answer) in handle.join().expect("a worker does not panic") {
                out[at] = Some(answer);
            }
        }
    });
    out
}

// -------------------------------------------------------------------------------------------------------- apply

/// Carries out the move of `token` in the working folder and in `index` (the locked copy), without saving the index.
/// Removals come first (then the folders they leave empty), then the writes.
pub fn apply(token: Token, index: &mut Index) -> Result<Applied, Stopped> {
    let prepared = token.0;
    let counter = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let mut notices: Vec<String> = Vec::new();
    let mut changed = false;
    let writes: Vec<&Job> = prepared.jobs.iter().filter(|job| job.new.is_some()).collect();
    let removals: Vec<&Job> = prepared.jobs.iter().filter(|job| job.new.is_none()).collect();
    if writes.iter().any(|job| !job.already) {
        let wanted: Vec<&Job> = writes.iter().copied().filter(|job| !job.already).collect();
        let owned: Vec<Job> = wanted
            .iter()
            .map(|job| Job { path: job.path.clone(), old: job.old, new: job.new, seen: job.seen, plan: job.plan, already: false })
            .collect();
        if let Err(error) = save_record(&prepared.git_dir, &owned) {
            return Err(Stopped {
                notices,
                cause: format!("the record of the files to write could not be saved ({error})"),
                changed: false,
            });
        }
    }
    let make_worker = || Worker { prepared: &prepared, repo: None, counter: &counter };
    let injected = |name: &str, changed: bool, notices: Vec<String>| -> Result<(), Stopped> {
        super::failpoint(name).map_err(|error| Stopped { notices, cause: error.to_string(), changed })
    };

    // 1. removals
    injected("worktree:removals", changed, notices.clone())?;
    let answers = parallel_with(&removals, &stop, make_worker, |worker, job| {
        let outcome = worker.remove(job);
        if matches!(outcome, Outcome::Full(_)) {
            stop.store(true, Ordering::Relaxed);
        }
        outcome
    });
    let mut removed_paths: Vec<&str> = Vec::new();
    let mut dropped: Vec<&str> = Vec::new();
    let mut full: Option<String> = None;
    for (job, answer) in removals.iter().zip(answers) {
        match answer {
            Some(Outcome::Removed) => {
                changed = true;
                removed_paths.push(&job.path);
                dropped.push(&job.path);
            }
            Some(Outcome::Kept(text)) | Some(Outcome::Failed(text)) => {
                notices.push(text);
                dropped.push(&job.path);
            }
            Some(Outcome::Full(text)) => full = Some(text),
            _ => {}
        }
    }
    // the folders the removals left empty
    let mut folders: Vec<String> = Vec::new();
    for path in &removed_paths {
        let mut end = path.len();
        while let Some(at) = path[..end].rfind('/') {
            folders.push(path[..at].to_string());
            end = at;
        }
    }
    folders.sort_by_key(|folder| std::cmp::Reverse(folder.len()));
    folders.dedup();
    for folder in folders {
        let full_path = prepared.workdir.join(&folder);
        // only a real folder; never through a link
        if see(&full_path).kind == Kind::Dir {
            let _ = std::fs::remove_dir(&full_path);
        }
    }
    if let Some(cause) = full {
        return Err(Stopped { notices, cause: format!("the disk is full ({cause})"), changed });
    }

    // 2. writes
    injected("worktree:writes", changed, notices.clone())?;
    let answers = parallel_with(&writes, &stop, make_worker, |worker, job| {
        let outcome = worker.write(job);
        if matches!(outcome, Outcome::Full(_)) {
            stop.store(true, Ordering::Relaxed);
        }
        outcome
    });
    let mut entries: Vec<IndexEntry> = Vec::new();
    for (job, answer) in writes.iter().zip(answers) {
        match answer {
            Some(Outcome::Wrote(entry)) => entries.push(entry),
            Some(Outcome::WroteUntrusted(entry)) => {
                notices.push(format!("{} was saved by another program while it was written; it shows as changed", job.path));
                entries.push(entry);
            }
            Some(Outcome::Kept(text)) | Some(Outcome::Failed(text)) => {
                notices.push(text);
                // the entry is the target's, its stat can never match: the file shows as changed (or as deleted)
                let (id, mode) = job.new.expect("a write has a target");
                entries.push(entry_from(&job.path, mode, id, None));
            }
            Some(Outcome::Full(text)) => full = Some(text),
            Some(Outcome::Removed) => {}
            None => {}
        }
    }
    if let Some(cause) = full {
        return Err(Stopped { notices, cause: format!("the disk is full ({cause})"), changed: true });
    }
    if entries.len() < writes.len() {
        return Err(Stopped { notices, cause: "the move was stopped".to_string(), changed: true });
    }

    injected("worktree:index", true, notices.clone())?;
    // 3. the index: removals first, so that a file and a folder of one name never meet in it
    for path in &dropped {
        let _ = index.remove(Path::new(path), 0);
    }
    for entry in &entries {
        if let Err(error) = index.add(entry) {
            return Err(Stopped {
                notices,
                cause: format!("the index entry of {} could not be made ({})", String::from_utf8_lossy(&entry.path), error.message()),
                changed: true,
            });
        }
    }
    Ok(Applied { notices })
}
