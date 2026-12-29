//! Which files a search looks at, and where each one is read from: in the order of Git, by the bytes of the path.

use crate::cancel::invalid_argument;
use crate::index::IndexFile;
use crate::native::Lease;
use crate::native_ignore::{Ignore, Tracked};
use crate::process::unsupported_error;
use crate::{Git, RepositoryLocation};
use anyhow::Result;
use git2::{Oid, Repository};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};

pub(super) const OPERATION: &str = "search in files";

pub(super) enum What {
    /// The file in the working folder, if it is a plain file there.
    Disk,
    /// What the repository holds.
    Blob(Oid),
}

pub(super) enum Item {
    File { path: Vec<u8>, what: What },
    Unread { path: Vec<u8>, reason: String },
}

impl Item {
    fn path(&self) -> &[u8] {
        match self {
            Item::File { path, .. } | Item::Unread { path, .. } => path,
        }
    }
}

// -------------------------------------------------------------------------------------------------------------------
// The paths a search is limited to

/// Files and folders taken by their names (`:(literal)` paths); none: everything.
#[derive(Clone, Default)]
pub(super) struct Paths(Vec<(Vec<u8>, bool)>);

impl Paths {
    pub(super) fn of(requested: &[String]) -> Result<Paths> {
        let mut paths = Vec::new();
        for requested in requested {
            let text = if cfg!(windows) { requested.replace('\\', "/") } else { requested.clone() };
            if text.starts_with('/') || std::path::Path::new(&text).is_absolute() {
                return Err(invalid_argument(format!("\"{requested}\" is not a path from the top of the repository")));
            }
            let mut parts = Vec::new();
            for part in text.split('/') {
                match part {
                    "" | "." => {}
                    ".." => {
                        if parts.pop().is_none() {
                            return Err(invalid_argument(format!("\"{requested}\" is outside the repository")));
                        }
                    }
                    part => parts.push(part),
                }
            }
            if parts.is_empty() {
                return Ok(Paths::default());
            }
            paths.push((parts.join("/").into_bytes(), text.ends_with('/')));
        }
        Ok(Paths(paths))
    }

    /// The same with every accent in one piece, where names count so (`same_names::composes`): the names of the disk and
    /// of the index have them so, and a name that was copied from a Mac's Finder has not.
    pub(super) fn in_one_piece(self, composes: bool) -> Paths {
        let whole = |path: Vec<u8>| match std::str::from_utf8(&path) {
            Ok(text) => crate::same_names::typed(text, composes, |_| false).into_owned().into_bytes(),
            Err(_) => path,
        };
        Paths(self.0.into_iter().map(|(path, folder)| (whole(path), folder)).collect())
    }

    pub(super) fn holds(&self, path: &[u8]) -> bool {
        self.0.is_empty()
            || self.0.iter().any(|(wanted, folder)| below(path, wanted) || (!folder && path == wanted.as_slice()))
    }

    /// Whether the folder `folder` can hold a file that is wanted.
    fn reaches_into(&self, folder: &[u8]) -> bool {
        self.0.is_empty()
            || self.0.iter().any(|(wanted, _)| wanted == folder || below(wanted, folder) || below(folder, wanted))
    }

    /// The folders and files a walk has to start at: none below another. None for everything, and where a name is
    /// not text.
    fn roots(&self) -> Option<Vec<String>> {
        let mut names: Vec<&str> =
            self.0.iter().map(|(wanted, _)| std::str::from_utf8(wanted).ok()).collect::<Option<_>>()?;
        names.sort_unstable();
        names.dedup();
        let roots = names.iter().filter(|name| !names.iter().any(|other| below(name.as_bytes(), other.as_bytes())));
        let roots: Vec<String> = roots.map(|name| name.to_string()).collect();
        (!roots.is_empty()).then_some(roots)
    }
}

/// Whether `path` is below the folder `folder`.
fn below(path: &[u8], folder: &[u8]) -> bool {
    path.len() > folder.len() && path[folder.len()] == b'/' && path.starts_with(folder)
}

// -------------------------------------------------------------------------------------------------------------------
// The files of the index

