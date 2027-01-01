//! What the status knows about tracked files without a question to libgit2: what is staged, which plain files are gone, and
//! where the executable bit is another one or a link and a plain file changed places. (libgit2 is asked by name about the
//! rest, which costs it much more for each file than the walk; `native_walk_tests` compares the answers with those of its
//! scan and with Git's.)

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use git2::{Delta, DiffOptions, Oid, Repository, Status};

use crate::cache_tree::{Node, Nodes};
use crate::errors::{Decline, OrDecline};
use crate::index::{IndexEntry, IndexFile};
use crate::native_incremental::Scope;
use crate::native_write::path_rules::is_invalid_name;

/// A path that differs between HEAD's tree and the index.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Staged {
    pub how: Delta,
    /// The blob in HEAD's tree, and the one in the index.
    pub old: Oid,
    pub new: Oid,
    /// The mode in HEAD's tree (0 when it is not there), where the comparison was our own. Looking a path up in the tree
    /// reads each large folder on its way again: 40,000 times that was 3 seconds.
    pub old_mode: Option<u32>,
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
        let staged =
            staged.map(|d| Staged { how: d.status(), old: d.old_file().id(), new: d.new_file().id(), old_mode: None });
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
    /// file in the place of a link (another type), a file that is there under another name only (deleted). Nobody reads these. And
    /// the submodules with another commit than the recorded one.
    pub changed: HashMap<String, Status>,
    /// Tracked files that are there, although no folder lists their names: the disk takes another spelling of the letters for
    /// the same (`Tracked::meet_by_name`). libgit2 calls them deleted.
    pub there: HashSet<String>,
}

impl Known {
    /// The rows of the paths `asked` does not cover. (One can be without a change, as a row of `corrected`.)
    pub(crate) fn rows(&self, asked: &Scope) -> Vec<Row> {
        self.rows_where(|path| !asked.covers(path))
    }

    /// What is staged under a name that `asked` covers only by its other capitals, and that `answered` has no row of: the disk
    /// lists `Readme`, HEAD has it, and the index has `README`. libgit2 is asked about the name of the index then.
    /// (`both_halves_of_a_staged_rename_in_capitals_are_shown`)
    pub(crate) fn staged_in_other_capitals(&self, asked: &Scope, answered: &[Row]) -> Vec<Row> {
        let Some(is_left_out) = asked.covers_by_other_capitals() else { return Vec::new() };
        if !self.staged.keys().any(|path| is_left_out(path)) {
            return Vec::new();
        }
        let answered: HashSet<&str> = answered.iter().filter_map(|row| row.path.as_deref().ok()).collect();
        self.rows_where(|path| self.staged.contains_key(path) && is_left_out(path) && !answered.contains(path))
    }

    fn rows_where(&self, is_wanted: impl Fn(&str) -> bool) -> Vec<Row> {
        if self.gone.is_empty() && self.changed.is_empty() {
            let mut rows = Vec::with_capacity(self.staged.len());
            rows.extend(self.staged.iter().filter(|(path, _)| is_wanted(path)).map(|(path, staged)| Row {
                path: Ok(path.clone()),
                state: staged.status().unwrap_or(Status::CURRENT),
                staged: Some(*staged),
            }));
            return rows;
        }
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
            .filter(|(path, _)| is_wanted(path))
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
            let staged = Staged { how: Delta::Added, old: crate::object_id::zero_beside(new), new, old_mode: Some(0) };
            rows.push(Row { path: Ok(entry.path.clone()), state: Status::INDEX_NEW, staged: Some(staged) });
        }
    }
    Ok(rows)
}

/// Whether the comparison of HEAD's tree with the index may skip the folders whose tree the index remembers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Trees {
    /// For what is shown, as `git status` does it (gitformat-index, "Cache tree"). When another program has written a wrong one,
    /// what is staged in that folder is not seen, by Git neither.
    Remembered,
    /// For what decides about a write: each folder is compared.
    Read,
}

