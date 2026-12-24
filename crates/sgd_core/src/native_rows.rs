//! What the status knows about tracked files without a question to libgit2: what is staged, which plain files are gone, and
//! where the executable bit is another one or a link and a plain file changed places. (libgit2 is asked by name about the
//! rest, which costs it much more for each file than the walk; `native_walk_tests` compares the answers with those of its
//! scan and with Git's.)

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use git2::{Delta, DiffOptions, Oid, Repository, Status};

use crate::index::{IndexEntry, IndexFile};
use crate::native_incremental::Scope;
use crate::process::{Decline, OrDecline};

/// A path that differs between HEAD's tree and the index.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Staged {
    pub how: Delta,
    /// The blob in HEAD's tree, and the one in the index.
    pub old: Oid,
    pub new: Oid,
}

impl Staged {
    /// Its part of a status, None for what only libgit2 describes (a conflict).
    fn status(&self) -> Option<Status> {
        Some(match self.how {
            Delta::Added => Status::INDEX_NEW,
            Delta::Deleted => Status::INDEX_DELETED,
            Delta::Modified => Status::INDEX_MODIFIED,
            Delta::Typechange => Status::INDEX_TYPECHANGE,
            _ => return None,
        })
    }
}

/// A path with what is staged and what changed in the folder: from libgit2, or from [`Known::rows`].
pub(crate) struct Row {
    /// The name as it is shown when it is not text.
    pub path: Result<String, String>,
    pub state: Status,
    pub staged: Option<Staged>,
}

impl Row {
    pub(crate) fn of(entry: &git2::StatusEntry<'_>) -> Row {
        let path = std::str::from_utf8(entry.path_bytes()).map(str::to_string);
        let staged = entry.head_to_index();
        let staged = staged.map(|d| Staged { how: d.status(), old: d.old_file().id(), new: d.new_file().id() });
        Row {
            path: path.map_err(|_| String::from_utf8_lossy(entry.path_bytes()).into_owned()),
            state: entry.status(),
            staged,
        }
    }
}

/// What a walk of the whole folder and the comparison of the index with HEAD's tree found, without the paths libgit2 is
/// asked about.
#[derive(Default)]
pub(crate) struct Known {
    pub staged: BTreeMap<String, Staged>,
    pub gone: Vec<String>,
    /// What the look at the file alone tells: another executable bit (modified), a link in the place of a plain file or a plain
    /// file in the place of a link (another type), a file that is there under another name only (deleted). Nobody reads these.
    pub changed: HashMap<String, Status>,
    /// Tracked files that are there, although no folder lists their names: the disk takes another spelling of the letters for
    /// the same (`Tracked::meet_by_name`). libgit2 calls them deleted.
    pub there: HashSet<String>,
}

impl Known {
    /// The rows of the paths `asked` does not cover. (One can be without a change, as a row of `corrected`.)
    pub(crate) fn rows(&self, asked: &Scope) -> Vec<Row> {
        let mut states: BTreeMap<&str, Status> = BTreeMap::new();
        for (path, staged) in &self.staged {
            states.insert(path, staged.status().unwrap_or(Status::CURRENT));
        }
        for path in &self.gone {
            *states.entry(path).or_insert(Status::CURRENT) |= Status::WT_DELETED;
        }
        for (path, changed) in &self.changed {
            *states.entry(path).or_insert(Status::CURRENT) |= *changed;
        }
        states
            .into_iter()
            .filter(|(path, _)| !asked.covers(path))
            .map(|(path, state)| Row { path: Ok(path.to_string()), state, staged: self.staged.get(path).copied() })
            .collect()
    }

