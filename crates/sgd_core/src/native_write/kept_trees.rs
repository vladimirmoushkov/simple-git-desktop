//! The trees that an operation reads. libgit2 keeps none of more than 4 KB: one with 100,000 names was taken out of its pack
//! and hashed again at every look, three times and more in one switch.

use crate::object_id::Format;
use git2::{Error, ObjectType, Odb, Oid, Repository, Tree};
use std::cell::{OnceCell, RefCell};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

pub(super) const GITLINK: u32 = 0o160000;
pub(super) const FOLDER: u32 = 0o040000;

/// Smaller ones libgit2 keeps itself.
const GREAT: usize = 4096;
/// From this size on, two trees are read on two threads.
const WORTH_A_THREAD: usize = 1 << 20;
/// The bytes of trees that are kept at most. The others are read as often as they are asked for.
const MOST: usize = 64 << 20;

thread_local! {
    static KEPT: RefCell<Option<Kept>> = const { RefCell::new(None) };
}

struct Kept {
    /// A tree that another repository lacks is not there because this one has it.
    objects: PathBuf,
    trees: HashMap<Oid, Rc<TreeText>>,
    size: usize,
}

/// While it lives, the great trees that this thread reads from the repository are kept.
pub(crate) struct Keeping {
    /// What was kept before, for another repository. None: this is a part of an operation that keeps them already.
    before: Option<Option<Kept>>,
    _of_this_thread: PhantomData<*const ()>,
}

pub(crate) fn keep(repo: &Repository) -> Keeping {
    let objects = repo.commondir();
    let is_kept = KEPT.with_borrow(|kept| kept.as_ref().is_some_and(|kept| kept.objects == objects));
    let new = || Kept { objects: objects.to_path_buf(), trees: HashMap::new(), size: 0 };
    Keeping { before: (!is_kept).then(|| KEPT.replace(Some(new()))), _of_this_thread: PhantomData }
}

impl Drop for Keeping {
    fn drop(&mut self) {
        if let Some(before) = self.before.take() {
            KEPT.set(before);
        }
    }
}

impl Kept {
    fn take(&mut self, id: Oid, tree: &Rc<TreeText>) {
        if tree.data.len() > GREAT {
            self.hold(id, tree);
        }
    }

    fn hold(&mut self, id: Oid, tree: &Rc<TreeText>) {
        let size = tree.data.len();
        if self.size + size <= MOST && !self.trees.contains_key(&id) {
            self.size += size;
            self.trees.insert(id, Rc::clone(tree));
        }
    }
}

/// Reads those of the trees that are very great, each on a thread of its own, for an operation that keeps them and needs them
/// all. Nothing is said of one that cannot be read: who asks for it reads it again, and has the error.
pub(crate) fn read_ahead(repo: &Repository, trees: &[Oid]) {
    let is_new = |id: &Oid| {
        KEPT.with_borrow(|kept| {
            kept.as_ref().is_some_and(|kept| kept.objects == repo.commondir() && !kept.trees.contains_key(id))
        })
    };
    let Ok(odb) = repo.odb() else { return };
    let (mut great, mut bytes): (Vec<Oid>, usize) = (Vec::new(), 0);
    for id in trees.iter().filter(|id| is_new(id)) {
        if let Ok((size @ WORTH_A_THREAD.., ObjectType::Tree)) = odb.read_header(*id)
            && !great.contains(id)
        {
            great.push(*id);
            bytes += size;
        }
    }
    // (one is read when it is asked for)
    if great.len() < 2 {
        return;
    }
    let objects = super::Objects::of(repo);
    let stop = AtomicBool::new(false);
    let read = |odb: &mut Option<Odb<'static>>, id: &Oid| -> Option<Vec<u8>> {
        Some(odb.as_ref()?.read(*id).ok()?.data().to_vec())
    };
    // (a tree is unpacked and hashed: that takes some times as long as to read a file of its size)
    let bytes = 4 * bytes as u64;
    let read = super::worktree_writer::parallel_sized(bytes, &great, &stop, || objects.open().ok(), read, &|| {}, 1);
    KEPT.with_borrow_mut(|kept| {
        let Some(kept) = kept else { return };
        for (id, data) in great.iter().zip(read) {
            if let Some(data) = data.flatten() {
                kept.take(*id, &Rc::new(TreeText::new(data, Format::of_id(*id))));
            }
        }
    });
}

