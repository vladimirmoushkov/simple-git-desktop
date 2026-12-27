//! What is a link on the disk: the one place that says it (`tests/one_link_lint.rs` keeps it that way).
//!
//! Windows gives one attribute (0x400, "reparse point") to everything that a driver answers for: symbolic links and junctions, but
//! also files and folders of OneDrive, deduplicated files and others that lead nowhere. The tag beside the attribute tells them
//! apart: one of its bits says that the name stands for another place. The standard library asks for that bit, in the metadata of a
//! path, of an entry of a listing and of an open handle, and its `is_dir` and `is_file` are false for a link. So a folder of
//! OneDrive is a folder like any other here: it is walked, counted and named before it is deleted, as Git does.

use std::fs::Metadata;
use std::path::Path;

/// Whether what `meta` describes leads somewhere else: a symbolic link or a junction. `meta` is that of the name itself
/// (`symlink_metadata`, an entry of a listing, or a handle that was opened without following).
pub(crate) fn is_link(meta: &Metadata) -> bool {
    meta.file_type().is_symlink()
}

/// The same for what is at `path`; what cannot be looked at is none.
pub(crate) fn is_link_at(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|meta| is_link(&meta))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_TAG_INFO, FileAttributeTagInfo, GetFileInformationByHandleEx,
    };

    /// The attributes and the tag that Windows gives for the name itself.
    fn tag_of(path: &Path) -> std::io::Result<(u32, u32)> {
        let file = std::fs::OpenOptions::new()
            .access_mode(0x80) // FILE_READ_ATTRIBUTES
            .share_mode(7)
            .custom_flags(0x0200_0000 | 0x0020_0000) // a folder too; not followed
            .open(path)?;
        let mut info = FILE_ATTRIBUTE_TAG_INFO { FileAttributes: 0, ReparseTag: 0 };
        let size = std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32;
        // SAFETY: an open handle; `info` is the structure of this class, of the size given.
        let done = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle().cast(),
                FileAttributeTagInfo,
                (&raw mut info).cast(),
                size,
            )
        };
        if done == 0 { Err(std::io::Error::last_os_error()) } else { Ok((info.FileAttributes, info.ReparseTag)) }
    }

    /// For a folder of a real OneDrive, a server or a deduplicated disk: SIMPLE_GIT_DESKTOP_LOOK_AT names it. Says what Windows
    /// tells of it and of the first names in it, and what [`is_link`] makes of that. No file is opened for its content, and
    /// nothing is written.
    #[test]
    #[ignore = "needs a folder of the person who runs it"]
    fn what_this_folder_is() {
        const NAMES: usize = 40;
        let folder = std::env::var_os("SIMPLE_GIT_DESKTOP_LOOK_AT").expect("SIMPLE_GIT_DESKTOP_LOOK_AT names a folder");
        let folder = std::path::PathBuf::from(folder);
        let mut names: Vec<_> = std::fs::read_dir(&folder).unwrap().map(|entry| entry.unwrap().path()).collect();
        names.sort();
        names.truncate(NAMES);
        for path in std::iter::once(folder).chain(names) {
            let tag = match tag_of(&path) {
                Ok((attributes, tag)) => format!("attributes {attributes:#010x} tag {tag:#010x}"),
                Err(error) => format!("not told by a handle: {error}"),
            };
            let said = match path.symlink_metadata() {
                Ok(meta) => format!(
                    "attributes {:#010x} {}{}",
                    meta.file_attributes(),
                    if meta.is_dir() { "folder" } else { "no folder" },
                    if is_link(&meta) { ", a link" } else { "" }
                ),
                Err(error) => format!("not told: {error}"),
            };
            println!("{path:?}\n    handle: {tag}\n    engine: {said}");
        }
    }
}
