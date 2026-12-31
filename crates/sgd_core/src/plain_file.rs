//! Reading a file of the checkout that has to be a plain one. To open a named pipe waits for whoever writes to it, for ever when
//! nobody does, and a look at the name before that does not help when the pipe comes in between. So the file is opened without
//! waiting, and what was opened is looked at.

use std::fs::{File, Metadata};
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
    is_opened(path)?;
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

/// (A test puts something else there, after the caller's look at the name.)
fn is_opened(path: &Path) -> Result<()> {
    if crate::native_write::failpoint_armed()
        && let Some(name) = path.file_name().and_then(std::ffi::OsStr::to_str)
    {
        crate::native_write::failpoint(&format!("open:{name}"))?;
    }
    Ok(())
}

/// What is in the plain file that has the name `path` itself, and what the file was like just before it was read: one look for
/// both. None for anything else, a link too, for a file of more than `most` bytes, and on Windows for a file whose content is not
/// just in it ([`ELSEWHERE`]): that is read by its name.
pub(crate) fn read_itself(path: &Path, most: u64) -> Result<Option<(Vec<u8>, Metadata)>> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK | libc::O_NOCTTY | libc::O_NOFOLLOW);
    // (FILE_FLAG_OPEN_REPARSE_POINT)
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(&mut options, 0x0020_0000);
    is_opened(path)?;
    let file = options.open(path)?;
    let meta = file.metadata()?;
    #[cfg(windows)]
    if std::os::windows::fs::MetadataExt::file_attributes(&meta) & ELSEWHERE != 0 {
        return Ok(None);
    }
    if !meta.is_file() || meta.len() > most {
        return Ok(None);
    }
    Ok(Some((content(file, meta.len())?, meta)))
}

/// The attributes of a file whose content another program or the system brings when it is read by its name, as one of a cloud
/// folder: a reparse point, OFFLINE, RECALL_ON_OPEN, RECALL_ON_DATA_ACCESS. Opened as a reparse point it could be read without
/// that.
#[cfg(windows)]
const ELSEWHERE: u32 = 0x400 | 0x1000 | 0x4_0000 | 0x40_0000;

/// Whether [`open`] found a folder, a pipe, a socket or a device.
pub(crate) fn is_other_kind(error: &Error) -> bool {
    error.kind() == ErrorKind::InvalidInput && error.get_ref().is_some_and(|inner| inner.to_string() == OTHER_KIND)
}

/// `std::fs::read` of a plain file.
pub(crate) fn read(path: &Path) -> Result<Vec<u8>> {
    let (file, length) = open_with_length(path)?;
    if !crate::native_write::marks::tries("read-once") {
        let length = file.metadata()?.len();
        return content_as_before(file, length);
    }
    content(file, length)
}

