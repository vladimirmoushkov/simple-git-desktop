//! A large file is written beside its place and moved there when it is whole. Until then the old file stays: a write that
//! fails or is killed takes nothing away, and what it leaves has a name of ours, which the next move sweeps
//! ([`super::worktree_writer::record_temps`]).

use std::io::{ErrorKind, Result};
use std::path::Path;

/// Moves the file `from` to `to`, in the same folder, unless something is there ([`ErrorKind::AlreadyExists`]). On a disk
/// that cannot promise that, the name is looked at right before.
pub(super) fn move_to_free_name(from: &Path, to: &Path) -> Result<()> {
    match rename_new(from, to) {
        Some(answer) => answer,
        None if std::fs::symlink_metadata(to).is_ok() => Err(ErrorKind::AlreadyExists.into()),
        None => std::fs::rename(from, to),
    }
}

/// None: the system or the disk does not know such a rename.
#[cfg(any(all(target_os = "linux", target_env = "gnu"), target_os = "macos"))]
fn rename_new(from: &Path, to: &Path) -> Option<Result<()>> {
    use std::os::unix::ffi::OsStrExt;
    let name = |path: &Path| std::ffi::CString::new(path.as_os_str().as_bytes()).ok();
    let (from, to) = (name(from)?, name(to)?);
    // SAFETY: two NUL-terminated paths that outlive the call.
    #[cfg(target_os = "linux")]
    let answer =
        unsafe { libc::renameat2(libc::AT_FDCWD, from.as_ptr(), libc::AT_FDCWD, to.as_ptr(), libc::RENAME_NOREPLACE) };
    // SAFETY: as above.
    #[cfg(target_os = "macos")]
    let answer = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    if answer == 0 {
        return Some(Ok(()));
    }
    let error = std::io::Error::last_os_error();
    let unknown = [libc::EINVAL, libc::ENOSYS, libc::ENOTSUP];
    if error.raw_os_error().is_some_and(|code| unknown.contains(&code)) { None } else { Some(Err(error)) }
}

#[cfg(windows)]
fn rename_new(from: &Path, to: &Path) -> Option<Result<()>> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    // a path this long needs another spelling, which `std::fs::rename` knows
    const PATH_NOT_FOUND: i32 = 3;
    const NAME_TOO_LONG: i32 = 206;
    // an antivirus scan holds the new file, or the old one is still going
    const HELD: [i32; 4] = [5, 32, 33, 303];
    let name = |path: &Path| path.as_os_str().encode_wide().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (wide_from, wide_to) = (name(from), name(to));
    let started = std::time::Instant::now();
    loop {
        // SAFETY: two NUL-terminated paths that outlive the call. Without a flag nothing is replaced.
        if unsafe { MoveFileExW(wide_from.as_ptr(), wide_to.as_ptr(), 0) } != 0 {
            return Some(Ok(()));
        }
        let error = std::io::Error::last_os_error();
        match error.raw_os_error() {
            Some(PATH_NOT_FOUND | NAME_TOO_LONG) => return None,
            Some(code) if HELD.contains(&code) && started.elapsed() < std::time::Duration::from_millis(300) => {
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            _ => return Some(Err(error)),
        }
    }
}

#[cfg(not(any(all(target_os = "linux", target_env = "gnu"), target_os = "macos", windows)))]
fn rename_new(_: &Path, _: &Path) -> Option<Result<()>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_that_is_taken_is_not_replaced() {
        let folder = std::env::temp_dir().join(format!("sgd-large-file-move-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let (from, to) = (folder.join("from"), folder.join("to"));
        std::fs::write(&from, "new").unwrap();
        std::fs::write(&to, "somebody's").unwrap();
        assert_eq!(move_to_free_name(&from, &to).unwrap_err().kind(), ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "somebody's");
        std::fs::remove_file(&to).unwrap();
        move_to_free_name(&from, &to).unwrap();
        assert_eq!((std::fs::read_to_string(&to).unwrap().as_str(), from.exists()), ("new", false));
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