/// Reads trees of any size for an operation that keeps them and needs them all: the calling thread begins, and others help when
/// the rest pays for them. As with [`read_ahead`] nothing is said of one that cannot be read. What is not kept any more (`MOST`),
/// or was not read because `is_cancelled` says so, is read when it is asked for.
pub(crate) fn read_many_ahead(repo: &Repository, mut trees: Vec<Oid>, is_cancelled: impl Fn() -> bool + Sync) {
    let room = KEPT.with_borrow(|kept| {
        let kept = kept.as_ref().filter(|kept| kept.objects == repo.commondir())?;
        let mut known = HashSet::new();
        trees.retain(|id| !kept.trees.contains_key(id) && known.insert(*id));
        Some(MOST - kept.size)
    });
    let Some(room) = room else { return };
    let objects = super::Objects::of(repo);
    let (stop, bytes) = (AtomicBool::new(false), AtomicUsize::new(0));
    let read = |odb: &mut Option<Odb<'_>>, id: &Oid| -> Option<Vec<u8>> {
        if is_cancelled() || bytes.load(Relaxed) > room {
            stop.store(true, Relaxed);
            return None;
        }
        let object = odb.as_ref()?.read(*id).ok()?;
        let tree = (object.kind() == ObjectType::Tree).then(|| object.data().to_vec())?;
        bytes.fetch_add(tree.len(), Relaxed);
        Some(tree)
    };
    let own = || objects.open().ok();
    let read = super::worktree_writer::parallel_lent(0, &trees, &stop, Some(repo.odb().ok()), own, read, &|| {}, 1);
    KEPT.with_borrow_mut(|kept| {
        let Some(kept) = kept else { return };
        for (id, data) in trees.iter().zip(read) {
            if let Some(data) = data.flatten() {
                kept.hold(*id, &Rc::new(TreeText::new(data, Format::of_id(*id))));
            }
        }
    });
}

/// The store of a repository, for its trees.
pub(crate) struct Trees<'r> {
    odb: Odb<'r>,
    objects: &'r Path,
}

impl<'r> Trees<'r> {
    pub fn of(repo: &'r Repository) -> Result<Trees<'r>, Error> {
        Ok(Trees { odb: repo.odb()?, objects: repo.commondir() })
    }

    /// The tree `id`; None for an object of another kind.
    pub fn read(&self, id: Oid) -> Result<Option<Rc<TreeText>>, Error> {
        let ours = |kept: &Kept| kept.objects == self.objects;
        let known = KEPT.with_borrow(|kept| kept.as_ref().filter(|kept| ours(kept))?.trees.get(&id).cloned());
        if known.is_some() {
            return Ok(known);
        }
        let object = self.odb.read(id)?;
        if object.kind() != ObjectType::Tree {
            return Ok(None);
        }
        let tree = Rc::new(TreeText::new(object.data().to_vec(), Format::of_id(id)));
        KEPT.with_borrow_mut(|kept| {
            if let Some(kept) = kept.as_mut().filter(|kept| ours(kept)) {
                kept.take(id, &tree);
            }
        });
        Ok(Some(tree))
    }
}

impl Trees<'_> {
    /// Stores a tree. An operation that keeps trees has it from here on: it is compared with the one before it next.
    pub fn write(&self, bytes: Vec<u8>) -> Result<Oid, Error> {
        let id = self.odb.write(ObjectType::Tree, &bytes)?;
        KEPT.with_borrow_mut(|kept| {
            if let Some(kept) = kept.as_mut().filter(|kept| kept.objects == self.objects) {
                kept.take(id, &Rc::new(TreeText::new(bytes, Format::of_id(id))));
            }
        });
        Ok(id)
    }
}

/// A tree that was read, as libgit2 has it when Git does not write such trees.
pub(crate) enum Folder<'r> {
    Text(Rc<TreeText>),
    Odd(Tree<'r>),
}

