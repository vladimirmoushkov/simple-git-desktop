//! macOS: the name of a lock that its owner has given up, and the system has not.
//!
//! When a file is renamed while somebody else tries to create a file under its old name, macOS (15.8.3, APFS) can keep the
//! old name: it leads to the renamed file, the folder does not list it, creating it says that it exists and removing it
//! that it does not. It is so for every process and stays. A lock becomes the file it was for by such a rename, so from
//! then on nobody can take that lock, Git neither ("Unable to create index.lock: File exists").
//!
//! What takes the name away is to give the file one more name and to remove that one. This is done only after a refusal,
//! only for a name that [`left_behind`] proves to be such a one, and the lock's own name is never removed, renamed or opened:
//! it leads to the file itself. The caller then tries once more; whoever holds a real lock still holds it.
//!
//! The second name is `<file>.sgd-spare.lock` beside the file, always the same. Git takes nothing that ends in `.lock` for
//! a reference, and a repository with such files works as before. Whoever removes it does what it was made for, so it needs no
//! owner: one that a killed process left goes with the next of its kind or with the next write of the index
//! (`index_txn::sweep`), and below `refs` it is told with the other locks that were left (`operations::lock_residue`).

use std::path::Path;

/// The end of the second name.
pub(crate) const SPARE: &str = ".sgd-spare.lock";

/// Device, inode and number of names.
#[cfg(any(target_os = "macos", all(test, unix)))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    file: (u64, u64),
    links: u64,
}

#[cfg(any(target_os = "macos", all(test, unix)))]
impl Entry {
    fn at(path: &Path) -> Option<Entry> {
        use std::os::unix::fs::MetadataExt;
        let data = std::fs::symlink_metadata(path).ok()?;
        Some(Entry { file: (data.dev(), data.ino()), links: data.nlink() })
    }
}

/// Whether the lock's name is one that the system kept: it leads to the file that the lock is for, which has no name that
/// would explain it (`spare`: the second name, when a killed process left it), and the folder does not list it.
#[cfg(any(target_os = "macos", all(test, unix)))]
fn left_behind(lock: Option<Entry>, file: Option<Entry>, spare: Option<Entry>, listed: impl FnOnce() -> bool) -> bool {
    let (Some(lock), Some(file)) = (lock, file) else { return false };
    let known = 1 + u64::from(spare.is_some_and(|spare| spare.file == file.file));
    lock == file && file.links == known && !listed()
}

/// Whether the folder lists `path`; also when it cannot be told. (With the letters' case ignored, as most disks do here.)
#[cfg(any(target_os = "macos", all(test, unix)))]
fn listed(path: &Path) -> bool {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else { return true };
    let folder = if folder.as_os_str().is_empty() { Path::new(".") } else { folder };
    let Ok(entries) = std::fs::read_dir(folder) else { return true };
    entries.into_iter().any(|entry| entry.map_or(true, |entry| entry.file_name().eq_ignore_ascii_case(name)))
}

/// Gives `file` the name `spare` and removes it again. The file keeps its content, its inode and its time of change; the time
/// of its entry (`ctime`) moves. False when the disk gives no second names.
#[cfg(any(target_os = "macos", all(test, unix)))]
fn name_and_unname(file: &Path, spare: &Path) -> bool {
    // (left by a killed process, or another one is at it: removing it is all it is there for)
    let mut done = std::fs::remove_file(spare).is_ok();
    if std::fs::hard_link(file, spare).is_ok() {
        done = true;
        let _ = std::fs::remove_file(spare);
    }
    done
}

