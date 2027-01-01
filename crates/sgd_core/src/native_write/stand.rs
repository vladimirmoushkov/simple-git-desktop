//! Where a checkout stands while a merge or a cherry-pick is in progress. `MERGE_HEAD` and `CHERRY_PICK_HEAD` are the same
//! after an abort and the same merge or pick again, on another commit or resolved otherwise: what a person looked at is
//! told from what is there now by HEAD, the branch and the work in the files as well.

use super::index_txn::SeenIndex;
use super::proved_trees::Stamp;
use crate::object_id::Format;
use git2::{Index, ObjectType, Oid, Repository};
use std::path::Path;

/// HEAD's commit, its branch (None when it is detached), and what the resolution in the files is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Stand {
    pub head: Option<String>,
    pub branch: Option<String>,
    pub work: Option<Work>,
}

/// What is staged and what the files in conflict hold: an abort throws both away. Equal are two that have these two alike.
///
/// Whether a checkout still stands so ([`Stand::is_there`]) is asked, one by one, of
/// - HEAD's commit and the branch, which are read again each time;
/// - path, stage, mode and id of each entry: the checksum `index` answers, or the digest `staged` where it does not;
/// - each file in conflict (`held`), which is read again each time.
///
/// What is in progress (`MERGE_HEAD`; `CHERRY_PICK_HEAD` and the list of the sequence) the caller reads again each time.
///
/// It is not asked of what else an index holds: the times and sizes, which `git status` writes anew, the marks of an entry
/// (assume-unchanged, skip-worktree, intent to add) and the extensions (conflicts that were resolved, trees). An abort asks nobody
/// about them. With the same checksum they are the same as well.
#[derive(Debug, Clone)]
pub struct Work {
    /// The digest of the entries.
    staged: Oid,
    /// The digest of what each file in conflict holds.
    held: Oid,
    /// The checksum of the very file whose entries these are. The same one says that the entries are the same, another one nothing.
    index: Option<Stamp>,
}

impl PartialEq for Work {
    fn eq(&self, other: &Work) -> bool {
        self.staged == other.staged && self.held == other.held
    }
}

