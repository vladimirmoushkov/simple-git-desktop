//! The free space of a disk, for an early refusal. A disk that does not say (some network and virtual ones) is
//! [`None`]: the move goes on, and a write that finds the disk full is an error of its own.

use std::path::Path;

/// The bytes a person can still write below `folder`, or below the nearest folder above it that exists.
pub(crate) fn free(folder: &Path) -> Option<u64> {
    free_at(folder.ancestors().find(|folder| folder.is_dir())?)
}

/// The room that writing files needs, each given as (what comes, what it replaces), when `at_a_time` are written at once and
/// `freed` is free before the first. An old file goes when the new one is whole, so for a while there are both.
pub(crate) fn needed(files: &[(u64, u64)], freed: u64, at_a_time: usize) -> u64 {
    let sum = |sizes: &mut dyn Iterator<Item = u64>| sizes.fold(0u64, |sum, size| sum.saturating_add(size));
    let grown = sum(&mut files.iter().map(|(new, old)| new.saturating_sub(*old)));
    let mut both: Vec<u64> = files.iter().map(|(new, old)| *new.min(old)).collect();
    both.sort_unstable_by(|one, other| other.cmp(one));
    grown.saturating_add(sum(&mut both.into_iter().take(at_a_time))).saturating_sub(freed)
}

/// The same disk (device), where the system tells; two folders that cannot be told apart count as one disk, so that
/// what both need is added up.
pub(crate) fn same_disk(one: &Path, other: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let device = |path: &Path| {
            path.ancestors()
                .find(|folder| folder.is_dir())
                .and_then(|folder| std::fs::metadata(folder).ok())
                .map(|m| m.dev())
        };
        device(one) == device(other)
    }
    #[cfg(not(unix))]
    {
        let prefix = |path: &Path| path.components().next().map(|part| part.as_os_str().to_ascii_lowercase());
        prefix(one) == prefix(other)
    }
}

#[cfg(unix)]
fn free_at(folder: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(folder.as_os_str().as_bytes()).ok()?;
    let mut found = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: a NUL-terminated path, and room for the answer, which is read only after success.
    let found = unsafe {
        if libc::statvfs(name.as_ptr(), found.as_mut_ptr()) != 0 {
            return None;
        }
        found.assume_init()
    };
    // (macOS counts blocks in 32 bits)
    #[allow(clippy::unnecessary_cast)]
    let (total, available, size) = (found.f_blocks as u64, found.f_bavail as u64, found.f_frsize as u64);
    (total != 0).then(|| available.saturating_mul(size))
}

#[cfg(windows)]
fn free_at(folder: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let name: Vec<u16> = folder.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let (mut available, mut total) = (0u64, 0u64);
    // SAFETY: a NUL-terminated path and two out values; the third may be null.
    let done = unsafe { GetDiskFreeSpaceExW(name.as_ptr(), &mut available, &mut total, std::ptr::null_mut()) };
    (done != 0 && total != 0).then_some(available)
}

#[cfg(test)]
mod tests {
    use super::needed;

    #[test]
    fn an_old_file_is_there_until_the_new_one_is_whole() {
        assert_eq!(needed(&[], 0, 8), 0);
        assert_eq!(needed(&[(100, 0)], 0, 8), 100);
        assert_eq!(needed(&[(100, 100)], 0, 8), 100, "as large as the old one, and beside it");
        assert_eq!(needed(&[(100, 30)], 0, 8), 100);
        assert_eq!(needed(&[(30, 100)], 0, 8), 30);
        assert_eq!(needed(&[(100, 100), (50, 50), (20, 20)], 0, 1), 100, "one after the other");
        assert_eq!(needed(&[(100, 100), (50, 50), (20, 20)], 0, 2), 150);
        assert_eq!(needed(&[(100, 100)], 60, 8), 40);
        assert_eq!(needed(&[(100, 0)], 500, 8), 0);
        assert_eq!(needed(&[(u64::MAX, 0), (u64::MAX, 0)], 0, 8), u64::MAX);
    }
}
