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
//!   and file index on Windows; the device, inode and time of creation elsewhere); the same for `index.lock`
//!   (identity only: that file's content is the index);
//! - a later switch removes a lock only when the owner is gone (its id is not running, or runs with another start time)
//!   and the lock has the recorded identity (and, for `HEAD.lock`, the nonce). Anything it cannot prove stays, and the
//!   error names the locks.
//!
//! - a lock is recovered only on a local volume whose file identities are stable (local NTFS on Windows, a local file
//!   system of the usual kinds on Linux, APFS and HFS+ on macOS). On a network volume, on FAT or exFAT, on ReFS or on
//!   anything not known, nothing is ever removed: another computer's process id means nothing here, and an identity
//!   can be reused. The owner file also names the computer, and an owner on another computer is a live owner.
//!
//! The owner file is removed when the switch ends, after its locks.

use crate::ref_store::files::HEAD_LOCK;
use anyhow::Result;
use std::path::{Path, PathBuf};

const OWNER: &str = "sgd-switch-owner";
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

/// What names the file at `path` for as long as it exists: the volume serial number and the 128-bit file id (Windows:
/// `FILE_ID_INFO`, which ReFS needs as well as NTFS), the device, the inode and the time the file was made (elsewhere:
/// ext4 and XFS give the inode of a deleted file to the next new one at once, so the inode alone names a stranger's
/// lock too). A file made under the name of a deleted one has another.
#[doc(hidden)]
#[cfg(windows)]
pub fn file_identity(path: &Path) -> Option<String> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    #[repr(C)]
    struct FileIdInfo {
        volume: u64,
        file_id: [u8; 16],
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandleEx(
            file: *mut std::ffi::c_void,
            class: i32,
            info: *mut FileIdInfo,
            size: u32,
        ) -> i32;
    }
    const FILE_ID_INFO: i32 = 18;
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
    let mut info = FileIdInfo { volume: 0, file_id: [0; 16] };
    // SAFETY: the handle is open for the length of the call and `info` is a correctly laid out structure of its size.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FILE_ID_INFO,
            &mut info,
            std::mem::size_of::<FileIdInfo>() as u32,
        )
    };
    (ok != 0).then(|| {
        let id: String = info.file_id.iter().rev().map(|b| format!("{b:02x}")).collect();
        format!("{:016x}:{id}", info.volume)
    })
}

#[doc(hidden)]
#[cfg(unix)]
pub fn file_identity(path: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(path).ok()?;
    let mut identity = format!("{:x}:{:x}", meta.dev(), meta.ino());
    // Where the system keeps no such time (tmpfs on older Linux kernels, which does not give an inode out again), the
    // device and the inode are all there is.
    if let Some(made) = meta.created().ok().and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok()) {
        identity.push_str(&format!(":{:x}", made.as_nanos()));
    }
    Some(identity)
}

/// The name of this computer.
#[doc(hidden)]
#[cfg(windows)]
pub fn host_name() -> Option<String> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetComputerNameW(buffer: *mut u16, size: *mut u32) -> i32;
    }
    let mut buffer = [0u16; 64];
    let mut size = buffer.len() as u32;
    // SAFETY: `buffer` has room for `size` characters, which the call is told.
    let ok = unsafe { GetComputerNameW(buffer.as_mut_ptr(), &mut size) };
    (ok != 0 && size > 0).then(|| clean_host(&String::from_utf16_lossy(&buffer[..size as usize])))
}

#[doc(hidden)]
#[cfg(unix)]
pub fn host_name() -> Option<String> {
    unsafe extern "C" {
        fn gethostname(name: *mut std::ffi::c_char, length: usize) -> i32;
    }
    let mut buffer = [0u8; 256];
    // SAFETY: `buffer` has room for the length that the call is told.
    let ok = unsafe { gethostname(buffer.as_mut_ptr().cast(), buffer.len() - 1) };
    let end = buffer.iter().position(|b| *b == 0).unwrap_or(buffer.len());
    (ok == 0 && end > 0).then(|| clean_host(&String::from_utf8_lossy(&buffer[..end])))
}

/// A name that is one word, as the owner file is read by words.
fn clean_host(name: &str) -> String {
    name.chars().map(|c| if c.is_whitespace() { '_' } else { c }).collect::<String>().to_lowercase()
}