/// What the index is asked about.
#[derive(Clone, Copy)]
pub(super) enum Listing {
    /// The files of the working folder, as `git grep`.
    Checkout,
    /// What is staged, as `git grep --cached`.
    Staged,
}

#[derive(Default)]
pub(super) struct Listed {
    /// In the order of the index.
    pub(super) items: Vec<Item>,
    /// Files that are left out because they are outside the checkout.
    pub(super) outside: usize,
    pub(super) submodules: usize,
}

/// The files of the index.
pub(super) fn of_index(
    repo: &Repository,
    index: &IndexFile,
    listing: Listing,
    present: &HashSet<usize>,
    paths: &Paths,
) -> Listed {
    let names = entry_names(repo, index);
    let Listed { mut items, mut outside, mut submodules } = Listed::default();
    let mut place = 0;
    while place < index.entries.len() {
        // The stages of one path stand together. (Two names that are not text can read the same, so the bytes count.)
        let first = &index.entries[place];
        let stages = index.entries[place..].iter().zip(&names[place..]);
        let after =
            place + stages.take_while(|(entry, name)| entry.path == first.path && **name == names[place]).count();
        let after = after.max(place + 1);
        let here = place;
        place = after;
        let group = &index.entries[here..after];
        if !group.iter().any(|entry| entry.is_regular_file()) {
            let is_submodule = group.iter().any(|entry| entry.mode == 0o160000);
            submodules += usize::from(is_submodule && paths.reaches_into(first.path.as_bytes()));
            continue;
        }
        let Some(name) = names[here].as_ref().map(|name| name.to_vec()) else {
            let reason = "its name is not valid text and could not be read".to_string();
            items.push(Item::Unread { path: first.path.clone().into_bytes(), reason });
            continue;
        };
        if !paths.holds(&name) {
            continue;
        }
        let blob = |name: Vec<u8>| match index.oid(first) {
            Ok(id) => Item::File { path: name, what: What::Blob(id) },
            Err(error) => Item::Unread { path: name, reason: error.message().to_string() },
        };
        match listing {
            Listing::Staged => {
                if first.stage == 0 && !first.intent_to_add {
                    items.push(blob(name));
                }
            }
            Listing::Checkout if first.stage != 0 => items.push(Item::File { path: name, what: What::Disk }),
            Listing::Checkout => {
                if first.skip_worktree && !present.contains(&here) {
                    outside += 1;
                } else if first.assume_valid {
                    // (the file is taken to be as the index says, even when it is not)
                    items.push(blob(name));
                } else {
                    items.push(Item::File { path: name, what: What::Disk });
                }
            }
        }
    }
    Listed { items, outside, submodules }
}

/// The name of each entry as bytes, in the order of the entries. The index that was read keeps a name that is not
/// text only with U+FFFD in it: its bytes come from libgit2's reading of the same file, which has the same order.
/// None where they could not be had.
fn entry_names<'a>(repo: &Repository, index: &'a IndexFile) -> Vec<Option<Cow<'a, [u8]>>> {
    let mut raw: HashMap<(String, u8), VecDeque<Vec<u8>>> = HashMap::new();
    if index.entries.iter().any(|entry| entry.invalid_text)
        && let Ok(index) = repo.index()
    {
        for entry in index.iter() {
            if std::str::from_utf8(&entry.path).is_err() {
                let stage = ((entry.flags >> 12) & 3) as u8;
                raw.entry((String::from_utf8_lossy(&entry.path).into_owned(), stage))
                    .or_default()
                    .push_back(entry.path);
            }
        }
    }
    index
        .entries
        .iter()
        .map(|entry| match entry.invalid_text {
            false => Some(Cow::Borrowed(entry.path.as_bytes())),
            true => raw.get_mut(&(entry.path.clone(), entry.stage)).and_then(VecDeque::pop_front).map(Cow::Owned),
        })
        .collect()
}

// -------------------------------------------------------------------------------------------------------------------
// New files