/// (Probe.) As it is without the other way.
fn content_as_before(mut file: File, length: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(length as usize);
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// What is in `file` from its start. It had `length` bytes a moment ago, and can have more or fewer now.
///
/// (`read_to_end` of a file asks the system for its length and its place first. That is known here, and a status or an abort reads
/// thousands of small files.)
pub(crate) fn content(mut file: File, length: u64) -> Result<Vec<u8>> {
    // (one byte more, so that a file which has grown fills it)
    let mut bytes = vec![0; length as usize + 1];
    let mut held = 0;
    while held < bytes.len() {
        match file.read(&mut bytes[held..]) {
            Ok(0) => {
                bytes.truncate(held);
                return Ok(bytes);
            }
            Ok(read) => held += read,
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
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

    /// Only a plain file of that length is read, and nobody waits for a pipe. The look says what the name says.
    #[test]
    fn a_plain_file_itself_is_read_with_its_look() {
        let folder = std::env::temp_dir().join(format!("sgd-plain-itself-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let at = |name: &str| folder.join(name);
        assert!(std::process::Command::new("mkfifo").arg(at("pipe")).status().unwrap().success());
        std::fs::write(at("file"), "text\n").unwrap();
        std::os::unix::fs::symlink("file", at("link")).unwrap();
        let (bytes, meta) = read_itself(&at("file"), 5).unwrap().unwrap();
        let named = std::fs::symlink_metadata(at("file")).unwrap();
        let stat = |meta: &Metadata| {
            use std::os::unix::fs::MetadataExt;
            (meta.size(), meta.mtime_nsec(), meta.ctime_nsec(), meta.ino(), meta.mode())
        };
        assert!(bytes == b"text\n" && stat(&meta) == stat(&named));
        assert!(read_itself(&at("file"), 4).unwrap().is_none(), "too long");
        for name in ["pipe", ".", "link", "none"] {
            assert!(!matches!(read_itself(&at(name), 5), Ok(Some(_))), "{name}");
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// A file that has more or fewer bytes than were seen a moment ago is read as it is now.
    #[test]
    fn a_file_is_read_whole_whatever_length_it_had() {
        let file = std::env::temp_dir().join(format!("sgd-plain-whole-{}", std::process::id()));
        for now in [0, 1, 2, 31, 32, 33, 4096, 70_000] {
            let bytes: Vec<u8> = (0..now).map(|at: usize| (at % 251) as u8 + 1).collect();
            std::fs::write(&file, &bytes).unwrap();
            assert_eq!(read(&file).unwrap(), bytes, "{now}");
            for before in [0, 1, now.saturating_sub(1), now, now + 1, 2 * now + 100] {
                let read = content(File::open(&file).unwrap(), before as u64).unwrap();
                assert!(read == bytes, "{now} bytes, {before} before: {} read", read.len());
            }
        }
        std::fs::remove_file(&file).unwrap();
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::process::Command;

    /// The room that a file takes on the disk.
    fn room(path: &Path) -> u64 {
        use std::os::windows::ffi::OsStrExt;
        let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut high = 0;
        // SAFETY: a text that ends with a zero, and a place for the upper half of the answer.
        let low = unsafe { windows_sys::Win32::Storage::FileSystem::GetCompressedFileSizeW(name.as_ptr(), &mut high) };
        u64::from(high) << 32 | u64::from(low)
    }

    /// Where the system keeps a content packed, or a program says that it is elsewhere, the file is read as by its name or not at
    /// all: never as zeros, or half of it. What was shown is printed, as not every disk can pack.
    #[test]
    fn a_plain_file_itself_is_read_as_by_its_name_or_not_at_all() {
        let folder = std::env::temp_dir().join(format!("sgd-plain-itself-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let text: Vec<u8> = (0..60_000).flat_map(|line| format!("line {line} of a text\n").into_bytes()).collect();
        let length = text.len() as u64;
        let rows: [(&str, Option<(&str, &[&str])>); 5] = [
            ("as it was written", None),
            ("packed by the file system", Some(("compact", &["/c"]))),
            ("packed as programs are", Some(("compact", &["/c", "/exe:xpress4k"]))),
            ("packed as programs are, more", Some(("compact", &["/c", "/exe:lzx"]))),
            ("said to be elsewhere", Some(("attrib", &["+O"]))),
        ];
        for (at, (what, change)) in rows.into_iter().enumerate() {
            let file = folder.join(format!("file-{at}"));
            std::fs::write(&file, &text).unwrap();
            let done = change.map(|(program, words)| Command::new(program).args(words).arg(&file).output().unwrap());
            let done = done.is_none_or(|done| done.status.success());
            let read = read_itself(&file, length).unwrap();
            let is_read = read.is_some();
            let (room, attributes) = (room(&file), std::fs::symlink_metadata(&file).unwrap());
            let attributes = std::os::windows::fs::MetadataExt::file_attributes(&attributes);
            println!(
                "EVIDENCE|{what}|done: {done}|{length} bytes in {room}|attributes {attributes:#x}|read: {is_read}"
            );
            assert!(std::fs::read(&file).unwrap() == text, "{what}: by its name");
            if let Some((bytes, meta)) = read {
                assert!(bytes == text, "{what}: {} bytes, or others", bytes.len());
                assert_eq!(meta.len(), length, "{what}");
            }
            assert!(is_read || at > 0, "a plain file is read");
            assert!(!is_read || at < 4 || !done, "{what}");
        }
        assert!(read_itself(&folder.join("file-0"), length - 1).unwrap().is_none(), "too long");
        assert!(!matches!(read_itself(&folder, length), Ok(Some(_))) && read_itself(&folder.join("none"), 5).is_err());
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