/// Asked when `lock` was refused because it exists: true when nobody holds it and the name was given back, so that the
/// caller tries once more.
#[cfg(target_os = "macos")]
pub(crate) fn given_back(lock: &Path) -> bool {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    let Some(file) = lock.as_os_str().as_bytes().strip_suffix(b".lock") else { return false };
    let mut spare = file.to_vec();
    spare.extend_from_slice(SPARE.as_bytes());
    let (file, spare) = (Path::new(std::ffi::OsStr::from_bytes(file)), std::ffi::OsString::from_vec(spare));
    let spare = Path::new(&spare);
    left_behind(Entry::at(lock), Entry::at(file), Entry::at(spare), || listed(lock)) && name_and_unname(file, spare)
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn given_back(_lock: &Path) -> bool {
    false
}

/// Whether somebody holds the lock at `lock`, for a write that looks before it changes anything.
pub(crate) fn is_held(lock: &Path) -> bool {
    let there = || std::fs::symlink_metadata(lock).is_ok();
    there() && !(given_back(lock) && !there())
}

/// (Called by libgit2 on any thread when a lock was refused: 1 when it is to try once more.)
#[cfg(target_os = "macos")]
extern "C" fn refused(lock: *const std::ffi::c_char) -> std::ffi::c_int {
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: libgit2 gives a text that ends with a zero and lives for the call.
    let lock = Path::new(std::ffi::OsStr::from_bytes(unsafe { std::ffi::CStr::from_ptr(lock) }.to_bytes()));
    std::ffi::c_int::from(given_back(lock))
}

/// Called where the engine starts.
pub(crate) fn start() {
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn p_lock_refused_set(refused: extern "C" fn(*const std::ffi::c_char) -> std::ffi::c_int);
        }
        static ONCE: std::sync::Once = std::sync::Once::new();
        // SAFETY: a plain C function that keeps a function which lives as long as the process.
        ONCE.call_once(|| unsafe { p_lock_refused_set(refused) });
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn only_a_name_that_nothing_explains_was_left_behind() {
        let entry = |inode, links| Some(Entry { file: (1, inode), links });
        let elsewhere = Some(Entry { file: (2, 7), links: 1 });
        let (listed, unlisted) = (|| true, || false);
        assert!(left_behind(entry(7, 1), entry(7, 1), None, unlisted));
        assert!(left_behind(entry(7, 2), entry(7, 2), entry(7, 2), unlisted), "a killed process left the second name");
        for (what, lock, file, spare, is_listed) in [
            ("a lock that is held", entry(8, 1), entry(7, 1), None, true),
            ("a lock that is held, in a list that is behind", entry(8, 1), entry(7, 1), None, false),
            ("a lock for a file that is not there yet", entry(8, 1), None, None, true),
            ("no lock", None, entry(7, 1), None, false),
            ("the same number on another disk", elsewhere, entry(7, 1), None, false),
            ("a hard link that a person made", entry(7, 2), entry(7, 2), None, true),
            ("a hard link elsewhere", entry(7, 2), entry(7, 2), None, false),
            ("another file has the second name", entry(7, 2), entry(7, 2), entry(9, 1), false),
            ("the folder lists it", entry(7, 1), entry(7, 1), None, true),
        ] {
            let list = if is_listed { listed } else { unlisted as fn() -> bool };
            assert!(!left_behind(lock, file, spare, list), "{what}");
        }
    }

    #[test]
    fn a_file_that_gets_and_loses_a_name_is_the_same_file() {
        let folder = std::env::temp_dir().join(format!("sgd-left-name-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let (file, spare) = (folder.join("index"), folder.join(format!("index{SPARE}")));
        std::fs::write(&file, "the index").unwrap();
        let (before, changed) = (Entry::at(&file), std::fs::metadata(&file).unwrap().modified().unwrap());
        let same = || {
            assert_eq!(std::fs::read(&file).unwrap(), b"the index");
            assert_eq!((Entry::at(&file), Entry::at(&spare)), (before, None));
            assert_eq!(std::fs::metadata(&file).unwrap().modified().unwrap(), changed);
        };
        assert!(name_and_unname(&file, &spare));
        same();
        std::fs::hard_link(&file, &spare).unwrap();
        assert!(name_and_unname(&file, &spare), "with one that a killed process left");
        same();
        // several at once, as two writers that are refused
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| (0..200).for_each(|_| _ = name_and_unname(&file, &spare)));
            }
        });
        let _ = std::fs::remove_file(&spare);
        same();
        assert!(listed(&file) && listed(&folder.join("INDEX")) && !listed(&folder.join("index.lock")));
        assert!(!name_and_unname(&folder.join("none"), &spare));
        // elsewhere than on macOS, and there for a lock that is held, nothing is done
        std::fs::write(folder.join("index.lock"), "").unwrap();
        assert!(is_held(&folder.join("index.lock")) && !is_held(&folder.join("other.lock")));
        same();
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
