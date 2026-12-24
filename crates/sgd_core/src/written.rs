//! The end of a written file. On a network disk (NFS, SMB) `write` only fills the system's memory, and the server's "no
//! space", "quota exceeded" or an input/output error can come first from closing the file. `File` closes when it is dropped
//! and tells nobody, and `std::fs::write` does the same: the file is cut off and the operation reports success.
//!
//! So whatever this engine writes is closed here, and an error at closing is one at writing. (After a `sync_all` that
//! succeeded nothing is left to fail.) `tests/written_files_lint.rs` finds the places that do not.
//!
//! Stricter than Git, which does not notice such an error for the files of a checkout (seen with a `close` that fails:
//! `git checkout` ends with 0). `tests/close_errors.rs` shows what the engine does.

use std::fs::File;
use std::io::{Error, Result, Write};
use std::path::Path;

/// Closes `file`, which was written. `path` is for the tests only, which make it fail by name.
pub(crate) fn close(file: File, path: &Path) -> Result<()> {
    let closed = close_now(file);
    if crate::native_write::failpoint_armed() {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if crate::native_write::failpoint(&format!("close:{name}")).is_err() {
            return Err(Error::from_raw_os_error(if cfg!(windows) { 112 } else { 28 }));
        }
    }
    closed
}

/// Writes `bytes` to the new or emptied `file` and closes it.
pub(crate) fn finish(mut file: File, bytes: &[u8], path: &Path) -> Result<()> {
    file.write_all(bytes)?;
    close(file, path)
}

/// `std::fs::write`, with the error of closing.
pub(crate) fn write(path: impl AsRef<Path>, bytes: impl AsRef<[u8]>) -> Result<()> {
    finish(File::create(path.as_ref())?, bytes.as_ref(), path.as_ref())
}

#[cfg(unix)]
fn close_now(file: File) -> Result<()> {
    use std::os::fd::IntoRawFd;
    unsafe extern "C" {
        fn close(fd: std::ffi::c_int) -> std::ffi::c_int;
    }
    // SAFETY: the descriptor is this file's own, and nobody has it after `into_raw_fd`.
    if unsafe { close(file.into_raw_fd()) } == 0 {
        return Ok(());
    }
    let error = Error::last_os_error();
    // (an interrupted close has closed it; a second one could close somebody else's)
    if error.kind() == std::io::ErrorKind::Interrupted { Ok(()) } else { Err(error) }
}

#[cfg(windows)]
fn close_now(file: File) -> Result<()> {
    use std::os::windows::io::IntoRawHandle;
    // SAFETY: the handle is this file's own, and nobody has it after `into_raw_handle`.
    if unsafe { windows_sys::Win32::Foundation::CloseHandle(file.into_raw_handle()) } == 0 {
        return Err(Error::last_os_error());
    }
    Ok(())
}
