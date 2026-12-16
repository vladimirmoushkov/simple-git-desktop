//! Who holds the locks of a switch, so that the locks of a switch that was killed can be told from the locks of one that
//! is running, and from anybody else's.
//!
//! A time is no proof: NTFS gives a file made under a name that was deleted a few seconds ago the old file's creation
//! time ("tunneling"), clocks are set back, files are copied with their times. So a lock is removed only when it is
//! provably the lock of a dead switch of ours:
//!
//! - the switch writes `sgd-switch-owner` in the Git folder *before* it takes a lock, exclusively (a second switch finds
//!   it and sees a live owner at once): its process id and the process's start time (an id that is reused by another
//!   process has another start time), and a random nonce;
//! - when the switch has made `HEAD.lock` it writes the nonce into it and records the lock file's identity (the volume
//!   and file index on Windows, the device and inode elsewhere); the same for `index.lock` (identity only: that file's
//!   content is the index);
//! - a later switch removes a lock only when the owner is gone (its id is not running, or runs with another start time)
//!   and the lock has the recorded identity (and, for `HEAD.lock`, the nonce). Anything it cannot prove stays, and the
//!   error names the locks.
//!
//! The owner file is removed when the switch ends, after its locks.

use anyhow::Result;
use std::path::{Path, PathBuf};

const OWNER: &str = "sgd-switch-owner";
const HEAD_LOCK: &str = "HEAD.lock";
const INDEX_LOCK: &str = "index.lock";

// ------------------------------------------------------------------------------------------ what the system tells

/// The start time of process `pid`, in the system's own unit, when it can be told.
#[doc(hidden)]
#[cfg(windows)]
pub fn process_start(pid: u32) -> Option<u64> {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, process_id: u32) -> *mut c_void;
        fn GetProcessTimes(
            process: *mut c_void,
            created: *mut u64,
            exited: *mut u64,
            kernel: *mut u64,
            user: *mut u64,
        ) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    const QUERY_LIMITED: u32 = 0x1000;
    // SAFETY: plain Win32 calls; the handle is closed before returning and every pointer is to a live local.
    unsafe {
        let handle = OpenProcess(QUERY_LIMITED, 0, pid);
        if handle.is_null() {
            return None;
        }
        let (mut created, mut exited, mut kernel, mut user) = (0u64, 0u64, 0u64, 0u64);
        let ok = GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user);
        CloseHandle(handle);
        (ok != 0 && created != 0).then_some(created)
    }
}

#[doc(hidden)]
#[cfg(target_os = "linux")]
pub fn process_start(pid: u32) -> Option<u64> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // the command name is in parentheses and may hold anything: the fields start after the last one
    let rest = &text[text.rfind(')')? + 1..];
    rest.split_whitespace().nth(19)?.parse().ok()
}

#[doc(hidden)]
#[cfg(all(unix, not(target_os = "linux")))]
pub fn process_start(_pid: u32) -> Option<u64> {
    None
}

/// What names the file at `path` for as long as it exists: the volume and the file index (Windows), the device and the
/// inode (elsewhere). A file made under the name of a deleted one has another.
#[doc(hidden)]
#[cfg(windows)]
pub fn file_identity(path: &Path) -> Option<String> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    #[repr(C)]
    struct ByHandle {
        attributes: u32,
        created: [u32; 2],
        accessed: [u32; 2],
        written: [u32; 2],
        volume: u32,
        size_high: u32,
        size_low: u32,
        links: u32,
        index_high: u32,
        index_low: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandle(file: *mut std::ffi::c_void, info: *mut ByHandle) -> i32;
    }
    const READ_ATTRIBUTES: u32 = 0x80;
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    // an open for its attributes only conflicts with no sharing mode, so a lock that Git holds can be asked too
    let file = std::fs::OpenOptions::new()
        .access_mode(READ_ATTRIBUTES)
        .share_mode(7)
        .custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS)
        .open(path)
        .ok()?;
    let mut info = ByHandle {
        attributes: 0,
        created: [0; 2],
        accessed: [0; 2],
        written: [0; 2],
        volume: 0,
        size_high: 0,
        size_low: 0,
        links: 0,
        index_high: 0,
        index_low: 0,
    };
    // SAFETY: the handle is open for the length of the call and `info` is a correctly laid out structure.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    (ok != 0).then(|| format!("{:08x}:{:08x}{:08x}", info.volume, info.index_high, info.index_low))
}

#[doc(hidden)]
#[cfg(unix)]
pub fn file_identity(path: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(path).ok()?;
    Some(format!("{:x}:{:x}", meta.dev(), meta.ino()))
}

