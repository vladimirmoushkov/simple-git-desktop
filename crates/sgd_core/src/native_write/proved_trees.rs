//! Which index was the last one whose remembered trees were proved ([`super::index_tree`]), for each repository.
//!
//! The proof makes every remembered tree again, which takes a good part of a commit in a large repository. An index that is
//! byte for byte the one that was proved needs no second proof. The checksum at the end of the file says whether it is: another
//! program that writes an index with other trees gives it another checksum, and one that is damaged is refused when it is read.
//! So this counts only for bytes that were read as an index without an error, or were written here.
//!
//! It is kept in memory and never on the disk. Whether the trees are in the object store is no part of it: that is asked
//! each time.

use crate::object_id::Format;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

/// So many repositories are remembered. The one whose index was written last is at the end, and the first is forgotten.
const REPOSITORIES: usize = 16;

static PROVED: Mutex<Vec<(PathBuf, Stamp)>> = Mutex::new(Vec::new());

/// What tells an index file: the kind of its ids, its version and its checksum.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Stamp {
    ids: Format,
    version: [u8; 4],
    checksum: Vec<u8>,
}

impl Stamp {
    /// Of `bytes` that were read as an index without an error: the checksum was compared with them then. `None` for one of zeros
    /// (`index.skipHash`), which every index can have.
    pub(super) fn of(ids: Format, bytes: &[u8]) -> Option<Stamp> {
        let version = bytes.get(4..8)?.try_into().ok()?;
        let checksum = &bytes[bytes.len().checked_sub(ids.raw_len()).filter(|end| *end >= 12)?..];
        checksum.iter().any(|byte| *byte != 0).then(|| Stamp { ids, version, checksum: checksum.to_vec() })
    }
}

/// The trees in the index `file` were proved. It holds these `bytes`, which were read as an index or written here.
pub(super) fn remember(file: &Path, ids: Format, bytes: &[u8]) {
    let stamp = Stamp::of(ids, bytes);
    let mut proved = PROVED.lock().unwrap_or_else(PoisonError::into_inner);
    proved.retain(|(of, _)| of != file);
    if let Some(stamp) = stamp {
        if proved.len() >= REPOSITORIES {
            proved.remove(0);
        }
        proved.push((file.to_path_buf(), stamp));
    }
}

/// Whether the trees in these `bytes` of the index `file` were proved. They were read as an index without an error.
pub(super) fn holds(file: &Path, ids: Format, bytes: &[u8]) -> bool {
    let Some(stamp) = Stamp::of(ids, bytes) else { return false };
    let proved = PROVED.lock().unwrap_or_else(PoisonError::into_inner);
    proved.iter().any(|(of, last)| of == file && *last == stamp)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(version: u8, sum: u8, ids: Format) -> Vec<u8> {
        [b"DIRC\0\0\0".as_slice(), &[version, 0, 0, 0, 0], &vec![sum; ids.raw_len()]].concat()
    }

    #[test]
    fn only_the_same_index_of_the_same_repository_counts() {
        let (one, other) = (Path::new("/proved/one/index"), Path::new("/proved/other/index"));
        let ours = index(2, 7, Format::Sha1);
        assert!(!holds(one, Format::Sha1, &ours));
        remember(one, Format::Sha1, &ours);
        assert!(holds(one, Format::Sha1, &ours));
        assert!(!holds(other, Format::Sha1, &ours), "another repository");
        assert!(!holds(one, Format::Sha1, &index(4, 7, Format::Sha1)), "another version");
        assert!(!holds(one, Format::Sha1, &index(2, 8, Format::Sha1)), "another checksum");
        assert!(!holds(one, Format::Sha256, &index(2, 7, Format::Sha256)), "another kind of ids");
        // (a checksum of zeros says nothing, and the one before it is not the last one any more)
        let zero = index(2, 0, Format::Sha1);
        remember(one, Format::Sha1, &zero);
        assert!(!holds(one, Format::Sha1, &zero) && !holds(one, Format::Sha1, &ours));
        for short in [0, 4, 8, 20, 31] {
            remember(one, Format::Sha1, &ours[..short.min(ours.len())]);
            assert!(!holds(one, Format::Sha1, &ours[..short.min(ours.len())]), "{short}");
        }
    }

    #[test]
    fn the_repository_that_was_not_used_for_longest_is_forgotten() {
        let bytes = index(2, 9, Format::Sha1);
        let of = |at: usize| PathBuf::from(format!("/proved/many/{at}/index"));
        // (other tests may remember theirs meanwhile, so nothing is said about how many stay)
        for at in 0..3 * REPOSITORIES {
            remember(&of(at), Format::Sha1, &bytes);
            assert!(PROVED.lock().unwrap().len() <= REPOSITORIES);
        }
        assert!(!holds(&of(0), Format::Sha1, &bytes));
        assert!(!holds(&of(2 * REPOSITORIES - 1), Format::Sha1, &bytes));
    }
}