    /// A row of libgit2 with what the look at the file told: that counts (libgit2 calls a pipe in the place of a file deleted).
    pub(crate) fn corrected(&self, mut row: Row) -> Row {
        if let Some(better) = row.path.as_ref().ok().and_then(|path| self.changed.get(path)) {
            let folder = Status::WT_MODIFIED | Status::WT_DELETED | Status::WT_TYPECHANGE;
            row.state = (row.state & !folder) | *better;
        } else if row.path.as_ref().is_ok_and(|path| self.there.contains(path)) {
            // (whether its content is another one is asked like that of any other file)
            row.state &= !(Status::WT_MODIFIED | Status::WT_DELETED | Status::WT_TYPECHANGE);
        }
        row
    }

    /// The rows of the changed files that have none yet.
    pub(crate) fn not_answered(&self, answered: &[Row]) -> Vec<Row> {
        if self.changed.is_empty() {
            return Vec::new();
        }
        let answered: HashSet<&str> = answered.iter().filter_map(|row| row.path.as_deref().ok()).collect();
        let missing = self.changed.iter().filter(|(path, _)| !answered.contains(path.as_str()));
        missing.map(|(path, state)| Row { path: Ok(path.clone()), state: *state, staged: None }).collect()
    }

    /// The staged paths that only libgit2 describes.
    pub(crate) fn to_ask(&self) -> impl Iterator<Item = &String> {
        self.staged.iter().filter(|(_, staged)| staged.status().is_none()).map(|(path, _)| path)
    }
}

/// The staged new files that are marked assume-unchanged (`git update-index --assume-unchanged`, or `core.ignoreStat`): libgit2
/// does not name them, Git does. `asked` is the part of the checkout that is read, if not all of it.
pub(crate) fn additions_left_out(
    index: &IndexFile,
    repo: &Repository,
    head: Option<&git2::Tree<'_>>,
    answered: &[Row],
    asked: Option<&Scope>,
) -> Result<Vec<Row>, Decline> {
    let marked = |entry: &&IndexEntry| {
        entry.assume_valid
            && entry.stage == 0
            && !entry.intent_to_add
            && !entry.invalid_text
            && asked.is_none_or(|asked| asked.covers(&entry.path))
    };
    let mut marked = index.entries.iter().filter(marked).peekable();
    if marked.peek().is_none() {
        return Ok(Vec::new());
    }
    let answered: HashSet<&str> = answered.iter().filter_map(|row| row.path.as_deref().ok()).collect();
    // the folder of the entry before, as HEAD has it
    let mut folder: Option<(&str, Option<git2::Tree>)> = None;
    let mut rows = Vec::new();
    for entry in marked.filter(|entry| !answered.contains(entry.path.as_str())) {
        let (above, name) = entry.path.rsplit_once('/').unwrap_or(("", &entry.path));
        if folder.as_ref().is_none_or(|(known, _)| *known != above) {
            let tree = match (head, above) {
                (Some(head), "") => Some(head.clone()),
                (Some(head), _) => match head.get_path(Path::new(above)) {
                    Ok(found) if found.kind() == Some(git2::ObjectType::Tree) => {
                        Some(repo.find_tree(found.id()).or_decline("a folder of HEAD cannot be read")?)
                    }
                    _ => None,
                },
                (None, _) => None,
            };
            folder = Some((above, tree));
        }
        let tree = folder.as_ref().and_then(|(_, tree)| tree.as_ref());
        if tree.is_none_or(|tree| tree.get_name(name).is_none()) {
            let new = index.oid(entry).or_decline("an entry of the index has no id")?;
            let staged = Staged { how: Delta::Added, old: crate::object_id::zero_beside(new), new };
            rows.push(Row { path: Ok(entry.path.clone()), state: Status::INDEX_NEW, staged: Some(staged) });
        }
    }
    Ok(rows)
}

/// Everything that differs between HEAD's tree and the index. None when a name is not text.
pub(crate) fn staged(repo: &Repository, tip: Option<Oid>) -> Result<Option<BTreeMap<String, Staged>>, Decline> {
    let diff = index_against_head(repo, tip)?;
    let mut found = BTreeMap::new();
    for delta in diff.deltas() {
        let (old, new) = (delta.old_file(), delta.new_file());
        let Some(path) = new.path_bytes().or(old.path_bytes()).and_then(|path| std::str::from_utf8(path).ok()) else {
            return Ok(None);
        };
        found.insert(path.to_string(), Staged { how: delta.status(), old: old.id(), new: new.id() });
    }
    Ok(Some(found))
}

