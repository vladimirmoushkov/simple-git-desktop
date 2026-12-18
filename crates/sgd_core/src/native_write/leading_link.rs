//! Git's `has_symlink_leading_path`: whether one of the folders above a path is a symbolic link.
//!
//! `git add -- d/x` stops with "pathspec 'd/x' is beyond a symbolic link" when `d` is a link (even when `d` itself is
//! named too), and `git diff` does not read `d/x` through it. A **junction** is a folder to Git for Windows, so it does
//! not count here either; neither does any other kind of reparse point.

use std::path::Path;

/// The first of the folders above `relative` (a path with `/` separators, from the top of `workdir`) that is a symbolic
/// link, as it is spelled in `relative` (`d` for `d/x`). None when every folder above exists as a real folder, or the
/// walk reaches something that does not exist or is not a folder (Git stops there too).
pub fn leading_link(workdir: &Path, relative: &str) -> Option<String> {
    for (at, _) in relative.match_indices('/') {
        let folder = &relative[..at];
        let full = workdir.join(folder);
        let Ok(meta) = std::fs::symlink_metadata(&full) else { return None };
        if meta.file_type().is_symlink() {
            if is_symbolic_link(&full) {
                return Some(folder.to_string());
            }
            // a junction or another reparse point: a folder, as Git for Windows sees it
            continue;
        }
        if !meta.is_dir() {
            return None;
        }
    }
    None
}

/// Whether `meta` (from `symlink_metadata` of `full`) describes a folder as Git for Windows sees it: a real folder, or a
/// junction (`std` calls a junction a link; Git does not: it lists and stages the files inside).
pub fn is_folder(full: &Path, meta: &std::fs::Metadata) -> bool {
    meta.is_dir() || (meta.file_type().is_symlink() && !is_symbolic_link(full) && full.is_dir())
}

/// Whether a path that `std` calls a link is a symbolic link (on Windows `std` also says so of a junction).
#[cfg(not(windows))]
fn is_symbolic_link(_: &Path) -> bool {
    true
}

#[cfg(windows)]
fn is_symbolic_link(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            security: *mut core::ffi::c_void,
            disposition: u32,
            flags: u32,
            template: isize,
        ) -> isize;
        fn DeviceIoControl(
            handle: isize,
            code: u32,
            input: *const core::ffi::c_void,
            input_size: u32,
            output: *mut core::ffi::c_void,
            output_size: u32,
            returned: *mut u32,
            overlapped: *mut core::ffi::c_void,
        ) -> i32;
        fn CloseHandle(handle: *mut core::ffi::c_void) -> i32;
    }
    const FILE_SHARE_ALL: u32 = 0x7;
    const OPEN_EXISTING: u32 = 3;
    const BACKUP_SEMANTICS_AND_OPEN_REPARSE_POINT: u32 = 0x0200_0000 | 0x0020_0000;
    const FSCTL_GET_REPARSE_POINT: u32 = 0x0009_00A8;
    const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    // SAFETY: plain kernel32 calls: the name is NUL-terminated and outlives the call, the buffer is as long as the size
    // given, and the handle is closed before returning.
    unsafe {
        let handle = CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_ALL,
            std::ptr::null_mut(),
            OPEN_EXISTING,
            BACKUP_SEMANTICS_AND_OPEN_REPARSE_POINT,
            0,
        );
        if handle == -1 {
            // not readable: counted as a link, which makes the caller refuse rather than stage through it
            return true;
        }
        let mut buffer = vec![0u8; 16 * 1024];
        let mut returned = 0u32;
        let read = DeviceIoControl(
            handle,
            FSCTL_GET_REPARSE_POINT,
            std::ptr::null(),
            0,
            buffer.as_mut_ptr().cast(),
            buffer.len() as u32,
            &mut returned,
            std::ptr::null_mut(),
        );
        CloseHandle(handle as *mut core::ffi::c_void);
        if read == 0 || returned < 4 {
            return true;
        }
        u32::from_le_bytes([buffer[0], buffer[1], buffer[2], buffer[3]]) == IO_REPARSE_TAG_SYMLINK
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("sgd-leading-link-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn plain_folders_and_missing_paths_have_no_link() {
        let root = folder("plain");
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::write(root.join("a/b/f"), "x").unwrap();
        assert_eq!(leading_link(&root, "a/b/f"), None);
        assert_eq!(leading_link(&root, "a/b/missing/f"), None);
        assert_eq!(leading_link(&root, "a/b/f/inside"), None, "a file is not a link");
        assert_eq!(leading_link(&root, "top"), None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_symbolic_link_above_a_path_is_found() {
        let root = folder("link");
        std::fs::create_dir_all(root.join("real/inner")).unwrap();
        std::os::unix::fs::symlink("real", root.join("d")).unwrap();
        assert_eq!(leading_link(&root, "d/x").as_deref(), Some("d"));
        assert_eq!(leading_link(&root, "d/inner/x").as_deref(), Some("d"));
        assert_eq!(leading_link(&root, "real/inner/x"), None);
        assert_eq!(leading_link(&root, "d"), None, "the link itself is not above itself");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A junction is a folder to Git for Windows.
    #[cfg(windows)]
    #[test]
    fn a_junction_is_a_folder() {
        let root = folder("junction");
        std::fs::create_dir_all(root.join("real")).unwrap();
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(root.join("d"))
            .arg(root.join("real"))
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if made {
            assert_eq!(leading_link(&root, "d/x"), None);
        }
        // a real symbolic link needs a privilege most accounts here do not have
        if std::os::windows::fs::symlink_dir(root.join("real"), root.join("s")).is_ok() {
            assert_eq!(leading_link(&root, "s/x").as_deref(), Some("s"));
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
