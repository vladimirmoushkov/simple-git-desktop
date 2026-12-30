//! Git's own speed-ups for large working trees, which an earlier version or the user's Git may have left on in a
//! repository's configuration: the file monitor (`core.fsmonitor=true`) and the untracked cache
//! (`core.untrackedCache=true`). The engine uses neither; here they are found and turned off. And whether a checkout is on
//! a network drive, where the app's own watcher cannot see every change.

use crate::Git;
use crate::cancel::Cancel;
use crate::model::*;
use crate::write_guard::WriteKind;
use anyhow::Result;
use std::path::Path;

/// The holder name of speed-up writes (`Git::writes_waiting_behind`). C#: `SpeedUpWrite`.
pub const SPEED_UP_WRITE: &str = "speed-up";

impl Git {
    /// Under the built-in engine: whether the checkout is on a network drive (the watcher cannot serve it), and Git's
    /// own speed-ups in the repository's configuration file (`git config --local`; a file monitor hook is not Git's
    /// own and is not counted). A read of one file; nothing runs in the working tree.
    pub fn read_native_refresh(&self, checkout: &RepositoryLocation) -> Result<NativeRefreshState> {
        let network_drive = checkout.worktree_path.as_deref().is_some_and(is_network_path);
        let path = checkout.common_directory.join("config");
        // Git's boolean reading (a key without a value is true); a hook path is not a boolean
        let on = |config: &git2::Config, key: &str| config.get_bool(key).unwrap_or(false);
        let (git_file_monitor, git_untracked_cache) = match path.exists() {
            true => {
                let config = git2::Config::open(&path).map_err(|e| crate::native_write::fatal(&e))?;
                (on(&config, "core.fsmonitor"), on(&config, "core.untrackedCache"))
            }
            false => (false, false),
        };
        Ok(NativeRefreshState { network_drive, git_file_monitor, git_untracked_cache })
    }

    /// Repository settings' "Turn off" under the built-in engine: removes `core.fsmonitor` and `core.untrackedCache`
    /// from the repository's configuration file where they are on, as `git config --local --unset-all` does for each
    /// (the file is edited as text under `config.lock`, so it comes out as Git leaves it: a section left empty goes,
    /// every other byte stays), under the repository's write lock. A file monitor hook is left. The index's caches are
    /// not rewritten here: the engine's next index write leaves them out, and Git, with the keys gone, builds none
    /// again.
    pub fn turn_off_git_speed_ups(&self, checkout: &RepositoryLocation, cancel: &Cancel) -> Result<()> {
        use crate::native_write::config_text::{edit_config, unset_all};
        const OPERATION: &str = "turn off Git's speed-ups";
        self.in_write_lock(checkout, WriteKind::TurnOffGitSpeedUps, cancel, Some(SPEED_UP_WRITE), || {
            cancel.check()?;
            // (settings that Git stops at stop this write too, which would open no repository)
            git2::Repository::open(&checkout.git_directory).map_err(|error| crate::native_write::fatal(&error))?;
            let state = self.read_native_refresh(checkout)?;
            let is_on =
                [("core.fsmonitor", state.git_file_monitor), ("core.untrackedcache", state.git_untracked_cache)];
            let keys: Vec<&str> = is_on.into_iter().filter(|(_, on)| *on).map(|(key, _)| key).collect();
            if keys.is_empty() {
                return Ok(());
            }
            // (both in one write: an error is one with nothing changed)
            let mut refused = None;
            edit_config(&checkout.common_directory, OPERATION, |text| {
                let mut edited = None;
                for key in keys {
                    match unset_all(edited.as_deref().unwrap_or(text), key) {
                        Ok(without) => edited = without.or(edited),
                        Err(reason) => {
                            refused = Some(reason);
                            return None;
                        }
                    }
                }
                edited
            })?;
            if let Some(reason) = refused {
                return Err(crate::errors::unsupported_error(OPERATION, format!("{reason}; nothing was changed")));
            }
            Ok(())
        })
    }
}

/// Network drives and shares: UNC paths, mapped network drives, and network mounts on macOS and Linux.
/// C#: `NetworkPaths.IsNetwork`.
pub(crate) fn is_network_path(path: &Path) -> bool {
    let Ok(full) = std::path::absolute(path) else { return false };
    let text = full.to_string_lossy().into_owned();
    if cfg!(windows) {
        if text.starts_with(r"\\") || text.starts_with("//") {
            return !text.starts_with(r"\\?\") || text.to_ascii_uppercase().starts_with(r"\\?\UNC\");
        }
        return windows_root(&text).is_some_and(|root| drive_is_network(&root));
    }
    network_mount_of(&full)
}

/// The drive root of a path like `C:\dir` ("C:\").
fn windows_root(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':').then(|| format!("{}:\\", &text[..1]))
}

