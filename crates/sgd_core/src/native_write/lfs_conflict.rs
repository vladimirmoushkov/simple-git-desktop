//! A conflict in a Git LFS file is one of pointers: the working folder has their text with markers, or the whole content of
//! one version, or by now something of the person's. What it holds goes into the index as `git add` with git-lfs enters it,
//! as the pointer to that content, so that the move which settles the conflict treats it like any Git LFS file and puts the
//! content into the store before the file goes. Whether it is one says the conflict itself, not the attributes.

use super::index_txn::IndexTxn;
use super::worktree_lfs::is_pointer;
use crate::lfs::pointer;
use crate::lfs::store::{self, Reading};
use crate::object_id::Format;
use git2::{Index, Oid, Repository};
use std::fs::File;
use std::io::Read;
use std::path::Path;

/// Whether a version of the unmerged `path` is a pointer.
pub(crate) fn names_a_pointer(repo: &Repository, index: &Index, path: &str) -> bool {
    let versions = (1..=3).filter_map(|stage| index.get_path(Path::new(path), stage));
    repo.odb().is_ok_and(|odb| versions.into_iter().any(|entry| is_file(entry.mode) && is_pointer(&odb, entry.id)))
}

/// Whether every version of the unmerged `path` is one.
pub(crate) fn has_only_pointers(repo: &Repository, index: &Index, path: &str) -> bool {
    let versions: Vec<_> = (1..=3).filter_map(|stage| index.get_path(Path::new(path), stage)).collect();
    let is_one = |odb: &git2::Odb<'_>, entry: &git2::IndexEntry| is_file(entry.mode) && is_pointer(odb, entry.id);
    !versions.is_empty() && repo.odb().is_ok_and(|odb| versions.iter().all(|entry| is_one(&odb, entry)))
}

fn is_file(mode: u32) -> bool {
    mode & 0o170000 == 0o100000
}

/// What the clean filter makes of the working `file`: the pointer to its content. A pointer and nothing stay as they are.
pub(crate) fn cleaned(file: &Path, reading: &Reading) -> std::io::Result<Vec<u8>> {
    cleaned_text(File::open(file)?, std::fs::metadata(file)?.len(), reading)
}

fn cleaned_text(mut content: impl Read, size: u64, reading: &Reading) -> std::io::Result<Vec<u8>> {
    if size < pointer::LIMIT as u64 {
        let mut bytes = Vec::new();
        content.read_to_end(&mut bytes)?;
        return Ok(pointer::clean(bytes));
    }
    let (oid, size) = store::copy(content, &mut std::io::sink(), &|| reading.is_cancelled())?;
    Ok(pointer::text(&oid, size).into_bytes())
}

/// What is known of a file in conflict, read while the index still has the conflict.
pub(crate) struct Known {
    versions: Vec<Oid>,
    /// Their texts, where all three are pointers.
    pointers: Option<[Vec<u8>; 3]>,
    /// What the merge or the pick wrote into the file, where that can be told.
    left: Option<Oid>,
}

impl Known {
    pub(crate) fn of(repo: &Repository, index: &Index, path: &str) -> Known {
        let versions =
            (1..=3).filter_map(|stage| index.get_path(Path::new(path), stage)).map(|entry| entry.id).collect();
        let pointer = |stage| {
            let entry = index.get_path(Path::new(path), stage).filter(|entry| is_file(entry.mode))?;
            let blob = repo.find_blob(entry.id).ok()?;
            pointer::decode(blob.content()).map(|_| blob.content().to_vec())
        };
        let pointers = (|| Some([pointer(1)?, pointer(2)?, pointer(3)?]))();
        Known { versions, pointers, left: super::abort::left_in_file(repo, index, path) }
    }
}