pub(crate) fn index_against_head(repo: &Repository, tip: Option<Oid>) -> Result<git2::Diff<'_>, Decline> {
    // (libgit2 may keep the index it read before)
    let mut index = repo.index().or_decline("the index cannot be read")?;
    index.read(false).or_decline("the index cannot be read")?;
    let head = match tip {
        Some(tip) => Some(repo.find_commit(tip).and_then(|c| c.tree()).or_decline("HEAD's tree cannot be read")?),
        None => None,
    };
    repo.diff_tree_to_index(head.as_ref(), Some(&index), Some(DiffOptions::new().include_typechange(true)))
        .or_decline("the index could not be compared with HEAD")
}

/// What is at a path of the index that the walk did not come to.
pub(crate) enum Found {
    /// Nothing, under any spelling that means the same.
    Nothing,
    /// The folder does not list the name, and still the disk has something under it: it takes another spelling of the letters
    /// for the same. Git looks for the name of the index, so to Git the file is there.
    OtherSpelling(std::fs::Metadata),
    /// It can't be told here.
    Unknown,
}

/// Tells of files the walk did not come to what is there.
pub(crate) struct Folders<'a> {
    directory: &'a Path,
    /// `core.ignorecase`: a file under another spelling is there.
    fold: bool,
    /// The names of a folder count with every accent in one piece (`same_names::composes`).
    composes: bool,
    kinds: HashMap<String, Kind>,
    names: HashMap<String, Option<Names>>,
}

/// The names in a folder.
struct Names {
    exact: HashSet<String>,
    /// In small letters, with `core.ignorecase`.
    folded: HashSet<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Folder,
    Gone,
    /// A link, a file, or it cannot be looked at.
    Unknown,
}