thread_local! {
    static VOLUME_OVERRIDE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Test support: on this thread, answers whether the volume allows recovering locks (`None` asks the system).
#[doc(hidden)]
pub fn set_volume_allows_recovery(answer: Option<bool>) {
    VOLUME_OVERRIDE.with(|slot| slot.set(answer));
}

/// Whether the volume of `path` is one on which a lock can be told from a stranger's: local, and with file identities that
/// are never reused.
#[doc(hidden)]
pub fn volume_allows_recovery(path: &Path) -> bool {
    if let Some(answer) = VOLUME_OVERRIDE.with(std::cell::Cell::get) {
        return answer;
    }
    local_stable_volume(path)
}

#[cfg(windows)]
fn local_stable_volume(path: &Path) -> bool {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetVolumePathNameW(file: *const u16, root: *mut u16, length: u32) -> i32;
        fn GetDriveTypeW(root: *const u16) -> u32;
        fn GetVolumeInformationW(
            root: *const u16,
            volume_name: *mut u16,
            volume_name_size: u32,
            serial: *mut u32,
            max_component: *mut u32,
            flags: *mut u32,
            file_system: *mut u16,
            file_system_size: u32,
        ) -> i32;
    }
    const DRIVE_FIXED: u32 = 3;
    let Ok(canonical) = std::fs::canonicalize(path) else { return false };
    // `\\?\C:\x` and `\\?\UNC\server\share\x` as the plain forms the volume calls take
    let text = canonical.to_string_lossy().into_owned();
    let plain = if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        text
    };
    let wide: Vec<u16> = std::ffi::OsString::from(&plain).encode_wide().chain(Some(0)).collect();
    let mut root = [0u16; 261];
    // SAFETY: the buffers are as long as the lengths the calls are told, and the strings end with a zero.
    unsafe {
        if GetVolumePathNameW(wide.as_ptr(), root.as_mut_ptr(), root.len() as u32) == 0 {
            return false;
        }
        if GetDriveTypeW(root.as_ptr()) != DRIVE_FIXED {
            return false;
        }
        let mut file_system = [0u16; 64];
        let ok = GetVolumeInformationW(
            root.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            file_system.as_mut_ptr(),
            file_system.len() as u32,
        );
        let end = file_system.iter().position(|c| *c == 0).unwrap_or(file_system.len());
        // ReFS truncates its ids on some versions and cannot be proved stable here
        ok != 0 && std::ffi::OsString::from_wide(&file_system[..end]).to_string_lossy().eq_ignore_ascii_case("NTFS")
    }
}