/// Whether `text` is what applying a stash writes for a conflict of the pointers `versions` (base, ours, theirs), in any
/// `merge.conflictStyle`: the labels a stash has, and between them each version whole. Nothing of it is a person's.
fn is_of_a_stash(text: &[u8], versions: &[Vec<u8>; 3]) -> bool {
    const OURS: usize = 1;
    let mut found: [Vec<u8>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    // (None: the lines that all versions have)
    let (mut part, mut conflicts, mut with_base) = (None, 0, false);
    for line in text.split_inclusive(|byte| *byte == b'\n') {
        match (line, part) {
            (b"<<<<<<< Updated upstream\n", None) => (part, conflicts) = (Some(OURS), conflicts + 1),
            (b"||||||| Stash base\n", Some(OURS)) => (part, with_base) = (Some(0), true),
            (b"=======\n", Some(0 | OURS)) => part = Some(2),
            (b">>>>>>> Stashed changes\n", Some(2)) => part = None,
            (_, None) => found.iter_mut().for_each(|version| version.extend(line)),
            (_, Some(at)) => found[at].extend(line),
        }
    }
    conflicts > 0 && part.is_none() && found[1..] == versions[1..] && (!with_base || found[0] == versions[0])
}

/// Makes the pointer of the working `file` of `path`, stores it in Git and tells `reading` what the content is: written by
/// the merge itself (compared byte for byte; in doubt it is the person's), or one that no version names.
pub(crate) fn taken_over(
    repo: &Repository,
    file: &Path,
    path: &str,
    known: &Known,
    reading: &Reading,
) -> std::io::Result<Oid> {
    // (a text with markers is a few pointers long; the bytes that are compared are those that become the pointer)
    const SHORT: u64 = 16 * 1024;
    let size = std::fs::metadata(file)?.len();
    let short = if size <= SHORT { Some(std::fs::read(file)?) } else { None };
    let text = match &short {
        Some(bytes) => cleaned_text(&bytes[..], bytes.len() as u64, reading)?,
        None => cleaned(file, reading)?,
    };
    let id = repo.blob(&text).map_err(std::io::Error::other)?;
    // (a pointer, and nothing, are in Git as they are)
    if short.as_ref() != Some(&text) {
        let is_left = |left: Oid, bytes: &[u8]| {
            Format::of_id(left).hash(git2::ObjectType::Blob, bytes).is_ok_and(|written| written == left)
        };
        let is_of_a_merge = |bytes: &Vec<u8>| {
            known.left.is_some_and(|left| is_left(left, bytes))
                || known.pointers.as_ref().is_some_and(|versions| is_of_a_stash(bytes, versions))
        };
        if short.as_ref().is_some_and(is_of_a_merge) {
            reading.is_of_the_merge(path);
        } else if !known.versions.contains(&id) {
            reading.is_unnamed(path);
        }
    }
    Ok(id)
}

/// Whether `git add` would enter the working `file` as the pointer `id`.
pub(crate) fn is_content_of(repo: &Repository, file: &Path, id: Oid, reading: &Reading) -> bool {
    repo.odb().is_ok_and(|odb| is_pointer(&odb, id))
        && cleaned(file, reading).is_ok_and(|text| repo.find_blob(id).is_ok_and(|blob| blob.content() == text))
}

/// Enters the working file of `path`, whose metadata is `meta`, as the pointer to its content.
pub(super) fn enter(
    txn: &mut IndexTxn,
    file: &Path,
    path: &str,
    meta: &std::fs::Metadata,
    known: &Known,
    reading: &Reading,
) -> Result<(), String> {
    let id = taken_over(&txn.repo, file, path, known, reading).map_err(|error| super::path_removal::reason(&error))?;
    txn.stage_stored(path, id.into(), meta).map_err(|error| error.message().to_string())
}

#[cfg(test)]
mod tests {
    use super::is_of_a_stash;

    #[test]
    fn only_the_very_text_of_a_stash_is_taken_for_one() {
        let versions = [1, 2, 3].map(|n| format!("version x\noid {n}\nsize {n}\n").into_bytes());
        let text = |base: &str| {
            format!(
                "version x\n<<<<<<< Updated upstream\noid 2\nsize 2\n{base}=======\noid 3\nsize 3\n>>>>>>> Stashed changes\n"
            )
        };
        let (merge, diff3) = (text(""), text("||||||| Stash base\noid 1\nsize 1\n"));
        assert!(is_of_a_stash(merge.as_bytes(), &versions) && is_of_a_stash(diff3.as_bytes(), &versions));
        for (from, to) in [
            ("oid 2", "oid 4"),
            ("size 3\n", "size 3\nmine\n"),
            ("version x\n", "version x\nmine\n"),
            ("Stashed changes", "Stashed changes of mine"),
            ("=======\n", ""),
            (">>>>>>> Stashed changes\n", ""),
        ] {
            assert!(!is_of_a_stash(merge.replace(from, to).as_bytes(), &versions), "{from:?}");
        }
        assert!(!is_of_a_stash(diff3.replace("oid 1", "mine").as_bytes(), &versions));
        assert!(!is_of_a_stash(&versions[1], &versions) && !is_of_a_stash(b"", &versions));
    }
}