impl<'r> Folder<'r> {
    /// It fails where `Repository::find_tree` does.
    pub fn open(repo: &'r Repository, trees: &Trees<'_>, id: Oid) -> Result<Folder<'r>, Error> {
        match trees.read(id)?.filter(|tree| tree.places().is_some()) {
            Some(tree) => Ok(Folder::Text(tree)),
            None => repo.find_tree(id).map(Folder::Odd),
        }
    }

    /// The id and the mode at `name`.
    pub fn get(&self, name: &[u8]) -> Option<(Oid, u32)> {
        match self {
            Folder::Text(tree) => tree.get(name).and_then(|raw| Some((tree.ids.id_of(raw.id).ok()?, raw.mode))),
            Folder::Odd(tree) => tree.get_name_bytes(name).map(|entry| (entry.id(), entry.filemode().cast_unsigned())),
        }
    }

    /// The mode as it is written there, and the id at `name`.
    pub fn entry(&self, name: &[u8]) -> Option<(u32, Oid)> {
        match self {
            Folder::Text(tree) => tree.get(name)?.leaf(),
            Folder::Odd(tree) => tree.get_name_bytes(name).map(|e| (e.filemode_raw().cast_unsigned(), e.id())),
        }
    }

    /// Whether these are its bytes. (`false` is no answer for a tree that Git does not write.)
    pub fn is_text(&self, bytes: &[u8]) -> bool {
        matches!(self, Folder::Text(tree) if tree.data == bytes)
    }

    /// The names in their order, each with the tree that it has when it is a folder's.
    pub fn for_each(&self, mut take: impl FnMut(&[u8], Option<Oid>)) {
        match self {
            Folder::Text(tree) => tree.entries().into_iter().flatten().for_each(|raw| {
                take(raw.name, (raw.mode == FOLDER).then(|| tree.ids.id_of(raw.id).ok()).flatten());
            }),
            Folder::Odd(tree) => tree.iter().for_each(|entry| {
                take(entry.name_bytes(), (entry.kind() == Some(ObjectType::Tree)).then(|| entry.id()));
            }),
        }
    }
}

/// `id` when it is a tree that can be read, else the error of `Repository::find_tree`.
pub(crate) fn check(repo: &Repository, id: Oid) -> Result<Oid, Error> {
    Folder::open(repo, &Trees::of(repo)?, id).map(|_| id)
}

/// The bytes of a tree, and where its entries are.
pub(crate) struct TreeText {
    data: Vec<u8>,
    ids: Format,
    /// None when Git does not write a tree like this one.
    entries: OnceCell<Option<Vec<At>>>,
}

/// An entry: the mode, and where the name and the id begin.
#[derive(Clone, Copy)]
struct At {
    mode: u32,
    name: u32,
    id: u32,
}

/// An entry in the bytes of a tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Raw<'t> {
    pub mode: u32,
    pub name: &'t [u8],
    pub id: &'t [u8],
}

impl Raw<'_> {
    pub fn leaf(&self) -> Option<(u32, Oid)> {
        Some((self.mode, crate::object_id::of_cut_out(self.id)?))
    }

    /// The order of a tree: a folder's name counts with a slash behind it.
    pub fn order(&self, other: &Raw<'_>) -> Ordering {
        in_a_tree((self.name, self.mode == FOLDER), (other.name, other.mode == FOLDER))
            .then(self.name.len().cmp(&other.name.len()))
    }
}

/// The order of two names in a tree, each with whether it is a folder's.
pub(crate) fn in_a_tree(one: (&[u8], bool), other: (&[u8], bool)) -> Ordering {
    let shared = one.0.len().min(other.0.len());
    one.0[..shared].cmp(&other.0[..shared]).then_with(|| {
        let rest = |(name, is_folder): (&[u8], bool)| name.get(shared).copied().or(is_folder.then_some(b'/'));
        rest(one).cmp(&rest(other))
    })
}

impl TreeText {
    fn new(data: Vec<u8>, ids: Format) -> TreeText {
        TreeText { data, ids, entries: OnceCell::new() }
    }

    fn places(&self) -> Option<&Vec<At>> {
        self.entries.get_or_init(|| entries_of(&self.data, self.ids)).as_ref()
    }

    pub fn data(&self) -> &[u8] {
        &self.data
    }

    fn raw(&self, at: &At) -> Raw<'_> {
        let (name, id) = (at.name as usize, at.id as usize);
        Raw { mode: at.mode, name: &self.data[name..id - 1], id: &self.data[id..id + self.ids.raw_len()] }
    }

    /// The entries, for a tree whose modes, names and order are as Git writes them; None for every other one, whose reading
    /// is libgit2's to decide.
    pub fn entries(&self) -> Option<impl ExactSizeIterator<Item = Raw<'_>> + Clone> {
        Some(self.places()?.iter().map(|at| self.raw(at)))
    }

    /// The entry with this name, where [`TreeText::entries`] has an answer.
    pub fn get(&self, name: &[u8]) -> Option<Raw<'_>> {
        let entries = self.places()?;
        // (a file and a folder have different places)
        [false, true].into_iter().find_map(|is_folder| {
            let order = |at: &At| {
                let raw = self.raw(at);
                in_a_tree((raw.name, raw.mode == FOLDER), (name, is_folder))
            };
            let found = self.raw(&entries[entries.binary_search_by(order).ok()?]);
            (found.name == name).then_some(found)
        })
    }
}