#[cfg(target_os = "linux")]
fn local_stable_volume(path: &Path) -> bool {
    let Ok(canonical) = std::fs::canonicalize(path) else { return false };
    let Ok(table) = std::fs::read_to_string("/proc/self/mountinfo") else { return false };
    let unescape = |text: &str| -> String {
        let bytes = text.as_bytes();
        let mut out = Vec::new();
        let mut at = 0;
        while at < bytes.len() {
            if bytes[at] == b'\\'
                && at + 3 < bytes.len()
                && let Ok(code) = u8::from_str_radix(&text[at + 1..at + 4], 8)
            {
                out.push(code);
                at += 4;
            } else {
                out.push(bytes[at]);
                at += 1;
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    };
    let mut best: Option<(usize, String)> = None;
    for line in table.lines() {
        let Some((before, after)) = line.split_once(" - ") else { continue };
        let Some(point) = before.split(' ').nth(4) else { continue };
        let Some(kind) = after.split(' ').next() else { continue };
        let point = std::path::PathBuf::from(unescape(point));
        if canonical.starts_with(&point) {
            let length = point.as_os_str().len();
            if best.as_ref().is_none_or(|(longest, _)| length >= *longest) {
                best = Some((length, kind.to_string()));
            }
        }
    }
    best.is_some_and(|(_, kind)| {
        matches!(
            kind.as_str(),
            "ext2" | "ext3" | "ext4" | "xfs" | "btrfs" | "f2fs" | "zfs" | "tmpfs" | "overlay" | "reiserfs" | "jfs"
        )
    })
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn local_stable_volume(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    unsafe extern "C" {
        fn statfs(path: *const std::ffi::c_char, buffer: *mut u8) -> i32;
    }
    let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return false };
    // `struct statfs` of macOS: `f_flags` at 64, `f_fssubtype` at 68, `f_fstypename` at 72 (16 bytes); 2168 bytes in all
    let mut buffer = vec![0u8; 4096];
    // SAFETY: the buffer is larger than the structure and the path ends with a zero.
    if unsafe { statfs(c_path.as_ptr(), buffer.as_mut_ptr()) } != 0 {
        return false;
    }
    const F_FLAGS: usize = 64;
    let flags = u32::from_ne_bytes([buffer[F_FLAGS], buffer[F_FLAGS + 1], buffer[F_FLAGS + 2], buffer[F_FLAGS + 3]]);
    let name = &buffer[72..88];
    let end = name.iter().position(|b| *b == 0).unwrap_or(name.len());
    const MNT_LOCAL: u32 = 0x1000;
    flags & MNT_LOCAL != 0 && matches!(&name[..end], b"apfs" | b"hfs")
}

#[cfg(not(any(windows, target_os = "linux", all(target_os = "macos", target_arch = "aarch64"))))]
fn local_stable_volume(_path: &Path) -> bool {
    false
}

/// Whether the switch that wrote an owner file is provably gone: it ran on this computer, and its id runs no process or
/// runs one that started at another time (the id was reused). On another computer, or when the computer is not named,
/// it is not gone: this computer cannot tell. This process's own id is gone only when it was reused by a restart.
fn owner_gone(owner: &Owner) -> bool {
    let here = host_name();
    if here.is_none() || owner.host != here {
        return false;
    }
    let (pid, start) = (owner.pid, owner.start);
    if pid == std::process::id() {
        return matches!((start, process_start(pid)), (Some(recorded), Some(now)) if recorded != now);
    }
    if !super::worktree_writer::process_alive(pid) {
        return true;
    }
    matches!((start, process_start(pid)), (Some(recorded), Some(now)) if recorded != now)
}

/// This process, for the mark on something that it makes and that a kill would leave.
pub(crate) fn mark() -> String {
    let pid = std::process::id();
    let (head_lock, index_lock) = (None, None);
    Owner { host: host_name(), pid, start: process_start(pid), nonce: new_nonce(), head_lock, index_lock }.text()
}

/// Whether the process that wrote the mark `text`, found at `place`, is provably gone, or is this one.
pub(crate) fn mark_is_left(text: &str, place: &Path) -> bool {
    Owner::parse(text).is_some_and(|owner| {
        let own =
            owner.pid == std::process::id() && owner.host == host_name() && owner.start == process_start(owner.pid);
        own || (volume_allows_recovery(place) && owner_gone(&owner))
    })
}

/// Whether the process that wrote the mark `text` runs on this computer, as far as the system tells.
pub(crate) fn mark_lives(text: &str) -> bool {
    Owner::parse(text).is_some_and(|owner| {
        let is_here = owner.host.is_some() && owner.host == host_name();
        is_here && super::worktree_writer::process_alive(owner.pid) && !owner_gone(&owner)
    })
}

/// The same for a file whose name holds only the process id.
pub(crate) fn pid_is_left(pid: u32, place: &Path) -> bool {
    pid == std::process::id() || (volume_allows_recovery(place) && !super::worktree_writer::process_alive(pid))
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
    host: Option<String>,
    pid: u32,
    start: Option<u64>,
    nonce: String,
    head_lock: Option<String>,
    index_lock: Option<String>,
}

impl Owner {
    fn text(&self) -> String {
        let mut text = format!("sgd-owner 1\nhost {}\npid {}\n", self.host.as_deref().unwrap_or("-"), self.pid);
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
        let mut owner =
            Owner { host: None, pid: 0, start: None, nonce: String::new(), head_lock: None, index_lock: None };
        for line in lines {
            let (key, value) = line.split_once(' ')?;
            match key {
                "host" => owner.host = (value != "-").then(|| value.to_string()),
                "pid" => owner.pid = value.parse().ok()?,
                "start" => owner.start = if value == "-" { None } else { Some(value.parse().ok()?) },
                "nonce" => owner.nonce = value.to_string(),
                "head-lock" => owner.head_lock = Some(value.to_string()),
                "index-lock" => owner.index_lock = Some(value.to_string()),
                _ => {}
            }
        }
        // id-lint: a nonce
        (owner.pid != 0 && owner.nonce.len() == 32).then_some(owner)
    }
}

fn read_owner(path: &Path) -> Option<Owner> {
    Owner::parse(&std::fs::read_to_string(path).ok()?)
}

/// Removes `sgd-switch-owner.<pid>.stale`, `.<pid>.new` and `.<pid>-<8 characters>.new` files (what a switch killed during a recovery or a save leaves)
/// whose process is provably gone. By exact name; only where recovery is allowed (a local volume, so that the process
/// ids are this computer's).
fn sweep_litter(git_dir: &Path) {
    if !volume_allows_recovery(git_dir) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(git_dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(rest) = name.strip_prefix(&format!("{OWNER}.")) else { continue };
        let Some(pid) = rest.strip_suffix(".stale").or_else(|| rest.strip_suffix(".new")) else { continue };
        let pid = match pid.split_once('-') {
            Some((pid, own)) if own.len() == 8 && own.bytes().all(|b| b.is_ascii_hexdigit()) => pid,
            _ => pid,
        };
        let Ok(pid) = pid.parse::<u32>() else { continue };
        if pid != std::process::id() && !super::worktree_writer::process_alive(pid) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The owner file of a switch in the Git folder `git_dir`, held until the drop (which removes it).
pub(crate) struct SwitchOwner {
    path: PathBuf,
    git_dir: PathBuf,
    owner: Owner,
}

/// The files a person has to remove by hand: the locks that exist, and the owner file (which, left behind, would make
/// the next lock look like a dead switch's own).
fn lock_names(existing: &[&str]) -> String {
    let mut names: Vec<&str> = existing.to_vec();
    names.push(OWNER);
    names.join(" and ")
}

fn existing_locks(git_dir: &Path) -> Vec<&'static str> {
    [HEAD_LOCK, INDEX_LOCK].into_iter().filter(|name| super::left_name::is_held(&git_dir.join(name))).collect()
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

/// Whether an owner file is there, a running switch's or a dead one's.
pub(super) fn is_owned(git_dir: &Path) -> bool {
    std::fs::symlink_metadata(git_dir.join(OWNER)).is_ok()
}

/// Whether a switch is running in the Git folder `git_dir`, as far as its owner file tells.
pub(super) fn is_running(git_dir: &Path) -> bool {
    read_owner(&git_dir.join(OWNER)).is_some_and(|owner| !owner_gone(&owner))
}

/// Puts the owner file at `path`, whole or not at all, and only when nothing is there (`AlreadyExists`): it is written
/// beside its place and then gets its name as a second one, which no system gives twice. A file that was cut off by a kill
/// has no owner that can be asked for: it kept every switch away (test `a_switch_killed_while_it_writes_its_owner_file_leaves_none`).
///
/// (Not flushed: what a power cut leaves of a switch is its locks, which no program can tell from a running one's by an owner
/// file that was cut off.)
fn place(path: &Path, owner: &Owner) -> std::io::Result<()> {
    let temporary = path.with_file_name(format!("{OWNER}.{}-{}.new", std::process::id(), &owner.nonce[..8]));
    let text = owner.text();
    let linked = super::lock_file::create_exclusive(&temporary).and_then(|file| {
        super::failpoint("switch-owner-made")?;
        crate::written::finish(file, text.as_bytes(), &temporary)?;
        super::failpoint("switch-owner-written")?;
        Ok(super::failpoint("switch-owner-second-name").and_then(|()| std::fs::hard_link(&temporary, path)))
    });
    let _ = std::fs::remove_file(&temporary);
    if linked?.is_ok() {
        return Ok(());
    }
    // (a network disk can make the name and lose the answer)
    if read_owner(path).is_some_and(|there| there == *owner) {
        return Ok(());
    }
    // Something is there, or the disk gives no second names (FAT, some network disks): then as a file of its own.
    let file = super::lock_file::create_exclusive(path)?;
    crate::written::finish(file, text.as_bytes(), path).inspect_err(|_| {
        let _ = std::fs::remove_file(path);
    })
}

impl SwitchOwner {
    /// Writes the owner file before any lock is taken. A live owner, or locks that are not provably a dead switch's own,
    /// are `LockHeld`, naming the locks; the locks of a dead switch of ours are removed here, and the old owner file
    /// with them.
    pub(crate) fn claim(git_dir: &Path, operation: &str) -> Result<SwitchOwner> {
        Self::claim_locks(git_dir, operation, true)
    }

    /// [`SwitchOwner::claim`] for a clone's first checkout, which writes the index and leaves `HEAD` as it is: a
    /// `HEAD.lock` that another program holds is not in its way, as it is not in the way of `git clone`'s checkout.
    pub(crate) fn claim_for_index(git_dir: &Path, operation: &str) -> Result<SwitchOwner> {
        Self::claim_locks(git_dir, operation, false)
    }

    fn claim_locks(git_dir: &Path, operation: &str, moves_head: bool) -> Result<SwitchOwner> {
        let path = git_dir.join(OWNER);
        let mine = Owner {
            host: host_name(),
            pid: std::process::id(),
            start: process_start(std::process::id()),
            nonce: new_nonce(),
            head_lock: None,
            index_lock: None,
        };
        sweep_litter(git_dir);
        for _ in 0..2 {
            match place(&path, &mine) {
                Ok(()) => {
                    let owner = SwitchOwner { path, git_dir: git_dir.to_path_buf(), owner: mine };
                    // locks with no owner file are nobody's we know: named together, before any is taken
                    let mut existing = existing_locks(git_dir);
                    existing.retain(|name| moves_head || *name != HEAD_LOCK);
                    if !existing.is_empty() {
                        return Err(super::lock_error_in(git_dir, operation, existing.join(" and ")));
                    }
                    return Ok(owner);
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => {
                    return Err(crate::errors::git_error(format!("fatal: cannot write {OWNER}: {error}"), 128));
                }
            }
            Self::recover(git_dir, &path, operation)?;
        }
        Err(super::lock_error_in(git_dir, operation, OWNER))
    }

    /// The owner file is there: it is a live switch's (refused), or a dead one's, whose locks are removed when they
    /// are provably its own.
    fn recover(git_dir: &Path, path: &Path, operation: &str) -> Result<()> {
        let existing = existing_locks(git_dir);
        let Some(old) = read_owner(path) else {
            // A file nobody can read: a switch that died while it wrote it (an older version, or a disk without second names),
            // or something else. With no lock about, and
            // not just written (another switch may be in the middle of it), it is removed; otherwise it stays.
            let old_enough = std::fs::metadata(path)
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|time| time.elapsed().ok())
                .is_some_and(|age| age > std::time::Duration::from_secs(10));
            if existing.is_empty() && old_enough && volume_allows_recovery(git_dir) {
                let _ = std::fs::remove_file(path);
                return Ok(());
            }
            return Err(super::lock_error_in(git_dir, operation, lock_names(&existing)));
        };
        if !volume_allows_recovery(git_dir) || !owner_gone(&old) {
            return Err(super::lock_error_in(git_dir, operation, lock_names(&existing)));
        }
        // the owner is gone: its locks go when each of them is provably its own, and none else is there
        let ours = |old: &Owner| existing.iter().all(|name| lock_is_owners(git_dir, name, old));
        if !ours(&old) {
            return Err(super::lock_error_in(git_dir, operation, lock_names(&existing)));
        }
        // claim the recovery: of two switches that find the same dead owner, one moves the file away
        let claimed = git_dir.join(format!("{OWNER}.{}.stale", std::process::id()));
        if std::fs::rename(path, &claimed).is_err() {
            return Err(super::lock_error_in(git_dir, operation, lock_names(&existing)));
        }
        // once more, now that nobody else can be recovering
        let existing_now = existing_locks(git_dir);
        if existing_now.iter().all(|name| lock_is_owners(git_dir, name, &old)) {
            for name in &existing_now {
                if std::fs::remove_file(git_dir.join(name)).is_err() {
                    let _ = std::fs::rename(&claimed, path);
                    return Err(super::lock_error_in(git_dir, operation, lock_names(&existing_now)));
                }
            }
            let _ = std::fs::remove_file(&claimed);
            Ok(())
        } else {
            let _ = std::fs::rename(&claimed, path);
            Err(super::lock_error_in(git_dir, operation, lock_names(&existing_now)))
        }
    }

    /// `lock`: the one that was just made (a kill here leaves it unrecorded, and it is a person's to remove).
    fn save(&self, lock: &str) -> std::io::Result<()> {
        super::failpoint(&format!("switch-owner:{lock}"))?;
        let temporary = self.git_dir.join(format!("{OWNER}.{}.new", std::process::id()));
        crate::written::write(&temporary, self.owner.text())
            .and_then(|()| std::fs::rename(&temporary, &self.path))
            .inspect_err(|_| {
                let _ = std::fs::remove_file(&temporary);
            })
    }

    /// `HEAD.lock` was just made by this switch: the nonce goes into it and its identity into the owner file.
    pub(crate) fn locked_head(&mut self, lock: &Path) -> Result<()> {
        let wrote = std::fs::OpenOptions::new().write(true).open(lock).and_then(|file| {
            crate::written::finish(file, format!("sgd-nonce {}\n", self.owner.nonce).as_bytes(), lock)
        });
        if let Err(error) = wrote {
            return Err(crate::errors::git_error(format!("fatal: cannot write HEAD.lock: {error}"), 128));
        }
        self.owner.head_lock = file_identity(lock);
        self.save(HEAD_LOCK)
            .map_err(|error| crate::errors::git_error(format!("fatal: cannot write {OWNER}: {error}"), 128))
    }

    /// `index.lock` was just made by this switch: its identity goes into the owner file.
    pub(crate) fn locked_index(&mut self, lock: &Path) -> Result<()> {
        self.owner.index_lock = file_identity(lock);
        self.save(INDEX_LOCK)
            .map_err(|error| crate::errors::git_error(format!("fatal: cannot write {OWNER}: {error}"), 128))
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
