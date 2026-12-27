//! Windows marks links and harmless things (a file of OneDrive, a deduplicated one) with one attribute; the tag beside it tells
//! them apart. The tags here belong to nobody, and setting them needs no right. No program answers for such a tag, so what has
//! one can be looked at, renamed and deleted, but not opened: a file of OneDrive can be read, this one can't.

#![allow(dead_code)]

use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;

pub const NOBODYS: u32 = 0x0777;
/// The bit that the tags of links and junctions have.
pub const LEADS_ELSEWHERE: u32 = 0x2000_0000;

/// Gives `at`, a file or an empty folder, the tag `tag`.
pub fn mark(at: &Path, tag: u32) {
    #[link(name = "kernel32")]
    unsafe extern "system" {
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
    }
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const BACKUP_SEMANTICS_AND_OPEN_REPARSE_POINT: u32 = 0x0200_0000 | 0x0020_0000;
    const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
    let marked = std::fs::OpenOptions::new()
        .access_mode(GENERIC_WRITE)
        .custom_flags(BACKUP_SEMANTICS_AND_OPEN_REPARSE_POINT)
        .open(at)
        .unwrap();
    // the tag, the length of the data, two unused bytes, the GUID that a tag not of Microsoft needs, the data
    let mut told = tag.to_le_bytes().to_vec();
    told.extend(4u16.to_le_bytes());
    told.extend([0; 2]);
    told.extend(*b"a tag of a test.");
    told.extend(*b"test");
    let mut returned = 0u32;
    // SAFETY: the handle is open, the buffer is as long as the size given, and nothing is written back.
    let done = unsafe {
        DeviceIoControl(
            marked.as_raw_handle() as isize,
            FSCTL_SET_REPARSE_POINT,
            told.as_ptr().cast(),
            told.len() as u32,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    assert_ne!(done, 0, "{}", std::io::Error::last_os_error());
}