/// The entries of a tree in the order of their names, each with the mode that Git reads.
#[derive(Clone, Default)]
pub(crate) struct ByName {
    tree: Option<Rc<TreeText>>,
    /// The places of the entries in that order, where it is not the tree's own.
    order: Option<Vec<u32>>,
}

impl ByName {
    /// `mode` says how Git reads the mode of an entry in a tree that Git does not write like that. (No name is there twice:
    /// libgit2 does not read such a tree.)
    pub fn of(folder: &Folder<'_>, mode: impl Fn(u32) -> u32) -> ByName {
        let tree = match folder {
            Folder::Text(tree) => Rc::clone(tree),
            Folder::Odd(tree) => {
                let named: BTreeMap<Vec<u8>, (u32, Oid)> = tree
                    .iter()
                    .map(|e| (e.name_bytes().to_vec(), (mode(e.filemode_raw().cast_unsigned()), e.id())))
                    .collect();
                let (mut data, mut entries) = (Vec::new(), Vec::new());
                for (name, (mode, id)) in named {
                    let start = data.len() as u32;
                    data.extend_from_slice(&name);
                    data.push(0);
                    entries.push(At { mode, name: start, id: data.len() as u32 });
                    data.extend_from_slice(id.as_bytes());
                }
                Rc::new(TreeText { data, ids: Format::of_id(tree.id()), entries: OnceCell::from(Some(entries)) })
            }
        };
        let entries = tree.places().map_or(&[][..], Vec::as_slice);
        let name = |at: &At| tree.raw(at).name;
        let order = (!entries.is_sorted_by(|a, b| name(a) < name(b))).then(|| {
            let mut order: Vec<u32> = (0..entries.len() as u32).collect();
            order.sort_by(|a, b| name(&entries[*a as usize]).cmp(name(&entries[*b as usize])));
            order
        });
        ByName { tree: Some(tree), order }
    }

    pub fn len(&self) -> usize {
        self.tree.as_ref().and_then(|tree| tree.places()).map_or(0, Vec::len)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn at(&self, place: usize) -> Option<Raw<'_>> {
        let tree = self.tree.as_ref()?;
        let place = self.order.as_ref().map_or(Some(place), |order| order.get(place).map(|at| *at as usize))?;
        tree.places()?.get(place).map(|at| tree.raw(at))
    }

    pub fn iter(&self) -> impl Iterator<Item = Raw<'_>> {
        (0..self.len()).filter_map(|place| self.at(place))
    }

    pub fn get(&self, name: &[u8]) -> Option<(u32, Oid)> {
        let (mut from, mut to) = (0, self.len());
        while from < to {
            let middle = usize::midpoint(from, to);
            let found = self.at(middle)?;
            match found.name.cmp(name) {
                Ordering::Less => from = middle + 1,
                Ordering::Greater => to = middle,
                Ordering::Equal => return found.leaf(),
            }
        }
        None
    }
}

impl std::fmt::Debug for ByName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

/// The names of several folders together, in their order, each with its entry in every one of them.
pub(crate) struct Together<'a, const N: usize> {
    sides: [&'a ByName; N],
    at: [usize; N],
}