/// The files of the working folder that are not in the index and not ignored, as `git grep --untracked` finds them, in
/// the order of their paths.
pub(super) fn untracked(
    git: &Git,
    location: &RepositoryLocation,
    repo: &Repository,
    config: &git2::Config,
    index: Option<&IndexFile>,
    paths: &Paths,
    threads: usize,
) -> Result<Vec<Item>> {
    let declined = |why: crate::process::Decline| unsupported_error(OPERATION, why.reason().to_string());
    let worktree = location.worktree_path.as_deref().expect("a search of new files has a working folder");
    let xdg = git.standard_ignore_file().map_err(declined)?;
    let ignore = Ignore::new(config, xdg, &location.common_directory, worktree).map_err(declined)?;
    let ignore = ignore.with_left_out(repo, index);
    // (the walk is told of no tracked file: then it passes by what Git passes by here, a nested repository too)
    let fold = crate::native::config_bool(config, "core.ignorecase").unwrap_or(false);
    let nothing = Tracked::new(None, fold).naming_closed_folders();
    let scoped = match paths.roots() {
        Some(roots) => ignore.walk_scoped(&nothing, threads, &roots).map_err(declined)?,
        None => None,
    };
    let walked = match scoped {
        Some(walked) => walked,
        None => ignore.walk(&nothing, threads).map_err(declined)?,
    };
    // The tracked names that are not text, those of links and submodules too: the walk names each of them as one it can't
    // open. (Where a folder has taken the place of such a file, the walk names that folder, and rightly.)
    let entries = index.map(|index| index.entries.as_slice()).unwrap_or_default();
    let mut not_text: HashMap<String, usize> = HashMap::new();
    if entries.iter().any(|entry| entry.invalid_text) {
        let names = index.map(|index| entry_names(repo, index)).unwrap_or_default();
        let odd = entries.iter().zip(names).filter(|(entry, _)| entry.invalid_text);
        // (each name once, whatever its stages)
        let odd: HashSet<(Vec<u8>, bool)> =
            odd.filter_map(|(entry, name)| Some((name?.into_owned(), entry.mode == 0o160000))).collect();
        for (name, is_submodule) in odd {
            let on_disk = crate::paths::from_bytes(&name).map(|name| std::fs::symlink_metadata(worktree.join(name)));
            if on_disk.is_some_and(|found| found.is_ok_and(|found| found.is_dir() == is_submodule)) {
                *not_text.entry(String::from_utf8_lossy(&name).into_owned()).or_default() += 1;
            }
        }
    }
    // (such a name stands in the index with U+FFFD in it, and out of order)
    let names: Option<HashSet<&str>> = entries
        .iter()
        .any(|entry| entry.invalid_text)
        .then(|| entries.iter().filter(|entry| !entry.invalid_text).map(|entry| entry.path.as_str()).collect());
    let tracked = |path: &str| match &names {
        Some(names) => names.contains(path),
        None => entries.binary_search_by(|entry| entry.path.as_str().cmp(path)).is_ok(),
    };
    // With `core.ignorecase` a tracked file can stand on the disk in other capitals. Where the disk finds it by its
    // tracked name too, it is searched by that name and is no new file.
    let on_disk: HashSet<&str> = if fold { walked.files.iter().map(String::as_str).collect() } else { HashSet::new() };
    let in_other_capitals = |path: &str| {
        let place = index.filter(|_| fold).and_then(|index| index.place_in_any_capitals(path));
        place.is_some_and(|place| {
            let name = entries[place].path.as_str();
            !on_disk.contains(name) && std::fs::symlink_metadata(worktree.join(name)).is_ok()
        })
    };
    let new = walked.files.iter().filter(|path| paths.holds(path.as_bytes()));
    let mut items: Vec<Item> = new
        .filter(|path| !tracked(path) && !in_other_capitals(path))
        .map(|path| Item::File { path: path.as_bytes().to_vec(), what: What::Disk })
        .collect();
    // (links to folders are not searched by Git either; a name that is not text cannot be opened by the walk's answer)
    for (path, reason) in walked.unread {
        if reason != crate::native::NOT_TEXT || !paths.holds(path.as_bytes()) {
            continue;
        }
        match not_text.get_mut(path.as_str()) {
            // (it is a tracked file, which is searched)
            Some(left) if *left > 0 => *left -= 1,
            _ => items.push(Item::Unread { path: path.into_bytes(), reason }),
        }
    }
    for (path, reason) in walked.closed {
        if paths.reaches_into(path.as_bytes()) {
            items.push(Item::Unread { path: path.into_bytes(), reason });
        }
    }
    items.sort_by(|a, b| a.path().cmp(b.path()));
    Ok(items)
}