#[cfg(test)]
thread_local! {
    /// How many trees of HEAD the comparisons of this thread have read.
    pub(crate) static TREES_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn note_a_tree() {
    #[cfg(test)]
    TREES_READ.set(TREES_READ.get() + 1);
}

/// Everything that differs between HEAD's tree and the index. None when a name is not text.
pub(crate) fn staged(
    repo: &Repository,
    index: &IndexFile,
    tip: Option<Oid>,
    trees: Trees,
) -> Result<Option<BTreeMap<String, Staged>>, Decline> {
    if let Some(found) = compared(repo, index, tip, trees)? {
        return Ok(Some(found.into_iter().collect()));
    }
    let diff = index_against_head(repo, tip)?;
    let mut found = BTreeMap::new();
    for delta in diff.deltas() {
        let (old, new) = (delta.old_file(), delta.new_file());
        let Some(path) = new.path_bytes().or(old.path_bytes()).and_then(|path| std::str::from_utf8(path).ok()) else {
            return Ok(None);
        };
        if delta.status() == Delta::Deleted {
            refuse_invalid(path)?;
        }
        found.insert(path.to_string(), Staged { how: delta.status(), old: old.id(), new: new.id(), old_mode: None });
    }
    Ok(Some(found))
}

/// Refuses an invalid name of HEAD before it is a row. (Asked for what the index lacks. The index has no such name: who reads it
/// refuses it.)
pub(crate) fn refuse_invalid(name_of_head: &str) -> Result<(), Decline> {
    if is_invalid_name(name_of_head.as_bytes(), cfg!(windows)) {
        let name = name_of_head.escape_debug();
        return Err(Decline::new(format!("the last commit has a file with an invalid name, '{name}'")));
    }
    Ok(())
}

/// [`staged`] from the entries that were read already, with the answers of libgit2's comparison (`native_walk_tests`), which
/// would read the index a second time. None: libgit2 is to answer. That is when a name is not text, a file is in conflict,
/// or the entries of the index or of a folder are not in Git's order.
pub(crate) fn compared(
    repo: &Repository,
    index: &IndexFile,
    tip: Option<Oid>,
    trees: Trees,
) -> Result<Option<Vec<(String, Staged)>>, Decline> {
    // (what libgit2 finds when it reads the file)
    if !index.is_whole {
        return Err(Decline::new(crate::native_write::WRONG_CHECKSUM));
    }
    let entries = &index.entries;
    if entries.iter().any(|entry| entry.stage != 0 || entry.invalid_text)
        || !entries.is_sorted_by(|a, b| a.path.as_bytes() < b.path.as_bytes())
    {
        return Ok(None);
    }
    let failed = "the index could not be compared with HEAD";
    /// A folder of HEAD that is being gone through.
    struct Folder<'a> {
        tree: git2::Tree<'a>,
        /// Its path with the last slash.
        path: String,
        /// The next entry of the tree, and the end of the folder's entries in the index.
        next: usize,
        end: usize,
        /// What the index remembers of it, and how many of its folders were met.
        node: Option<Node<'a>>,
        folders: usize,
    }
    let nodes = if trees == Trees::Remembered { index.remembered_trees() } else { None };
    // Only for a folder whose number of entries is the one the index has there. The root itself is always read: Git compares when
    // a root is remembered without its folders (`native_wrong_tree_cache`), and its own tree is only one.
    let is_remembered = |node: Node<'_>, tree: Oid, from: usize, to: usize| {
        usize::try_from(node.entries()).is_ok_and(|count| count == to - from) && node.id() == tree.as_bytes()
    };
    let mut found: Vec<(String, Staged)> = Vec::new();
    let mut at = 0;
    let added = |entry: &IndexEntry, found: &mut Vec<(String, Staged)>| -> Result<(), Decline> {
        // (libgit2 does not name one that is marked assume-unchanged: `additions_left_out` does)
        if !entry.assume_valid {
            let new = index.oid(entry).or_decline(failed)?;
            let staged = Staged { how: Delta::Added, old: crate::object_id::zero_beside(new), new, old_mode: Some(0) };
            found.push((entry.path.clone(), staged));
        }
        Ok(())
    };
    // (a list and no recursion: no depth of folders is too much)
    let mut open: Vec<Folder<'_>> = Vec::new();
    if let Some(tip) = tip {
        let tree = repo.find_commit(tip).and_then(|c| c.tree()).or_decline("HEAD's tree cannot be read")?;
        note_a_tree();
        let node = nodes.as_ref().map(Nodes::root);
        open.push(Folder { tree, path: String::new(), next: 0, end: entries.len(), node, folders: 0 });
    }
    while let Some(folder) = open.last_mut() {
        let Some(item) = folder.tree.get(folder.next) else {
            for entry in &entries[at..folder.end] {
                added(entry, &mut found)?;
            }
            at = folder.end;
            open.pop();
            continue;
        };
        let Ok(name) = std::str::from_utf8(item.name_bytes()) else { return Ok(None) };
        let is_folder = item.filemode() == 0o040000;
        if folder.next > 0
            && folder.tree.get(folder.next - 1).is_none_or(|before| {
                let before_is_folder = before.filemode() == 0o040000;
                in_order(before.name_bytes(), before_is_folder, name.as_bytes(), is_folder) != Ordering::Less
            })
        {
            return Ok(None);
        }
        folder.next += 1;
        // what is in the index before it is not in HEAD
        let here = folder.path.len();
        let mut order = Ordering::Greater;
        while at < folder.end {
            order = in_order(name.as_bytes(), is_folder, &entries[at].path.as_bytes()[here..], false);
            // (the entries of a folder come after the folder's own name with its slash)
            if is_folder && entries[at].path[here..].strip_prefix(name).is_some_and(|rest| rest.starts_with('/')) {
                order = Ordering::Equal;
            }
            if order != Ordering::Greater {
                break;
            }
            added(&entries[at], &mut found)?;
            at += 1;
        }
        let there = at < folder.end && order == Ordering::Equal;
        if is_folder {
            let path = [&folder.path, name, "/"].concat();
            let end = match there {
                true => at + entries[at..folder.end].partition_point(|entry| entry.path.starts_with(&path)),
                false => at,
            };
            let node = folder.node.and_then(|node| node.child(name.as_bytes(), folder.folders));
            folder.folders += 1;
            if there && node.is_some_and(|node| is_remembered(node, item.id(), at, end)) {
                at = end;
                continue;
            }
            let tree = repo.find_tree(item.id()).or_decline(failed)?;
            note_a_tree();
            drop(item);
            open.push(Folder { tree, path, next: 0, end, node, folders: 0 });
            continue;
        }
        let old = item.id();
        if !there {
            let staged = Staged {
                how: Delta::Deleted,
                old,
                new: crate::object_id::zero_beside(old),
                old_mode: Some(item.filemode() as u32),
            };
            let path = [&folder.path, name].concat();
            refuse_invalid(&path)?;
            found.push((path, staged));
            continue;
        }
        let entry = &entries[at];
        at += 1;
        let new = index.oid(entry).or_decline(failed)?;
        let mode = item.filemode() as u32;
        const KIND: u32 = 0o170000;
        let how = if mode & KIND != entry.mode & KIND {
            Delta::Typechange
        } else if old == new && mode == entry.mode && !old.is_zero() {
            continue;
        } else {
            Delta::Modified
        };
        found.push((entry.path.clone(), Staged { how, old, new, old_mode: Some(mode) }));
    }
    // (HEAD is unborn)
    for entry in &entries[at..] {
        added(entry, &mut found)?;
    }
    Ok(Some(found))
}