impl<'a, const N: usize> Together<'a, N> {
    pub fn of(sides: [&'a ByName; N]) -> Together<'a, N> {
        Together { sides, at: [0; N] }
    }
}

impl<'a, const N: usize> Iterator for Together<'a, N> {
    type Item = (&'a [u8], [Option<Raw<'a>>; N]);

    fn next(&mut self) -> Option<Self::Item> {
        let next: [Option<Raw<'a>>; N] = std::array::from_fn(|side| self.sides[side].at(self.at[side]));
        let name = next.iter().flatten().map(|raw| raw.name).min()?;
        let found = std::array::from_fn(|side| next[side].filter(|raw| raw.name == name));
        for (at, found) in self.at.iter_mut().zip(&found) {
            *at += usize::from(found.is_some());
        }
        Some((name, found))
    }
}

fn entries_of(text: &[u8], ids: Format) -> Option<Vec<At>> {
    let length = ids.raw_len();
    u32::try_from(text.len()).ok()?;
    let mut found: Vec<At> = Vec::with_capacity(text.len() / (length + 16));
    let mut last: Option<Raw<'_>> = None;
    let mut has_folders = false;
    let mut start = 0;
    while start < text.len() {
        let data = &text[start..];
        let space = data.iter().take(7).position(|byte| *byte == b' ')?;
        let mode = match &data[..space] {
            b"100644" | b"100664" => 0o100644,
            b"100755" => 0o100755,
            b"120000" => 0o120000,
            b"40000" => FOLDER,
            b"160000" => GITLINK,
            _ => return None,
        };
        let end = space + 1 + data[space + 1..].iter().position(|byte| *byte == 0)?;
        let (name, rest) = (&data[space + 1..end], &data[end + 1..]);
        // (libgit2 refuses a longer name)
        if name.is_empty() || name.contains(&b'/') || name.len() > usize::from(u16::MAX) || rest.len() < length {
            return None;
        }
        let entry = Raw { mode, name, id: &rest[..length] };
        if last.is_some_and(|last| last.order(&entry).is_ge()) {
            return None;
        }
        last = Some(entry);
        has_folders |= mode == FOLDER;
        // (the whole text has fewer bytes than a u32 counts)
        found.push(At { mode, name: (start + space + 1) as u32, id: (start + end + 1) as u32 });
        start += end + 1 + length;
    }
    // (a file and a folder of one name do not stand side by side: `a`, `a.b`, `a/`)
    if has_folders {
        let name = |at: &At| &text[at.name as usize..at.id as usize - 1];
        let mut names: Vec<&[u8]> = found.iter().filter(|at| at.mode == FOLDER).map(name).collect();
        names.sort_unstable();
        if found.iter().any(|at| at.mode != FOLDER && names.binary_search(&name(at)).is_ok()) {
            return None;
        }
    }
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use git2::{RepositoryInitOptions, TreeWalkMode, TreeWalkResult};

    fn repository(name: &str, format: Format) -> (PathBuf, Repository) {
        let folder = std::env::temp_dir().join(format!("sgd-kept-{}-{name}", crate::revisions::unique_name()));
        let mut options = RepositoryInitOptions::new();
        options.object_format(format.to_git2());
        let repo = Repository::init_opts(&folder, &options).unwrap();
        (folder, repo)
    }

    fn entry(mode: &str, name: &str, id: Oid) -> Vec<u8> {
        [format!("{mode} {name}\0").as_bytes(), id.as_bytes()].concat()
    }

    /// The object goes while the operation runs: what was read is there to its end, for this repository, and only then.
    #[test]
    fn a_great_tree_is_read_once_in_an_operation() {
        for format in [Format::Sha1, Format::Sha256] {
            let (folder, repo) = repository("once", format);
            let (elsewhere, other) = repository("elsewhere", format);
            let file = repo.blob(b"text").unwrap();
            let written = |names: usize| {
                let text: Vec<u8> = (0..names).flat_map(|n| entry("100644", &format!("f{n:04}"), file)).collect();
                repo.odb().unwrap().write(ObjectType::Tree, &text).unwrap()
            };
            let (great, small) = (written(500), written(5));
            let object = |id: Oid| {
                let name = id.to_string();
                folder.join(".git/objects").join(&name[..2]).join(&name[2..])
            };
            let is_read =
                |repo: &Repository, id: Oid| Trees::of(repo).unwrap().read(id).is_ok_and(|tree| tree.is_some());
            // (a new handle each time: libgit2 may remember that the object was there)
            let new = || Repository::open(&folder).unwrap();
            {
                let _keeping = keep(&repo);
                assert!(is_read(&repo, great) && is_read(&repo, small));
                assert!(Trees::of(&repo).unwrap().read(file).unwrap().is_none(), "a file is no tree");
                [great, small].into_iter().for_each(|id| std::fs::remove_file(object(id)).unwrap());
                assert!(is_read(&new(), great));
                assert!(!is_read(&new(), small), "libgit2 keeps the small ones");
                {
                    // a part of the operation, and work in another repository
                    let _part = keep(&repo);
                    let _other = keep(&other);
                    assert!(!is_read(&other, great));
                    assert!(!is_read(&new(), great), "this thread is busy with the other one");
                }
                assert!(!is_read(&other, great));
                assert!(is_read(&new(), great));
            }
            assert!(!is_read(&new(), great), "the operation is over");
            drop((repo, other));
            [folder, elsewhere].iter().for_each(|folder| std::fs::remove_dir_all(folder).unwrap());
        }
    }

    /// Two that are read ahead are there without their objects, and one that is missing is an error where it is asked for.
    #[test]
    fn great_trees_are_read_ahead() {
        let (folder, repo) = repository("ahead", Format::Sha1);
        let file = repo.blob(b"text").unwrap();
        let written = |first: &str| {
            let mut text = entry("100644", first, file);
            (0..40_000).for_each(|n| text.extend(entry("100644", &format!("f{n:05}"), file)));
            assert!(text.len() > WORTH_A_THREAD, "fixture");
            repo.odb().unwrap().write(ObjectType::Tree, &text).unwrap()
        };
        let trees = ["a", "b", "c"].map(written);
        let gone = Oid::hash_object(ObjectType::Tree, b"gone").unwrap();
        let remove = |id: Oid| {
            let name = id.to_string();
            std::fs::remove_file(folder.join(".git/objects").join(&name[..2]).join(&name[2..])).unwrap();
        };
        // (without an operation that keeps them nothing is read)
        read_ahead(&repo, &trees);
        let _keeping = keep(&repo);
        assert_eq!(KEPT.with_borrow(|kept| kept.as_ref().unwrap().trees.len()), 0);
        read_ahead(&repo, &[trees[0], gone, file, trees[0], trees[1]]);
        trees.into_iter().for_each(remove);
        let new = Repository::open(&folder).unwrap();
        let first = |id: Oid| {
            let tree = Trees::of(&new).unwrap().read(id).ok()??;
            let name = tree.entries()?.next()?.name.to_vec();
            Some(name)
        };
        assert_eq!(trees.map(first), [Some(b"a".to_vec()), Some(b"b".to_vec()), None]);
        assert!(Trees::of(&new).unwrap().read(gone).is_err());
        drop((repo, new));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// However many threads read them: they are there without their objects, small as they are, what is no tree or is missing is
    /// an error where it is asked for, and who cancels has nothing read.
    #[test]
    fn many_trees_are_read_ahead() {
        for threads in [1, 3] {
            let (folder, repo) = repository("many", Format::Sha1);
            let file = repo.blob(b"text").unwrap();
            let written = |n: usize| {
                let names = (0..n).flat_map(|n| entry("100644", &format!("f{n:04}"), file));
                repo.odb().unwrap().write(ObjectType::Tree, &names.collect::<Vec<u8>>()).unwrap()
            };
            let trees: Vec<Oid> = (1..=40).chain([500]).map(written).collect();
            let gone = Oid::hash_object(ObjectType::Tree, b"gone").unwrap();
            let asked = [&trees[..], &[file, gone], &trees[..5]].concat();
            let kept = || KEPT.with_borrow(|kept| kept.as_ref().map(|kept| kept.trees.len()));
            super::super::worktree_writer::set_workers(Some(threads));
            read_many_ahead(&repo, asked.clone(), || false);
            assert_eq!(kept(), None, "no operation keeps them");
            let _keeping = keep(&repo);
            read_many_ahead(&repo, asked.clone(), || true);
            assert_eq!(kept(), Some(0), "cancelled");
            read_many_ahead(&repo, asked, || false);
            super::super::worktree_writer::set_workers(None);
            assert_eq!(kept(), Some(trees.len()), "{threads} threads");
            for id in &trees {
                let name = id.to_string();
                std::fs::remove_file(folder.join(".git/objects").join(&name[..2]).join(&name[2..])).unwrap();
            }
            let new = Repository::open(&folder).unwrap();
            let names = |id: Oid| Some(Trees::of(&new).unwrap().read(id).ok()??.entries()?.count());
            let found: Vec<Option<usize>> = trees.iter().map(|id| names(*id)).collect();
            assert_eq!(found, (1..=40).chain([500]).map(Some).collect::<Vec<_>>());
            assert!(Trees::of(&new).unwrap().read(file).unwrap().is_none(), "a file is no tree");
            assert!(Trees::of(&new).unwrap().read(gone).is_err());
            drop((repo, new));
            std::fs::remove_dir_all(&folder).unwrap();
        }
    }

    /// Names that are parts of each other, files and folders, in every order and with the modes of an early Git: each has the
    /// answer of libgit2, and what that refuses is refused.
    #[test]
    fn a_name_is_found_as_libgit2_finds_it() {
        let (folder, repo) = repository("names", Format::Sha1);
        let file = repo.blob(b"text").unwrap();
        let below = repo.odb().unwrap().write(ObjectType::Tree, &entry("100644", "f", file)).unwrap();
        let names = ["a", "a-b", "a.b", "a0", "ab", "b"];
        let mut seed = 11_u32;
        let mut below_of = |end: usize| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) as usize % end
        };
        let (mut as_text, mut as_odd, mut refused) = (0, 0, 0);
        for round in 0..3000 {
            let mut entries: Vec<(&str, &str)> = Vec::new();
            for name in names {
                match below_of(9) {
                    0..3 => {}
                    3..5 => entries.push(("100644", name)),
                    5 => entries.push(("100755", name)),
                    6 => entries.push(("40000", name)),
                    7 => entries.push(("160000", name)),
                    _ => entries.push(("100664", name)),
                }
            }
            entries.sort_by_key(|(mode, name)| format!("{name}{}", if *mode == "40000" { "/" } else { "" }));
            if below_of(4) == 0 && !entries.is_empty() {
                let (one, other) = (below_of(entries.len()), below_of(entries.len()));
                entries.swap(one, other);
            }
            let mut text = Vec::new();
            for (mode, name) in &entries {
                text.extend(entry(mode, name, if *mode == "40000" { below } else { file }));
            }
            if below_of(12) == 0 {
                text.truncate(below_of(text.len() + 1));
            }
            let id = repo.odb().unwrap().write(ObjectType::Tree, &text).unwrap();
            let theirs = repo.find_tree(id);
            let ours = Folder::open(&repo, &Trees::of(&repo).unwrap(), id);
            let (ours, theirs) = match (ours, theirs) {
                (Ok(ours), Ok(theirs)) => (ours, theirs),
                (Err(ours), Err(theirs)) => {
                    assert_eq!(ours.message(), theirs.message(), "round {round}");
                    refused += 1;
                    continue;
                }
                (ours, theirs) => panic!("round {round}: {}, {}", ours.is_ok(), theirs.is_ok()),
            };
            match &ours {
                Folder::Text(_) => as_text += 1,
                Folder::Odd(_) => as_odd += 1,
            }
            for name in names.into_iter().chain(["", "a/", "c", "a.b.c"]) {
                let entry = theirs.get_name_bytes(name.as_bytes());
                let entry = entry.map(|entry| (entry.id(), entry.filemode().cast_unsigned()));
                assert_eq!(ours.get(name.as_bytes()), entry, "{name} in round {round}: {entries:?}");
            }
            let (mut all, mut listed) = (Vec::new(), Vec::new());
            ours.for_each(|name, tree| all.push((name.to_vec(), tree)));
            for entry in theirs.iter() {
                let tree = (entry.kind() == Some(ObjectType::Tree)).then(|| entry.id());
                listed.push((entry.name_bytes().to_vec(), tree));
            }
            assert_eq!(all, listed, "round {round}");
            let walked = theirs.walk(TreeWalkMode::PreOrder, |_, _| TreeWalkResult::Ok);
            assert!(walked.is_ok() || matches!(ours, Folder::Odd(_)), "round {round}");
        }
        assert!(as_text > 1500 && as_odd > 100 && refused > 50, "{as_text} {as_odd} {refused}");
        drop(repo);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    type Map = BTreeMap<Vec<u8>, (u32, Oid)>;

    /// A merge looked into maps of libgit2's entries: the modes as Git reads them, and the names in an order of their own, where
    /// a folder has no slash behind it. These lists answer the same, also for trees that Git does not write. One that has
    /// a name twice neither of them reads.
    #[test]
    fn entries_by_name_are_those_of_a_map() {
        for format in [Format::Sha1, Format::Sha256] {
            let (folder, repo) = repository("by_name", format);
            let file = repo.blob(b"text").unwrap();
            let inside = repo.odb().unwrap().write(ObjectType::Tree, &[]).unwrap();
            let zero = format.id_of(&vec![0; format.raw_len()]).unwrap();
            let texts: Vec<Vec<(&str, &str, Oid)>> = vec![
                vec![],
                vec![("100644", "a", file), ("100755", "b", file), ("120000", "c", file), ("160000", "d", file)],
                vec![("100644", "a.b", file), ("40000", "a", inside), ("100644", "a0", file), ("40000", "z", inside)],
                vec![("100664", "a", file), ("40000", "b", inside)],
                vec![("100600", "a", file), ("100744", "b", file), ("40000", "c", inside)],
                vec![("100644", "a", file), ("100644", "a", zero), ("100755", "a", file)],
                vec![("100644", "a", file), ("100644", "a.b", file), ("40000", "a", inside)],
                vec![("100644", "c", file), ("40000", "b", inside), ("100644", "a", file)],
                vec![("100644", "a", zero), ("40000", "b", zero)],
                vec![("040000", "a", inside), ("100644", "b", file)],
            ];
            let mode = |mode: u32| match mode & 0o170000 {
                0o100000 if mode & 0o100 != 0 => 0o100755,
                0o100000 => 0o100644,
                _ => mode,
            };
            let (mut made, mut refused): (Vec<(ByName, Map)>, Vec<usize>) = (Vec::new(), Vec::new());
            for (n, text) in texts.iter().enumerate() {
                let bytes: Vec<u8> = text.iter().flat_map(|(mode, name, id)| entry(mode, name, *id)).collect();
                let id = repo.odb().unwrap().write(ObjectType::Tree, &bytes).unwrap();
                let list = Folder::open(&repo, &Trees::of(&repo).unwrap(), id).map(|folder| ByName::of(&folder, mode));
                let map = repo.find_tree(id).map(|tree| {
                    let named = |e: git2::TreeEntry<'_>| {
                        (e.name_bytes().to_vec(), (mode(e.filemode_raw().cast_unsigned()), e.id()))
                    };
                    tree.iter().map(named).collect::<Map>()
                });
                assert_eq!(list.is_ok(), map.is_ok(), "{text:?}");
                refused.extend(list.is_err().then_some(n));
                made.extend(list.ok().zip(map.ok()));
            }
            assert_eq!(refused, [5, 6], "those that have `a` twice");
            made.push((ByName::default(), Map::new()));
            for (list, map) in &made {
                let listed: Vec<_> = list.iter().map(|raw| (raw.name.to_vec(), raw.leaf().unwrap())).collect();
                assert_eq!(listed, map.clone().into_iter().collect::<Vec<_>>());
                assert_eq!((list.len(), list.is_empty()), (map.len(), map.is_empty()));
                for name in ["a", "a.b", "a0", "b", "c", "d", "z", "", "gone", "a/"] {
                    assert_eq!(list.get(name.as_bytes()), map.get(name.as_bytes()).copied(), "{name}");
                }
            }
            for (one, two, three) in (0..made.len())
                .flat_map(|a| (0..made.len()).map(move |b| (a, b, (a + b) % 9)))
                .map(|(a, b, c)| (&made[a], &made[b], &made[c]))
            {
                let leaf = |raw: Option<Raw<'_>>| raw.map(|raw| raw.leaf().unwrap());
                let met: Vec<_> = Together::of([&one.0, &two.0, &three.0])
                    .map(|(name, entries)| (name.to_vec(), entries.map(leaf)))
                    .collect();
                let names: std::collections::BTreeSet<&Vec<u8>> =
                    [one, two, three].into_iter().flat_map(|(_, map)| map.keys()).collect();
                let expected: Vec<_> = names
                    .into_iter()
                    .map(|name| (name.clone(), [one, two, three].map(|(_, map)| map.get(name).copied())))
                    .collect();
                assert_eq!(met, expected);
            }
            std::fs::remove_dir_all(folder).unwrap();
        }
    }

    /// The tree that a merge writes is the next one that it compares: it is not read back.
    #[test]
    fn a_tree_that_was_written_is_kept_as_one_that_was_read() {
        let (folder, repo) = repository("written", Format::Sha1);
        let file = repo.blob(b"text").unwrap();
        let bytes: Vec<u8> = (0..500).flat_map(|n| entry("100644", &format!("{n:05}"), file)).collect();
        let trees = Trees::of(&repo).unwrap();
        let lost = |id: Oid| {
            let text = id.to_string();
            std::fs::remove_file(repo.path().join("objects").join(&text[..2]).join(&text[2..])).unwrap();
        };
        let id = trees.write(bytes.clone()).unwrap();
        lost(id);
        repo.odb().unwrap().refresh().unwrap();
        assert!(trees.read(id).is_err(), "nothing is kept outside an operation");
        let _keeping = keep(&repo);
        assert_eq!(trees.write(bytes.clone()).unwrap(), id);
        lost(id);
        repo.odb().unwrap().refresh().unwrap();
        assert_eq!(trees.read(id).unwrap().unwrap().data(), bytes);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