impl<'a> Folders<'a> {
    pub(crate) fn new(directory: &'a Path, fold: bool, composes: bool) -> Folders<'a> {
        Folders { directory, fold, composes, kinds: HashMap::new(), names: HashMap::new() }
    }

    pub(crate) fn at(&mut self, path: &str) -> Found {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        match self.kind(folder) {
            Kind::Gone => Found::Nothing,
            Kind::Unknown => Found::Unknown,
            Kind::Folder if path.is_ascii() || !crate::same_names::both_spellings() => {
                if self.has(folder, name) == Some(false) { Found::Nothing } else { Found::Unknown }
            }
            Kind::Folder => match std::fs::symlink_metadata(self.directory.join(path)) {
                Err(error) if crate::not_there::is_missing(&error) => Found::Nothing,
                Ok(there) if self.names(folder).is_some_and(|names| !names.exact.contains(name)) => {
                    Found::OtherSpelling(there)
                }
                _ => Found::Unknown,
            },
        }
    }

    fn kind(&mut self, folder: &str) -> Kind {
        if folder.is_empty() {
            return Kind::Folder;
        }
        if let Some(known) = self.kinds.get(folder) {
            return *known;
        }
        let (parent, name) = folder.rsplit_once('/').unwrap_or(("", folder));
        let kind = match self.kind(parent) {
            Kind::Folder => match std::fs::symlink_metadata(self.directory.join(folder)) {
                Ok(found) if found.is_dir() && !crate::native::is_reparse_point(&self.directory.join(folder)) => {
                    Kind::Folder
                }
                Err(error) if crate::not_there::is_missing(&error) => {
                    // (where the disk tells capitals apart, the folder can be there under another spelling)
                    if self.fold && self.has(parent, name) != Some(false) { Kind::Unknown } else { Kind::Gone }
                }
                _ => Kind::Unknown,
            },
            other => other,
        };
        self.kinds.insert(folder.to_string(), kind);
        kind
    }

    /// Whether the folder lists the name (with `core.ignorecase` in any capitals). None: it can't be read.
    fn has(&mut self, folder: &str, name: &str) -> Option<bool> {
        let fold = self.fold;
        self.names(folder)
            .map(|names| if fold { names.folded.contains(&name.to_lowercase()) } else { names.exact.contains(name) })
    }

    /// The names in the folder, by one reading for all questions. None: it can't be read.
    fn names(&mut self, folder: &str) -> Option<&Names> {
        if !self.names.contains_key(folder) {
            let at = self.directory.join(folder);
            let names = std::fs::read_dir(&at).and_then(|entries| {
                let exact = entries
                    .map(|entry| {
                        let name = entry?.file_name();
                        Ok(crate::same_names::listed(&at, &name.to_string_lossy(), self.composes).into_owned())
                    })
                    .collect::<std::io::Result<HashSet<String>>>()?;
                let folded =
                    if self.fold { exact.iter().map(|name| name.to_lowercase()).collect() } else { HashSet::new() };
                Ok(Names { exact, folded })
            });
            self.names.insert(folder.to_string(), names.ok());
        }
        self.names[folder].as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_gone_only_when_that_is_certain() {
        let folder = std::env::temp_dir().join(format!("sgd-rows-gone-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("there/Deep")).unwrap();
        std::fs::write(folder.join("there/One"), "1").unwrap();
        std::fs::write(folder.join("file"), "f").unwrap();
        let lack = |folders: &mut Folders<'_>, path: &str| matches!(folders.at(path), Found::Nothing);
        let mut plain = Folders::new(&folder, false, false);
        for path in ["two", "there/two", "there/Deep/x", "none/x", "none/deeper/x", "there/gr\u{f6}\u{df}e"] {
            assert!(lack(&mut plain, path), "{path}");
        }
        for path in ["file", "there/One", "there/Deep", "file/x", "file/deeper/x"] {
            assert!(!lack(&mut plain, path), "{path}");
        }
        let mut folding = Folders::new(&folder, true, false);
        for path in ["there/one", "THERE/One", "there/deep/x", "FILE"] {
            assert!(
                !lack(&mut folding, path) || path == "there/deep/x" && folder.join("there/deep").exists(),
                "{path}"
            );
        }
        assert!(lack(&mut folding, "there/two") && lack(&mut folding, "none/x"));
        let mut composing = Folders::new(&folder, false, true);
        assert!(lack(&mut composing, "there/two") && lack(&mut composing, "there/gr\u{f6}\u{df}e"));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("there", folder.join("link")).unwrap();
            let mut plain = Folders::new(&folder, false, false);
            assert!(!lack(&mut plain, "link/two") && !lack(&mut plain, "link/Deep/x") && !lack(&mut plain, "link"));
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// What libgit2 says of a file that the disk has under another spelling: only what is staged counts.
    #[test]
    fn a_file_under_another_spelling_is_not_deleted() {
        let path = "\u{e9}.txt".to_string();
        let row = |state| Row { path: Ok(path.clone()), state, staged: None };
        let mut known = Known::default();
        assert_eq!(known.corrected(row(Status::WT_DELETED)).state, Status::WT_DELETED);
        known.there.insert(path.clone());
        assert_eq!(known.corrected(row(Status::WT_DELETED)).state, Status::CURRENT);
        assert_eq!(known.corrected(row(Status::INDEX_NEW | Status::WT_DELETED)).state, Status::INDEX_NEW);
        assert_eq!(known.corrected(row(Status::CONFLICTED)).state, Status::CONFLICTED);
        known.changed.insert(path.clone(), Status::WT_TYPECHANGE);
        assert_eq!(known.corrected(row(Status::WT_DELETED)).state, Status::WT_TYPECHANGE);
    }
}