/// `GetDriveType` is `DRIVE_REMOTE` (4).
#[cfg(windows)]
fn drive_is_network(root: &str) -> bool {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDriveTypeW(root: *const u16) -> u32;
    }
    let wide: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: a NUL-terminated wide string that outlives the call.
    unsafe { GetDriveTypeW(wide.as_ptr()) == 4 }
}

#[cfg(not(windows))]
fn drive_is_network(_root: &str) -> bool {
    false
}

/// The mount that holds the path: the longest mount point it lies under, a network file system or not.
/// (C# compares the mount point as a text prefix; whole folders are compared here, so `/mnt/share2` is not inside
/// `/mnt/share`.)
#[cfg(not(windows))]
fn network_mount_of(full: &Path) -> bool {
    let table = if cfg!(target_os = "macos") {
        std::process::Command::new("/sbin/mount")
            .output()
            .ok()
            .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        std::fs::read_to_string("/proc/mounts").ok()
    };
    table.is_some_and(|table| {
        let mounts = if cfg!(target_os = "macos") { parse_mount_output(&table) } else { parse_proc_mounts(&table) };
        mount_is_network(&mounts, full)
    })
}

#[cfg(windows)]
fn network_mount_of(_full: &Path) -> bool {
    false
}

/// The file system types `DriveInfo` reports as network drives.
#[cfg(any(not(windows), test))]
const NETWORK_FILE_SYSTEMS: [&str; 14] = [
    "cifs",
    "smb",
    "smb2",
    "smb3",
    "smbfs",
    "nfs",
    "nfs4",
    "ncpfs",
    "afs",
    "afpfs",
    "coda",
    "ftpfs",
    "sshfs",
    "fuse.sshfs",
];

/// `(mount point, file system type)` of each mount, from `/proc/mounts` ("device mountpoint type options ...", spaces
/// in the mount point written as `\040`).
#[cfg(any(not(windows), test))]
fn parse_proc_mounts(table: &str) -> Vec<(std::path::PathBuf, String)> {
    table
        .lines()
        .filter_map(|line| {
            let mut fields = line.split(' ');
            let _device = fields.next()?;
            let point = fields.next()?.replace("\\040", " ");
            Some((std::path::PathBuf::from(point), fields.next()?.to_string()))
        })
        .collect()
}

/// `(mount point, file system type)` of each mount, from macOS' `mount` ("device on /point (type, option, ...)").
#[cfg(any(not(windows), test))]
fn parse_mount_output(table: &str) -> Vec<(std::path::PathBuf, String)> {
    table
        .lines()
        .filter_map(|line| {
            let (_, rest) = line.split_once(" on ")?;
            let open = rest.rfind(" (")?;
            let kind = rest[open + 2..].split([',', ')']).next()?.trim();
            Some((std::path::PathBuf::from(&rest[..open]), kind.to_string()))
        })
        .collect()
}

#[cfg(any(not(windows), test))]
fn mount_is_network(mounts: &[(std::path::PathBuf, String)], full: &Path) -> bool {
    mounts
        .iter()
        .filter(|(point, _)| full.starts_with(point))
        .max_by_key(|(point, _)| point.components().count())
        .is_some_and(|(_, kind)| NETWORK_FILE_SYSTEMS.contains(&kind.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_mounts_are_found_from_the_mount_tables() {
        let proc_table =
            "/dev/sda1 / ext4 rw 0 0\nserver:/export /mnt/share nfs4 rw 0 0\n//host/s /mnt/my\\040smb cifs rw 0 0\n";
        let mounts = parse_proc_mounts(proc_table);
        assert!(mount_is_network(&mounts, Path::new("/mnt/share/project")));
        assert!(mount_is_network(&mounts, Path::new("/mnt/my smb/x")));
        assert!(!mount_is_network(&mounts, Path::new("/mnt/share2/project")));
        assert!(!mount_is_network(&mounts, Path::new("/home/user")));
        let mac_table = "/dev/disk3s1s1 on / (apfs, sealed, local, read-only, journaled)\n//user@host/data on /Volumes/data (smbfs, nodev, nosuid, mounted by user)\n";
        let mounts = parse_mount_output(mac_table);
        assert!(mount_is_network(&mounts, Path::new("/Volumes/data/repo")));
        assert!(!mount_is_network(&mounts, Path::new("/Users/someone")));
    }
}