/// Whether the process that wrote an owner file is provably gone: its id runs no process, or runs one that started at
/// another time (the id was reused). Our own process is never gone: a second switch in it is a second writer.
fn owner_gone(pid: u32, start: Option<u64>) -> bool {
    if pid == std::process::id() {
        return false;
    }
    if !super::worktree_writer::process_alive(pid) {
        return true;
    }
    matches!((start, process_start(pid)), (Some(recorded), Some(now)) if recorded != now)
}

/// 32 hexadecimal characters nobody can guess from the time or the process id.
fn new_nonce() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut text = String::new();
    for round in 0..2u32 {
        // `RandomState` is seeded by the system for every instance
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u32(round);
        hasher.write_u32(std::process::id());
        hasher.write_u128(
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0),
        );
        text.push_str(&format!("{:016x}", hasher.finish()));
    }
    text
}

// ---------------------------------------------------------------------------------------------------- the owner file

#[derive(Debug, Clone, PartialEq, Eq)]
struct Owner {
    pid: u32,
    start: Option<u64>,
    nonce: String,
    head_lock: Option<String>,
    index_lock: Option<String>,
}

impl Owner {
    fn text(&self) -> String {
        let mut text = format!("sgd-owner 1\npid {}\n", self.pid);
        match self.start {
            Some(start) => text.push_str(&format!("start {start}\n")),
            None => text.push_str("start -\n"),
        }
        text.push_str(&format!("nonce {}\n", self.nonce));
        if let Some(identity) = &self.head_lock {
            text.push_str(&format!("head-lock {identity}\n"));
        }
        if let Some(identity) = &self.index_lock {
            text.push_str(&format!("index-lock {identity}\n"));
        }
        text
    }

    fn parse(text: &str) -> Option<Owner> {
        let mut lines = text.lines();
        if lines.next()? != "sgd-owner 1" {
            return None;
        }
        let mut owner = Owner { pid: 0, start: None, nonce: String::new(), head_lock: None, index_lock: None };
        for line in lines {
            let (key, value) = line.split_once(' ')?;
            match key {
                "pid" => owner.pid = value.parse().ok()?,
                "start" => owner.start = if value == "-" { None } else { Some(value.parse().ok()?) },
                "nonce" => owner.nonce = value.to_string(),
                "head-lock" => owner.head_lock = Some(value.to_string()),
                "index-lock" => owner.index_lock = Some(value.to_string()),
                _ => {}
            }
        }
        (owner.pid != 0 && owner.nonce.len() == 32).then_some(owner)
    }
}

fn read_owner(path: &Path) -> Option<Owner> {
    Owner::parse(&std::fs::read_to_string(path).ok()?)
}

/// The owner file of a switch in the Git folder `git_dir`, held until the drop (which removes it).
pub(crate) struct SwitchOwner {
    path: PathBuf,
    git_dir: PathBuf,
    owner: Owner,
}

fn lock_names(existing: &[&str], fallback: &str) -> String {
    if existing.is_empty() { fallback.to_string() } else { existing.join(" and ") }
}

fn existing_locks(git_dir: &Path) -> Vec<&'static str> {
    [HEAD_LOCK, INDEX_LOCK].into_iter().filter(|name| std::fs::symlink_metadata(git_dir.join(name)).is_ok()).collect()
}

/// Whether the lock `name` in `git_dir` is the one `owner` made: the recorded identity, and for `HEAD.lock` the nonce.
fn lock_is_owners(git_dir: &Path, name: &str, owner: &Owner) -> bool {
    let path = git_dir.join(name);
    let recorded = if name == HEAD_LOCK { &owner.head_lock } else { &owner.index_lock };
    let Some(recorded) = recorded else { return false };
    if file_identity(&path).as_deref() != Some(recorded.as_str()) {
        return false;
    }
    if name == HEAD_LOCK {
        return std::fs::read_to_string(&path)
            .is_ok_and(|text| text.trim_end() == format!("sgd-nonce {}", owner.nonce));
    }
    true
}

