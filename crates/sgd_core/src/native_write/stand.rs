//! Where a checkout stands while a merge or a cherry-pick is in progress. `MERGE_HEAD` and `CHERRY_PICK_HEAD` are the same
//! after an abort and the same merge or pick again, on another commit or resolved otherwise: what a person looked at is
//! told from what is there now by HEAD, the branch and the work in the files as well.

use crate::object_id::Format;
use git2::{Index, ObjectType, Oid, Repository};
use std::path::Path;

/// HEAD's commit, its branch (None when it is detached), and what the resolution in the files is ([`work_in`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Stand {
    pub head: Option<String>,
    pub branch: Option<String>,
    pub work: Option<String>,
}

impl Stand {
    /// One read of the checkout with the Git folder `git_directory`. What cannot be read is None.
    pub(crate) fn read(git_directory: &Path) -> Stand {
        let Ok(repo) = Repository::open(git_directory) else { return Stand::default() };
        Stand { work: work_in(&repo), ..Stand::of_head(&repo) }
    }

    fn of_head(repo: &Repository) -> Stand {
        let (head, branch) = match super::refs::HeadState::read(repo) {
            Ok(super::refs::HeadState::Branch { name, target }) => (target, Some(name)),
            Ok(super::refs::HeadState::Detached(id)) => (Some(id), None),
            Err(_) => (None, None),
        };
        Stand { head: head.map(|id| id.to_string()), branch, work: None }
    }

    /// Without a look at the files.
    pub(crate) fn head_of(git_directory: &Path) -> Stand {
        Repository::open(git_directory).map(|repo| Stand::of_head(&repo)).unwrap_or_default()
    }
}

/// A digest that is fed in pieces and holds one of them: an index of a million entries is about 80 MB as text. libgit2
/// hashes whole buffers only, so each piece begins with the digest of those before it.
pub(super) struct Digest {
    ids: Format,
    held: Vec<u8>,
}

const PIECE: usize = 256 * 1024;

impl Digest {
    pub(super) fn new(ids: Format) -> Digest {
        Digest { ids, held: Vec::new() }
    }

    pub(super) fn add(&mut self, bytes: &[u8]) -> Result<(), git2::Error> {
        self.held.extend_from_slice(bytes);
        if self.held.len() >= PIECE {
            let so_far = self.ids.hash(ObjectType::Blob, &self.held)?;
            self.held.clear();
            self.held.extend_from_slice(so_far.as_bytes());
        }
        Ok(())
    }

    /// The entries of an index: path, stage, mode and id. The times and sizes, which `git status` refreshes, are not in
    /// it.
    pub(super) fn add_entries(&mut self, index: &Index) -> Result<(), git2::Error> {
        for entry in index.views()?.iter() {
            self.add(entry.path())?;
            self.add(&[0, ((entry.flags() >> 12) & 3) as u8])?;
            self.add(&entry.mode().to_be_bytes())?;
            self.add(entry.id().as_bytes())?;
        }
        Ok(())
    }

    pub(super) fn end(self) -> Result<Oid, git2::Error> {
        self.ids.hash(ObjectType::Blob, &self.held)
    }
}

/// A file in conflict that is bigger than this is told by its size and time instead of its content.
const READ_LIMIT: u64 = 16 * 1024 * 1024;

/// The digest of what is staged, and of the content of each file in conflict: an abort throws these away. One read of the
/// index and of each file in conflict, and only while something is in progress.
fn work_in(repo: &Repository) -> Option<String> {
    let ids = Format::of(repo).ok()?;
    let index = ids.open_index(&repo.path().join("index")).ok()?;
    let mut digest = Digest::new(ids);
    digest.add_entries(&index).ok()?;
    let workdir = repo.workdir()?;
    let mut last = Vec::new();
    for entry in index.iter().filter(|entry| (entry.flags >> 12) & 3 != 0) {
        // (the stages of a path follow each other)
        if entry.path == last {
            continue;
        }
        let file = crate::paths::from_bytes(&entry.path).map(|name| workdir.join(name));
        let held = match file.as_ref().and_then(|file| std::fs::symlink_metadata(file).ok()) {
            None => "gone".to_string(),
            Some(meta) if meta.is_file() && meta.len() <= READ_LIMIT => {
                match file.and_then(|file| ids.hash_file(ObjectType::Blob, &file).ok()) {
                    Some(id) => id.to_string(),
                    None => "unread".to_string(),
                }
            }
            Some(meta) => format!("{} {:?}", meta.len(), meta.modified().ok()),
        };
        digest.add(held.as_bytes()).ok()?;
        last = entry.path;
    }
    digest.end().ok().map(|digest| digest.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_digest_in_pieces_holds_one_piece_and_sees_every_byte() {
        let of = |changed: Option<usize>| {
            let mut digest = Digest::new(Format::Sha1);
            for i in 0..40_000 {
                let mut entry = [7; 20];
                entry[0] += u8::from(changed == Some(i));
                digest.add(&entry).unwrap();
                assert!(digest.held.len() < PIECE);
            }
            digest.end().unwrap()
        };
        assert_eq!(of(None), of(None));
        for changed in [0, 13_107, 13_108, 39_999] {
            assert_ne!(of(None), of(Some(changed)), "{changed}");
        }
    }
}
