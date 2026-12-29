//! Reading a file of the checkout that has to be a plain one. To open a named pipe waits for whoever writes to it, for ever when
//! nobody does, and a look at the name before that does not help when the pipe comes in between. So the file is opened without
//! waiting, and what was opened is looked at.

use std::fs::File;
use std::io::{Error, ErrorKind, Read, Result};
use std::path::{Path, PathBuf};

/// A file up to this size is held in memory to be hashed.
pub(crate) const HELD: u64 = 8 * 1024 * 1024;

const OTHER_KIND: &str = "it is not a file";

/// Opens the plain file at `path` (the one a link leads to). See [`is_other_kind`] for the rest.
pub(crate) fn open(path: &Path) -> Result<File> {
    open_with_length(path).map(|(file, _)| file)
}

/// [`open`], with the length the file has now.
pub(crate) fn open_with_length(path: &Path) -> Result<(File, u64)> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NONBLOCK, which means nothing for a plain file, and O_NOCTTY: a terminal does not become this program's
        let flags = if cfg!(target_os = "linux") { 0o4000 | 0o400 } else { 0x4 | 0x2_0000 };
        options.custom_flags(flags);
    }
    if crate::native_write::failpoint_armed()
        && let Some(name) = path.file_name().and_then(std::ffi::OsStr::to_str)
    {
        // (a test puts something else there, after the caller's look at the name)
        crate::native_write::failpoint(&format!("open:{name}"))?;
    }
    let opened = options.open(path);
    // (a socket cannot be opened at all, and Windows does not open a folder)
    let kind = match &opened {
        Ok(file) => file.metadata()?,
        Err(_) => match std::fs::metadata(path) {
            Ok(kind) => kind,
            Err(_) => return opened.map(|file| (file, 0)),
        },
    };
    if kind.is_file() {
        opened.map(|file| (file, kind.len()))
    } else {
        Err(Error::new(ErrorKind::InvalidInput, OTHER_KIND))
    }
}

/// Whether [`open`] found a folder, a pipe, a socket or a device.
pub(crate) fn is_other_kind(error: &Error) -> bool {
    error.kind() == ErrorKind::InvalidInput && error.get_ref().is_some_and(|inner| inner.to_string() == OTHER_KIND)
}

/// `std::fs::read` of a plain file.
pub(crate) fn read(path: &Path) -> Result<Vec<u8>> {
    let file = open(path)?;
    let length = file.metadata()?.len();
    content(file, length)
}

pub(crate) fn content(mut file: File, length: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(length as usize);
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// A name for the open `file` itself where the system has one, else its `path`.
pub(crate) fn name_of_open(file: &File, path: &Path) -> PathBuf {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let name = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
        if name.exists() {
            return name;
        }
    }
    let _ = file;
    path.to_path_buf()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_pipe_is_not_waited_for_and_a_large_file_is_hashed_by_its_handle() {
        let folder = std::env::temp_dir().join(format!("sgd-plain-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        assert!(std::process::Command::new("mkfifo").arg(folder.join("pipe")).status().unwrap().success());
        let socket = std::os::unix::net::UnixListener::bind(folder.join("s")).unwrap();
        std::os::unix::fs::symlink("pipe", folder.join("link")).unwrap();
        for name in ["pipe", "s", "link", "."] {
            assert!(is_other_kind(&open(&folder.join(name)).unwrap_err()), "{name}");
        }
        assert!(is_other_kind(&open(Path::new("/dev/null")).unwrap_err()));
        assert_eq!(open(&folder.join("none")).unwrap_err().kind(), ErrorKind::NotFound);
        let ids = crate::object_id::Format::Sha1;
        assert!(ids.hash_file(git2::ObjectType::Blob, &folder.join("pipe")).is_err());
        for length in [0, 10, HELD as usize, HELD as usize + 1] {
            let bytes = vec![b'x'; length];
            std::fs::write(folder.join("file"), &bytes).unwrap();
            assert_eq!(read(&folder.join("file")).unwrap(), bytes);
            let id = ids.hash(git2::ObjectType::Blob, &bytes).unwrap();
            assert_eq!(ids.hash_file(git2::ObjectType::Blob, &folder.join("file")).unwrap(), id, "{length}");
        }
        drop(socket);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