impl SwitchOwner {
    /// Writes the owner file before any lock is taken. A live owner, or locks that are not provably a dead switch's own,
    /// are `LockHeld`, naming the locks; the locks of a dead switch of ours are removed here, and the old owner file
    /// with them.
    pub(crate) fn claim(git_dir: &Path, operation: &str) -> Result<SwitchOwner> {
        let path = git_dir.join(OWNER);
        let mine = Owner {
            pid: std::process::id(),
            start: process_start(std::process::id()),
            nonce: new_nonce(),
            head_lock: None,
            index_lock: None,
        };
        for _ in 0..2 {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    let wrote =
                        std::io::Write::write_all(&mut file, mine.text().as_bytes()).and_then(|()| file.sync_all());
                    drop(file);
                    if let Err(error) = wrote {
                        let _ = std::fs::remove_file(&path);
                        return Err(crate::process::git_error(format!("fatal: cannot write {OWNER}: {error}"), 128));
                    }
                    let owner = SwitchOwner { path, git_dir: git_dir.to_path_buf(), owner: mine };
                    // locks with no owner file are nobody's we know: named together, before any is taken
                    let existing = existing_locks(git_dir);
                    if !existing.is_empty() {
                        return Err(super::lock_error(operation, lock_names(&existing, OWNER)));
                    }
                    return Ok(owner);
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => {
                    return Err(crate::process::git_error(format!("fatal: cannot create {OWNER}: {error}"), 128));
                }
            }
            Self::recover(git_dir, &path, operation)?;
        }
        Err(super::lock_error(operation, OWNER))
    }

    /// The owner file is there: it is a live switch's (refused), or a dead one's, whose locks are removed when they
    /// are provably its own.
    fn recover(git_dir: &Path, path: &Path, operation: &str) -> Result<()> {
        let existing = existing_locks(git_dir);
        let Some(old) = read_owner(path) else {
            // A file nobody can read: a switch that died while it wrote it, or something else. With no lock about, and
            // not just written (another switch may be in the middle of it), it is removed; otherwise it stays.
            let old_enough = std::fs::metadata(path)
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|time| time.elapsed().ok())
                .is_some_and(|age| age > std::time::Duration::from_secs(10));
            if existing.is_empty() && old_enough {
                let _ = std::fs::remove_file(path);
                return Ok(());
            }
            return Err(super::lock_error(operation, lock_names(&existing, OWNER)));
        };
        if !owner_gone(old.pid, old.start) {
            return Err(super::lock_error(operation, lock_names(&existing, OWNER)));
        }
        // the owner is gone: its locks go when each of them is provably its own, and none else is there
        let ours = |old: &Owner| existing.iter().all(|name| lock_is_owners(git_dir, name, old));
        if !ours(&old) {
            return Err(super::lock_error(operation, lock_names(&existing, OWNER)));
        }
        // claim the recovery: of two switches that find the same dead owner, one moves the file away
        let claimed = git_dir.join(format!("{OWNER}.{}.stale", std::process::id()));
        if std::fs::rename(path, &claimed).is_err() {
            return Err(super::lock_error(operation, lock_names(&existing, OWNER)));
        }
        // once more, now that nobody else can be recovering
        let existing_now = existing_locks(git_dir);
        if existing_now.iter().all(|name| lock_is_owners(git_dir, name, &old)) {
            for name in &existing_now {
                if std::fs::remove_file(git_dir.join(name)).is_err() {
                    let _ = std::fs::rename(&claimed, path);
                    return Err(super::lock_error(operation, lock_names(&existing_now, OWNER)));
                }
            }
            let _ = std::fs::remove_file(&claimed);
            Ok(())
        } else {
            let _ = std::fs::rename(&claimed, path);
            Err(super::lock_error(operation, lock_names(&existing_now, OWNER)))
        }
    }

    fn save(&self) -> std::io::Result<()> {
        let temporary = self.git_dir.join(format!("{OWNER}.{}.new", std::process::id()));
        std::fs::write(&temporary, self.owner.text())?;
        std::fs::rename(&temporary, &self.path).inspect_err(|_| {
            let _ = std::fs::remove_file(&temporary);
        })
    }

    /// `HEAD.lock` was just made by this switch: the nonce goes into it and its identity into the owner file.
    pub(crate) fn locked_head(&mut self, lock: &Path) -> Result<()> {
        let wrote = std::fs::OpenOptions::new().write(true).open(lock).and_then(|mut file| {
            std::io::Write::write_all(&mut file, format!("sgd-nonce {}\n", self.owner.nonce).as_bytes())
        });
        if let Err(error) = wrote {
            return Err(crate::process::git_error(format!("fatal: cannot write HEAD.lock: {error}"), 128));
        }
        self.owner.head_lock = file_identity(lock);
        self.save().map_err(|error| crate::process::git_error(format!("fatal: cannot write {OWNER}: {error}"), 128))
    }

    /// `index.lock` was just made by this switch: its identity goes into the owner file.
    pub(crate) fn locked_index(&mut self, lock: &Path) -> Result<()> {
        self.owner.index_lock = file_identity(lock);
        self.save().map_err(|error| crate::process::git_error(format!("fatal: cannot write {OWNER}: {error}"), 128))
    }
}

impl Drop for SwitchOwner {
    fn drop(&mut self) {
        // only our own: the file may have been taken over if this process was thought dead
        if read_owner(&self.path)
            .is_some_and(|on_disk| on_disk.pid == self.owner.pid && on_disk.nonce == self.owner.nonce)
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}