/// Both lists, each in the order of its paths, as one.
pub(super) fn merged(tracked: Vec<Item>, new: Vec<Item>) -> Vec<Item> {
    let mut all = Vec::with_capacity(tracked.len() + new.len());
    let mut new = new.into_iter().peekable();
    for item in tracked {
        while new.peek().is_some_and(|other| other.path() < item.path()) {
            all.extend(new.next());
        }
        all.push(item);
    }
    all.extend(new);
    all
}

// -------------------------------------------------------------------------------------------------------------------
// The files of a commit

/// An entry of a tree: its name, id and mode.
type Entry = (Vec<u8>, Oid, i32);

/// The files of a tree, read folder by folder as they are asked for.
pub(super) struct TreeFiles<'a> {
    lease: Lease<'a>,
    /// For each folder that is open: its path with a `/` at the end, and the entries that are left.
    open: Vec<(Vec<u8>, std::vec::IntoIter<Entry>)>,
    paths: Paths,
}

/// A folder deeper than this is no folder of a real repository.
const MAX_FOLDERS: usize = 4096;

impl<'a> TreeFiles<'a> {
    pub(super) fn new(lease: Lease<'a>, tree: Oid, paths: Paths) -> Result<TreeFiles<'a>, String> {
        let entries = entries(lease.repository(), tree)?;
        Ok(TreeFiles { lease, open: vec![(Vec::new(), entries.into_iter())], paths })
    }
}

fn entries(repo: &Repository, tree: Oid) -> Result<Vec<Entry>, String> {
    let tree = repo.find_tree(tree).map_err(|error| error.message().to_string())?;
    Ok(tree.iter().map(|entry| (entry.name_bytes().to_vec(), entry.id(), entry.filemode())).collect())
}

impl TreeFiles<'_> {
    /// The next file; None at the end, and when `stopped` says so. (It is asked at every step: folders can go on and on
    /// without a file.)
    pub(super) fn next(&mut self, stopped: &dyn Fn() -> bool) -> Option<Item> {
        while !stopped() {
            let (folder, entries) = self.open.last_mut()?;
            let Some((name, id, mode)) = entries.next() else {
                self.open.pop();
                continue;
            };
            let mut path = folder.clone();
            path.extend_from_slice(&name);
            match mode & 0o170000 {
                0o040000 => {
                    if !self.paths.reaches_into(&path) {
                        continue;
                    }
                    if self.open.len() >= MAX_FOLDERS {
                        return Some(Item::Unread { path, reason: "its folders are too deep".to_string() });
                    }
                    match self::entries(self.lease.repository(), id) {
                        Ok(entries) => {
                            path.push(b'/');
                            self.open.push((path, entries.into_iter()));
                        }
                        Err(reason) => return Some(Item::Unread { path, reason }),
                    }
                }
                0o100000 if self.paths.holds(&path) => return Some(Item::File { path, what: What::Blob(id) }),
                // (links and submodules are not searched)
                _ => {}
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::Paths;

    #[test]
    fn a_folder_that_is_typed_in_pieces_counts_in_one_piece_on_a_mac() {
        let typed = || Paths::of(&["cafe\u{301}/menu/".to_string()]).unwrap();
        let (whole, pieces) = ("caf\u{e9}/menu/a.txt".as_bytes(), "cafe\u{301}/menu/a.txt".as_bytes());
        let on_a_mac = typed().in_one_piece(true);
        assert!(on_a_mac.holds(whole) && !on_a_mac.holds(pieces));
        let elsewhere = typed().in_one_piece(false);
        assert!(elsewhere.holds(pieces) && !elsewhere.holds(whole));
    }
}