impl Eq for Work {}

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

    /// Whether both have the same commit and the same branch.
    pub(crate) fn is_head_of(&self, other: &Stand) -> bool {
        self.head == other.head && self.branch == other.branch
    }

    /// Whether the checkout with the Git folder `git_directory` stands so.
    pub(crate) fn is_there(&self, git_directory: &Path) -> bool {
        let Ok(repo) = Repository::open(git_directory) else { return *self == Stand::default() };
        let read = Format::of(&repo).ok().zip(SeenIndex::read(&repo, LOOK).ok());
        let known = read.and_then(|(ids, read)| Some((read.stamp(ids)?, in_conflict(read.index()).ok()?)));
        match &known {
            Some((stamp, paths)) => self.is_in(&repo, Some(stamp), paths.iter().map(Vec::as_slice)),
            None => self.is_in(&repo, None, std::iter::empty()),
        }
    }

    /// The same under the index lock. `index` tells the file whose entries were read under it, `in_conflict` are the paths in
    /// conflict there.
    pub(super) fn is_there_locked<'p>(
        &self,
        git_directory: &Path,
        index: Option<&Stamp>,
        in_conflict: impl Iterator<Item = &'p [u8]>,
    ) -> bool {
        let Ok(repo) = Repository::open(git_directory) else { return *self == Stand::default() };
        self.is_in(&repo, index, in_conflict)
    }

    fn is_in<'p>(&self, repo: &Repository, index: Option<&Stamp>, in_conflict: impl Iterator<Item = &'p [u8]>) -> bool {
        if !Stand::of_head(repo).is_head_of(self) {
            return false;
        }
        match &self.work {
            Some(seen) if index.is_some() && seen.index.as_ref() == index => {
                Format::of(repo).is_ok_and(|ids| held_in(repo, ids, in_conflict) == Some(seen.held))
            }
            seen => work_in(repo) == *seen,
        }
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

const LOOK: &str = "look at what is staged";

/// One read of the index and of each file in conflict, and only while something is in progress.
fn work_in(repo: &Repository) -> Option<Work> {
    let ids = Format::of(repo).ok()?;
    let read = SeenIndex::read(repo, LOOK).ok()?;
    let mut staged = Digest::new(ids);
    staged.add_entries(read.index()).ok()?;
    let held = held_in(repo, ids, in_conflict(read.index()).ok()?.iter().map(Vec::as_slice))?;
    Some(Work { staged: staged.end().ok()?, held, index: read.stamp(ids) })
}

/// The paths in conflict, each of them once.
fn in_conflict(index: &Index) -> Result<Vec<Vec<u8>>, git2::Error> {
    let mut paths: Vec<Vec<u8>> = Vec::new();
    for entry in index.views()?.iter().filter(|entry| (entry.flags() >> 12) & 3 != 0) {
        // (the stages of a path follow each other)
        if paths.last().is_none_or(|last| last != entry.path()) {
            paths.push(entry.path().to_vec());
        }
    }
    Ok(paths)
}

/// The digest of what each of the files in conflict holds.
fn held_in<'p>(repo: &Repository, ids: Format, in_conflict: impl Iterator<Item = &'p [u8]>) -> Option<Oid> {
    let workdir = repo.workdir()?;
    let mut digest = Digest::new(ids);
    for path in in_conflict {
        let file = crate::paths::from_bytes(path).map(|name| workdir.join(name));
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
    }
    digest.end().ok()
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

    const FILE: u32 = 0o100644;

    fn repository(name: &str, ids: Format) -> (std::path::PathBuf, Repository) {
        let folder = std::env::temp_dir().join(format!("sgd-stand-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let mut options = git2::RepositoryInitOptions::new();
        options.object_format(ids.to_git2()).initial_head("main").unwrap();
        let repo = Repository::init_opts(&folder, &options).unwrap();
        (folder, repo)
    }

    /// The index file with other entries. `has_sum`: with its checksum, or with the zeros of `index.skipHash`.
    fn index_with(repo: &Repository, ids: Format, has_sum: bool, edit: &dyn Fn(&mut Index)) {
        let file = repo.path().join("index");
        let mut index = ids.open_index(&file).unwrap();
        edit(&mut index);
        index.write().unwrap();
        if !has_sum {
            let mut bytes = std::fs::read(&file).unwrap();
            let end = bytes.len() - ids.raw_len();
            bytes[end..].fill(0);
            std::fs::write(&file, bytes).unwrap();
        }
    }

    /// The checksum of the index answers as the digest of its entries does, with the index lock and without it, and only where it
    /// can: an index that was written anew is told by its entries, and so is one without a checksum.
    #[test]
    fn a_checkout_stands_as_it_was_seen_by_checksum_or_by_entries() {
        type Edit = Box<dyn Fn(&mut Index)>;
        // (what is done, whether it is the same for a person, and whether the index file is)
        type Step<'a> = (&'static str, bool, bool, Box<dyn Fn() + 'a>);
        for ids in [Format::Sha1, Format::Sha256] {
            for has_sum in [true, false] {
                let (folder, repo) = repository(&format!("{}-{has_sum}", ids.raw_len()), ids);
                let blobs = [repo.blob(b"one\n").unwrap(), repo.blob(b"two\n").unwrap()];
                let entry = move |path: &str, stage: u16, id: Oid| git2::IndexEntry {
                    ctime: git2::IndexTime::new(1, 0),
                    mtime: git2::IndexTime::new(1, 0),
                    dev: 0,
                    ino: 0,
                    mode: FILE,
                    uid: 0,
                    gid: 0,
                    file_size: 4,
                    id,
                    flags: stage << 12,
                    flags_extended: 0,
                    path: path.into(),
                };
                let who = git2::Signature::new("Test", "test@example.com", &git2::Time::new(1_700_000_000, 0)).unwrap();
                let tree = repo.find_tree(repo.treebuilder(None).unwrap().write().unwrap()).unwrap();
                let first = repo.commit(Some("refs/heads/main"), &who, &who, "first", &tree, &[]).unwrap();
                let second = repo.commit(None, &who, &who, "second", &tree, &[]).unwrap();
                repo.reference("refs/heads/other", first, true, "").unwrap();
                let begin = || {
                    index_with(&repo, ids, has_sum, &|index| {
                        index.clear().unwrap();
                        index.add(&entry("a", 0, blobs[0])).unwrap();
                        for path in ["c", "d"] {
                            (1..=3).for_each(|stage| index.add(&entry(path, stage, blobs[0])).unwrap());
                        }
                    });
                    for path in ["c", "d"] {
                        std::fs::write(folder.join(path), "half done\n").unwrap();
                    }
                    repo.reference("refs/heads/main", first, true, "").unwrap();
                    repo.set_head("refs/heads/main").unwrap();
                };
                let edited = |edit: Edit| -> Box<dyn Fn() + '_> {
                    let repo = &repo;
                    Box::new(move || index_with(repo, ids, has_sum, &*edit))
                };
                let marked = move |edit: &dyn Fn(&mut git2::IndexEntry)| {
                    let mut one = entry("a", 0, blobs[0]);
                    edit(&mut one);
                    one
                };
                let steps: Vec<Step<'_>> = vec![
                    ("nothing", true, true, Box::new(|| ())),
                    (
                        "looked at again",
                        true,
                        false,
                        edited(Box::new(move |index| {
                            index.add(&marked(&|one| one.mtime = git2::IndexTime::new(7, 0))).unwrap()
                        })),
                    ),
                    (
                        "marked",
                        true,
                        false,
                        edited(Box::new(move |index| index.add(&marked(&|one| one.flags |= 0x8000)).unwrap())),
                    ),
                    (
                        "staged",
                        false,
                        false,
                        edited(Box::new(move |index| index.add(&entry("a", 0, blobs[1])).unwrap())),
                    ),
                    (
                        "another mode",
                        false,
                        false,
                        edited(Box::new(move |index| index.add(&marked(&|one| one.mode = 0o100755)).unwrap())),
                    ),
                    (
                        "one more",
                        false,
                        false,
                        edited(Box::new(move |index| index.add(&entry("b", 0, blobs[0])).unwrap())),
                    ),
                    ("unstaged", false, false, edited(Box::new(|index| index.remove(Path::new("a"), 0).unwrap()))),
                    (
                        "resolved",
                        false,
                        false,
                        edited(Box::new(move |index| {
                            (1..=3).for_each(|stage| index.remove(Path::new("c"), stage).unwrap());
                            index.add(&entry("c", 0, blobs[0])).unwrap();
                        })),
                    ),
                    ("a side less", false, false, edited(Box::new(|index| index.remove(Path::new("d"), 3).unwrap()))),
                    ("worked on", false, true, Box::new(|| std::fs::write(folder.join("d"), "half DONE\n").unwrap())),
                    ("deleted", false, true, Box::new(|| std::fs::remove_file(folder.join("c")).unwrap())),
                    (
                        "another commit",
                        false,
                        true,
                        Box::new(|| repo.reference("refs/heads/main", second, true, "").map(drop).unwrap()),
                    ),
                    ("another branch", false, true, Box::new(|| repo.set_head("refs/heads/other").unwrap())),
                    ("no index", false, false, Box::new(|| std::fs::remove_file(repo.path().join("index")).unwrap())),
                    (
                        "no index that can be read",
                        false,
                        false,
                        Box::new(|| std::fs::write(repo.path().join("index"), "DIRC").unwrap()),
                    ),
                ];
                for (what, is_same, is_same_file, change) in &steps {
                    let label = format!("{ids:?}, checksum {has_sum}, {what}");
                    begin();
                    let seen = Stand::read(repo.path());
                    let work = seen.work.clone().unwrap();
                    assert_eq!(work.index.is_some(), has_sum, "{label}");
                    change();
                    assert_eq!(Stand::read(repo.path()) == seen, *is_same, "{label}: by its entries");
                    assert_eq!(seen.is_there(repo.path()), *is_same, "{label}");
                    let locked = |seen: &Stand| {
                        let read = SeenIndex::read(&repo, LOOK).ok();
                        let paths = read.as_ref().map_or(Vec::new(), |read| in_conflict(read.index()).unwrap());
                        let stamp = read.and_then(|read| read.stamp(ids));
                        seen.is_there_locked(repo.path(), stamp.as_ref(), paths.iter().map(Vec::as_slice))
                    };
                    assert_eq!(locked(&seen), *is_same, "{label}: under the lock");
                    // (a digest that no index has: only the checksum can say that these are the entries)
                    let no_digest = Stand { work: Some(Work { staged: ids.zero(), ..work }), ..seen };
                    let by_checksum = *is_same && *is_same_file && has_sum;
                    assert_eq!(
                        (no_digest.is_there(repo.path()), locked(&no_digest)),
                        (by_checksum, by_checksum),
                        "{label}"
                    );
                }
                let _ = std::fs::remove_dir_all(&folder);
            }
        }
    }
}