/// The order of two names of one folder in Git's trees and, with whole paths, in its index: a folder counts with a slash.
fn in_order(a: &[u8], a_is_folder: bool, b: &[u8], b_is_folder: bool) -> Ordering {
    let common = a.len().min(b.len());
    let after = |name: &[u8], is_folder: bool| name.get(common).copied().or(is_folder.then_some(b'/'));
    a[..common]
        .cmp(&b[..common])
        .then_with(|| after(a, a_is_folder).cmp(&after(b, b_is_folder)))
        .then_with(|| a.len().cmp(&b.len()))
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
                Ok(there) if self.is_spelled_otherwise(path) => Found::OtherSpelling(there),
                _ => Found::Unknown,
            },
        }
    }

    /// Whether a part of the path, the name of the file or of a folder above it, is not in the list of its folder.
    fn is_spelled_otherwise(&mut self, path: &str) -> bool {
        let ends = path.match_indices('/').map(|(at, _)| at).chain([path.len()]);
        ends.map(|end| path[..end].rsplit_once('/').unwrap_or(("", &path[..end]))).any(|(folder, name)| {
            !name.is_ascii() && self.names(folder).is_some_and(|names| !names.exact.contains(name))
        })
    }

    fn kind(&mut self, folder: &str) -> Kind {
        if let Some(known) = self.kinds.get(folder) {
            return *known;
        }
        // up to the nearest folder that is known, then down again (no function that calls itself: a path has any depth)
        let mut unknown = Vec::new();
        let mut at = folder;
        let mut kind = loop {
            if at.is_empty() {
                break Kind::Folder;
            }
            if let Some(known) = self.kinds.get(at) {
                break *known;
            }
            unknown.push(at);
            at = at.rsplit_once('/').map_or("", |(parent, _)| parent);
        };
        for folder in unknown.into_iter().rev() {
            kind = self.kind_in(folder, kind);
            self.kinds.insert(folder.to_string(), kind);
        }
        kind
    }

    /// What `folder` is, when the folder it lies in is `above`.
    fn kind_in(&mut self, folder: &str, above: Kind) -> Kind {
        let (parent, name) = folder.rsplit_once('/').unwrap_or(("", folder));
        match above {
            Kind::Folder => match std::fs::symlink_metadata(self.directory.join(folder)) {
                Ok(found) if found.is_dir() => Kind::Folder,
                Err(error) if crate::not_there::is_missing(&error) => {
                    // (where the disk tells capitals apart, the folder can be there under another spelling)
                    if self.fold && self.has(parent, name) != Some(false) { Kind::Unknown } else { Kind::Gone }
                }
                _ => Kind::Unknown,
            },
            other => other,
        }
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

#[cfg(test)]
mod against_head_tests {
    use super::*;
    use crate::object_id::Format;

    /// The own comparison answers as libgit2's, over trees and indexes made by chance: names that sort before and after a
    /// slash, files in the place of folders, links, submodules, modes, marked entries, HEAD unborn.
    #[test]
    fn the_index_against_head_is_what_libgit2_says() {
        let top = std::env::temp_dir().join(format!("simplegit-core-tests-against-head-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut chance = |below: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % below
        };
        let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
        let mut read_with = [0, 0];
        for ids in [Format::Sha1, Format::Sha256] {
            let repo = Repository::init(top.join(format!("{ids:?}"))).unwrap();
            repo.set_empty_object_format(ids.to_git2()).unwrap();
            let file = repo.path().join("index");
            let blobs: Vec<Oid> = (0..3u8).map(|n| repo.blob(&[n]).unwrap()).collect();
            let who = git2::Signature::now("a", "a@example.invalid").unwrap();
            for round in 0..1000 {
                let mut index = ids.new_index().unwrap();
                let mut some = |index: &mut git2::Index, how_many: u64, marks: bool| {
                    for _ in 0..how_many {
                        let parts = ["a", "a-b", "a.b", "a0", "b", "\u{e9}"];
                        let depth = 1 + chance(3);
                        let path: Vec<&str> = (0..depth).map(|_| parts[chance(6) as usize]).collect();
                        let mode = [0o100644, 0o100644, 0o100755, 0o120000, 0o160000][chance(5) as usize];
                        let mark = if marks { chance(8) } else { 9 };
                        let entry = git2::IndexEntry {
                            ctime: git2::IndexTime::new(0, 0),
                            mtime: git2::IndexTime::new(0, 0),
                            dev: 0,
                            ino: 0,
                            mode,
                            uid: 0,
                            gid: 0,
                            file_size: 0,
                            id: blobs[chance(3) as usize],
                            flags: if mark == 0 { 0x8000 } else { 0 },
                            flags_extended: [0, 1 << 14, 1 << 13]
                                [if mark == 1 || mark == 2 { mark as usize } else { 0 }],
                            path: path.join("/").into_bytes(),
                        };
                        index.add(&entry).unwrap();
                    }
                };
                some(&mut index, 12, false);
                let tip = (round % 10 != 0).then(|| {
                    let tree = index.write_tree_to(&repo).unwrap();
                    repo.commit(None, &who, &who, "m", &repo.find_tree(tree).unwrap(), &[]).unwrap()
                });
                let gone = chance_of(&index, round);
                for path in gone {
                    index.remove(Path::new(std::str::from_utf8(&path).unwrap()), 0).unwrap();
                }
                some(&mut index, (round % 7) as u64, true);
                let _ = std::fs::remove_file(&file);
                let mut kept = ids.open_index(&file).unwrap();
                for entry in index.iter() {
                    kept.add(&entry).unwrap();
                }
                kept.write().unwrap();
                let read = crate::index::read_index(&file, ids).unwrap();
                let show = |found: Vec<(String, Staged)>| -> Vec<String> {
                    found.iter().map(|(path, s)| format!("{path} {:?} {} {}", s.how, s.old, s.new)).collect()
                };
                let before = TREES_READ.get();
                let ours = compared(&repo, &read, tip, Trees::Read).unwrap().unwrap();
                read_with[0] += TREES_READ.get() - before;
                let head = tip.map(|tip| repo.find_commit(tip).unwrap().tree().unwrap());
                for (path, staged) in &ours {
                    let there = head.as_ref().and_then(|tree| tree.get_path(Path::new(path)).ok());
                    // (a folder of that name is no file)
                    let mode = there.map_or(0, |entry| entry.filemode() as u32);
                    assert_eq!(staged.old_mode, Some(if mode == 0o040000 { 0 } else { mode }), "{path}");
                }
                let ours = show(ours);
                let mut theirs = Vec::new();
                for delta in index_against_head(&repo, tip).unwrap().deltas() {
                    let (old, new) = (delta.old_file(), delta.new_file());
                    let path = String::from_utf8(new.path_bytes().unwrap().to_vec()).unwrap();
                    *kinds.entry(format!("{:?}", delta.status())).or_default() += 1;
                    theirs.push((path, Staged { how: delta.status(), old: old.id(), new: new.id(), old_mode: None }));
                }
                assert_eq!(ours, show(theirs), "{ids:?}, round {round}");

                // the same entries, and the index remembers all their trees, or not those of the entries that were put anew
                let mut kept = ids.open_index(&file).unwrap();
                kept.write_tree_to(&repo).unwrap();
                if round % 3 != 0 {
                    let entries: Vec<_> = kept.iter().skip(round % 4).step_by(5).collect();
                    for entry in entries {
                        kept.remove(Path::new(std::str::from_utf8(&entry.path).unwrap()), 0).unwrap();
                        kept.add(&entry).unwrap();
                    }
                }
                kept.write().unwrap();
                let read = crate::index::read_index(&file, ids).unwrap();
                assert!(read.remembered_trees().is_some(), "{ids:?}, round {round}");
                let before = TREES_READ.get();
                let remembered = compared(&repo, &read, tip, Trees::Remembered).unwrap().unwrap();
                read_with[1] += TREES_READ.get() - before;
                assert_eq!(show(remembered), ours, "{ids:?}, round {round}, with the trees");
            }
        }
        assert!(kinds.len() == 4 && kinds.values().all(|n| *n > 100), "{kinds:?}");
        assert!(read_with[1] < read_with[0], "trees of HEAD that were read: {read_with:?}");
        let _ = std::fs::remove_dir_all(&top);
    }

    /// Some of the entries: which ones, the round says.
    fn chance_of(index: &git2::Index, round: usize) -> Vec<Vec<u8>> {
        let every = 2 + round % 5;
        index
            .iter()
            .enumerate()
            .filter(|(at, _)| (at + round).is_multiple_of(every))
            .map(|(_, entry)| entry.path)
            .collect()
    }

    /// An index whose checksum is wrong is not read here either, one without a checksum is.
    #[test]
    fn a_damaged_index_is_not_compared() {
        let top = std::env::temp_dir().join(format!("simplegit-core-tests-against-damaged-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        let repo = Repository::init(&top).unwrap();
        std::fs::write(top.join("a"), "a").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("a")).unwrap();
        index.write().unwrap();
        let file = repo.path().join("index");
        let whole = std::fs::read(&file).unwrap();
        for (what, at, readable) in
            [("whole", None, true), ("a time", Some(20), false), ("the sum", Some(whole.len() - 1), false)]
        {
            let mut bytes = whole.clone();
            if let Some(at) = at {
                bytes[at] ^= 1;
            }
            std::fs::write(&file, &bytes).unwrap();
            let read = crate::index::read_index(&file, Format::Sha1).unwrap();
            for trees in [Trees::Read, Trees::Remembered] {
                assert_eq!(compared(&repo, &read, None, trees).is_ok(), readable, "{what}");
            }
        }
        let mut bytes = whole.clone();
        let sum = bytes.len() - 20;
        bytes[sum..].fill(0);
        std::fs::write(&file, &bytes).unwrap();
        let read = crate::index::read_index(&file, Format::Sha1).unwrap();
        assert!(compared(&repo, &read, None, Trees::Read).unwrap().is_some());
        let _ = std::fs::remove_dir_all(&top);
    }
}
