//! The tree of an index, computed from its entries.
//!
//! An index remembers the ids of its folders' trees (its `TREE` extension, read by `cache_tree`). Nothing in the file proves
//! them: another program or a damaged file can leave ids of an older state, and whoever takes them commits old content
//! without a word, as Git does (`tests/native_wrong_tree_cache.rs`). So the remembered ids are proved before one of them is
//! used: each valid node is made again from its own files and from the remembered ids of its subfolders, and must have the
//! same id and count. When all pass, all are right, from the innermost folder outwards. The nodes can be looked at in any
//! order, so several threads do it. If one fails, nothing that was remembered counts.

use super::worktree_writer;
use crate::Cancel;
use crate::cache_tree::{MAX_DEPTH, Node, parse};
use crate::file_mode;
use crate::object_id::Format;
use git2::{Error, Index, IndexViews, ObjectType, Odb, Oid, Repository};
use std::sync::atomic::{AtomicBool, Ordering};

const LINK: u32 = 0o120000;
const GITLINK: u32 = 0o160000;
const INTENT_TO_ADD: u16 = 1 << 13;
/// Fewer entries than this are proved by one thread: at 20,000 four took longer on a busy computer, at 100,000 less.
const ONE_THREAD: usize = 30_000;
/// The objects of fewer files than this are looked at by the calling thread, without a second handle of the repository.
const ONE_LOOKER: usize = 256;

struct Entry<'i> {
    path: &'i [u8],
    mode: u32,
    id: Oid,
    stage: u16,
    /// Added with `git add -N`: it is in no tree that Git makes, so its folders are not remembered.
    later: bool,
}

/// Why there is no answer from here.
enum Stop {
    /// Entries that no tree can hold, an object that is missing, or folders deeper than [`MAX_DEPTH`]: libgit2 makes the
    /// tree or says what it is, as it always did.
    NotATree,
    /// The object of a file is not in the store.
    Missing(Error),
    Failed(Error),
}

impl From<Error> for Stop {
    fn from(error: Error) -> Stop {
        Stop::Failed(error)
    }
}

/// Writes the trees of `index` that the object store lacks and returns the id of the whole one. What the index remembers of
/// its trees is right afterwards, whatever it was. With conflicts it is libgit2's error. `proved`: it is known to be right
/// already.
///
/// Where the object of a file is missing, a folder that is as HEAD has it is taken with HEAD's tree, and its files are not asked
/// for (test `a_missing_object_in_a_folder_that_is_as_head_has_it_does_not_stop_the_commit`).
pub(crate) fn write(repo: &Repository, index: &mut Index, proved: bool) -> Result<Oid, Error> {
    write_unless(repo, index, proved, &Cancel::new())
}

/// [`write`], which ends with an error and no tree written when it is cancelled during the look at the files' objects.
pub(crate) fn write_unless(repo: &Repository, index: &mut Index, proved: bool, cancel: &Cancel) -> Result<Oid, Error> {
    let missing = match write_with_what_is_known(repo, index, proved, cancel) {
        Ok(id) => return Ok(id),
        Err(Stop::Missing(error)) => error,
        Err(Stop::NotATree) => {
            index.set_tree_cache(&[])?;
            return index.write_tree_to(repo);
        }
        Err(Stop::Failed(error)) => return Err(error),
    };
    let Ok(head) = repo.head().and_then(|head| head.peel_to_commit()) else { return Err(missing) };
    if !proved {
        forget_if_wrong(repo, index)?;
    }
    remember(repo, index, head.tree_id())?;
    match write_with_what_is_known(repo, index, true, cancel) {
        Ok(id) => Ok(id),
        Err(Stop::Missing(error) | Stop::Failed(error)) => Err(error),
        Err(Stop::NotATree) => Err(missing),
    }
}

fn write_with_what_is_known(repo: &Repository, index: &mut Index, proved: bool, cancel: &Cancel) -> Result<Oid, Stop> {
    let remembered = index.tree_cache()?;
    let ids = Format::of(repo)?;
    let odb = repo.odb()?;
    let mut views = index.views()?;
    let entries = entries_of(&mut views);
    let mut node = whole(&remembered, ids);
    if !proved
        && let Some(root) = &node
        && !are_right(&entries, root, ids, &odb)?
    {
        node = None;
    }
    let mut walk = Walk { repo, ids, odb: &odb, fits: true, depth: 0 };
    let made = files_are_there(repo, &odb, &entries, node.as_ref(), cancel)
        .and_then(|()| walk.folder(b"", &entries, 0, node.as_ref()));
    // (the entries are the index's own, which is changed below)
    drop(entries);
    drop(views);
    let made = made?;
    if !walk.fits {
        index.set_tree_cache(&made.node)?;
    }
    Ok(made.id)
}

/// Looks, before a tree is written, at the object of every file whose folder the index does not remember: it has to be there
/// and to be a blob. (Git asks whether it is there, and writes a tree that names an object of another type.) Each may be a file
/// to open, so several threads look when that is sooner. The error has Git's words for one that is missing.
fn files_are_there(
    repo: &Repository,
    odb: &Odb,
    entries: &[Entry<'_>],
    root: Option<&Node>,
    cancel: &Cancel,
) -> Result<(), Stop> {
    let mut files = Vec::new();
    files_to_make(entries, 0, root, 0, &mut files);
    if files.iter().any(|entry| entry.stage != 0 || entry.id.is_zero()) {
        return Err(Stop::NotATree);
    }
    let is_blob = |odb: &Odb, id: Oid| odb.read_header(id).is_ok_and(|(_, kind)| kind == ObjectType::Blob);
    let mut looks = vec![None; files.len()];
    if files.len() >= ONE_LOOKER {
        let stop = AtomicBool::new(false);
        let folder = repo.path().to_path_buf();
        let open = || Repository::open(&folder).ok();
        let look = |repo: &mut Option<Repository>, entry: &&Entry<'_>| {
            let there = !cancel.is_cancelled()
                && super::failpoint("tree:object").is_ok()
                && repo.as_ref().and_then(|repo| repo.odb().ok()).is_some_and(|odb| is_blob(&odb, entry.id));
            if !there {
                stop.store(true, Ordering::Relaxed);
            }
            there
        };
        looks = worktree_writer::parallel_chunked(&files, &stop, open, look, &|| {}, 64);
        if cancel.is_cancelled() {
            return Err(Stop::Failed(Error::from_str("cancelled")));
        }
    }
    // (what no thread has found there is looked at here: the first one in the order of the paths is named)
    for (entry, _) in files.iter().zip(looks).filter(|(_, look)| *look != Some(true)) {
        if !is_blob(odb, entry.id) {
            let path = String::from_utf8_lossy(entry.path);
            let why = format!("invalid object {:o} {} for '{path}'", entry.mode, entry.id);
            let error = Error::from_str(&why);
            return Err(if odb.exists(entry.id) { Stop::Failed(error) } else { Stop::Missing(error) });
        }
    }
    Ok(())
}

/// The files in the folders whose trees `node` does not remember. (A remembered tree has remembered ones below it.)
fn files_to_make<'e>(
    entries: &'e [Entry<'e>],
    cut: usize,
    node: Option<&Node>,
    depth: usize,
    files: &mut Vec<&'e Entry<'e>>,
) {
    if depth > MAX_DEPTH || node.is_some_and(|node| node.entries >= 0) {
        return;
    }
    let mut at = 0;
    while let Some(entry) = entries.get(at) {
        let Some(slash) = entry.path[cut..].iter().position(|byte| *byte == b'/') else {
            if entry.mode != GITLINK {
                files.push(entry);
            }
            at += 1;
            continue;
        };
        let (folder, name) = (&entry.path[..cut + slash + 1], &entry.path[cut..cut + slash]);
        let end = at + count_below(&entries[at..], folder);
        let node = node.and_then(|node| node.child(name, usize::MAX));
        files_to_make(&entries[at..end], folder.len(), node, depth + 1, files);
        at = end;
    }
}

/// Makes `index` forget its trees when one of them is not what the entries give. For a write of the index that makes no
/// tree: Git would commit from a wrong one afterwards.
pub(crate) fn forget_if_wrong(repo: &Repository, index: &mut Index) -> Result<(), Error> {
    let remembered = index.tree_cache()?;
    if remembered.is_empty() {
        return Ok(());
    }
    let ids = Format::of(repo)?;
    let right = match whole(&remembered, ids) {
        Some(root) => !root.has_valid() || are_right(&entries_of(&mut index.views()?), &root, ids, &repo.odb()?)?,
        None => false,
    };
    if right { Ok(()) } else { index.set_tree_cache(&[]) }
}

/// Makes `index` remember the tree `id` and those in it, each for the folder whose entries give exactly that tree. What it
/// remembers already is known to be right ([`forget_if_wrong`]) and stays. With a conflict nothing changes.
pub(crate) fn remember(repo: &Repository, index: &mut Index, id: Oid) -> Result<(), Error> {
    let remembered = index.tree_cache()?;
    let ids = Format::of(repo)?;
    let node = whole(&remembered, ids);
    let known = {
        let mut views = index.views()?;
        match known_from(&repo.odb()?, ids, Some(id), b"", &entries_of(&mut views), 0, node.as_ref(), 0) {
            Ok(known) => known,
            Err(Stop::NotATree) => return Ok(()),
            Err(Stop::Missing(error) | Stop::Failed(error)) => return Err(error),
        }
    };
    index.set_tree_cache(&known.node)
}

/// What is known of one folder.
struct Known {
    /// Its tree, when that is known.
    id: Option<Oid>,
    /// The folder as the extension holds it, with those below it.
    node: Vec<u8>,
}

/// What is known of the folder `name` with `entries`, by `node` and by the tree `id`, if there is one: the tree is right when
/// it holds, byte for byte, what the entries give. (The trees of an early Git, with other modes, are not remembered after a
/// switch by Git either: its next commit makes them anew.)
#[allow(clippy::too_many_arguments)]
fn known_from(
    odb: &Odb,
    ids: Format,
    id: Option<Oid>,
    name: &[u8],
    entries: &[Entry<'_>],
    cut: usize,
    node: Option<&Node>,
    depth: usize,
) -> Result<Known, Stop> {
    if let Some(node) = node.filter(|node| node.entries >= 0) {
        let mut out = Vec::new();
        node.write(&mut out);
        return Ok(Known { id: Some(ids.id_of(node.id)?), node: out });
    }
    if depth > MAX_DEPTH {
        return Err(Stop::NotATree);
    }
    let object = id.and_then(|id| odb.read(id).ok()).filter(|object| object.kind() == ObjectType::Tree);
    let text = object.as_ref().map_or(&b""[..], |object| object.data());
    let (mut folders, mut rest) = (Vec::new(), text);
    while let Some((mode, name_and_id)) = next_in_tree(&mut rest, ids.raw_len()) {
        if mode == 0o040000 {
            let (name, id) = name_and_id.split_at(name_and_id.len() - ids.raw_len());
            folders.push((&name[..name.len() - 1], id));
        }
    }
    let (mut below, mut all_known, mut from) = (Vec::new(), true, 0);
    let made = tree(
        entries,
        cut,
        |_| true,
        |name, place, entries, cut| {
            // (both are in the order of a tree, so the search goes on where the last folder was)
            let found = folders[from..].iter().position(|(other, _)| *other == name).map(|at| from + at);
            from = found.map_or(from, |at| at + 1);
            let id = found.map(|at| ids.id_of(folders[at].1)).transpose()?;
            let child = node.and_then(|node| node.child(name, place));
            let known = known_from(odb, ids, id, name, entries, cut, child, depth + 1)?;
            below.extend_from_slice(&known.node);
            all_known &= known.id.is_some();
            Ok(known.id.unwrap_or(ids.zero()))
        },
    )?;
    let id = id.filter(|_| object.is_some() && all_known && made.complete && made.text == text);
    let mut node = [name, b"\0"].concat();
    let count = if id.is_some() { entries.len() as i64 } else { -1 };
    node.extend_from_slice(format!("{count} {}\n", made.folders).as_bytes());
    if let Some(id) = id {
        node.extend_from_slice(id.as_bytes());
    }
    node.extend_from_slice(&below);
    Ok(Known { id, node })
}

/// Whether `index` holds what the tree `id` does, by the trees that it remembers, which are known to be right
/// ([`forget_if_wrong`]): a remembered folder with the id that `id` has for it is not looked into. `false` is no answer (an
/// index that remembers nothing, a conflict, a file added with `git add -N`): the caller compares each entry then.
pub(crate) fn is_known_as(repo: &Repository, index: &Index, id: Oid) -> Result<bool, Error> {
    let remembered = index.tree_cache()?;
    let ids = Format::of(repo)?;
    let Some(root) = whole(&remembered, ids).filter(Node::has_valid) else { return Ok(false) };
    if root.entries >= 0 {
        return Ok(root.id == id.as_bytes());
    }
    holds(&repo.odb()?, ids, id.as_bytes(), &entries_of(&mut index.views()?), 0, &root, 0)
}

/// Whether `entries`, all below one folder whose path (with its slash) takes `cut` bytes, are what the tree `id` holds.
fn holds(
    odb: &Odb,
    ids: Format,
    id: &[u8],
    entries: &[Entry<'_>],
    cut: usize,
    node: &Node,
    depth: usize,
) -> Result<bool, Error> {
    let Ok(tree) = odb.read(ids.id_of(id)?) else { return Ok(false) };
    if tree.kind() != ObjectType::Tree || depth > MAX_DEPTH {
        return Ok(false);
    }
    let (mut rest, mut at, mut folders) = (tree.data(), 0, 0);
    while !rest.is_empty() {
        let Some((mode, name_and_id)) = next_in_tree(&mut rest, ids.raw_len()) else { return Ok(false) };
        let (name, id) = name_and_id.split_at(name_and_id.len() - ids.raw_len());
        let name = &name[..name.len() - 1];
        let Some(entry) = entries.get(at) else { return Ok(false) };
        let below = &entry.path[cut..];
        if mode != 0o040000 {
            let same = below == name && entry.mode == mode && entry.id.as_bytes() == id;
            if !same || entry.stage != 0 || entry.later {
                return Ok(false);
            }
            at += 1;
            continue;
        }
        if !below.strip_prefix(name).is_some_and(|below| below.starts_with(b"/")) {
            return Ok(false);
        }
        let cut = cut + name.len() + 1;
        let end = at + count_below(&entries[at..], &entry.path[..cut]);
        let same = match node.child(name, folders) {
            Some(child) if child.entries >= 0 => child.id == id,
            Some(child) => holds(odb, ids, id, &entries[at..end], cut, child, depth + 1)?,
            // (a new folder, or one that was forgotten: the index knows nothing below it)
            None => return Ok(false),
        };
        if !same {
            return Ok(false);
        }
        folders += 1;
        at = end;
    }
    Ok(at == entries.len())
}

/// The entries in the order of the file (an index in memory can be sorted without regard to case).
fn entries_of<'v>(views: &'v mut IndexViews<'_>) -> Vec<Entry<'v>> {
    let mut entries: Vec<Entry<'v>> = views
        .iter()
        .map(|entry| Entry {
            mode: entry.mode(),
            id: entry.id(),
            stage: (entry.flags() >> 12) & 3,
            later: entry.flags_extended() & INTENT_TO_ADD != 0,
            path: entry.path(),
        })
        .collect();
    if !entries.is_sorted_by(|a, b| a.path <= b.path) {
        entries.sort_by(|a, b| a.path.cmp(b.path));
    }
    entries
}

fn whole(remembered: &[u8], ids: Format) -> Option<Node<'_>> {
    let mut at = 0;
    let mut root = parse(remembered, &mut at, ids.raw_len()).filter(|_| at == remembered.len())?;
    root.sort_as_trees();
    Some(root)
}

/// How many of `entries`, the first of which is below `folder` (with its slash), are below it.
fn count_below(entries: &[Entry<'_>], folder: &[u8]) -> usize {
    entries.partition_point(|entry| entry.path.starts_with(folder))
}

/// A tree object's content.
struct Tree {
    text: Vec<u8>,
    folders: usize,
    /// Whether none of its own files was added with `git add -N`.
    complete: bool,
}

/// The tree of `entries`, all below one folder whose path (with its slash) takes `cut` bytes. `may_stand` says whether a
/// name may be in it, and `id_of` gives the id of a
/// subfolder: its name, how many came before it, its entries, and what its path takes.
fn tree<'e>(
    entries: &'e [Entry<'e>],
    cut: usize,
    may_stand: impl Fn(&[u8]) -> bool,
    mut id_of: impl FnMut(&'e [u8], usize, &'e [Entry<'e>], usize) -> Result<Oid, Stop>,
) -> Result<Tree, Stop> {
    let mut tree = Tree { text: Vec::with_capacity(entries.len().min(1 << 12) * 48), folders: 0, complete: true };
    let mut at = 0;
    while let Some(entry) = entries.get(at) {
        let rest = &entry.path[cut..];
        let (mode, name, id) = match rest.iter().position(|byte| *byte == b'/') {
            None => {
                let twice = entries.get(at + 1).is_some_and(|next| next.path == entry.path);
                if entry.stage != 0 || twice || rest.is_empty() || entry.id.is_zero() {
                    return Err(Stop::NotATree);
                }
                let mode: &[u8] = match entry.mode {
                    0o100644 => b"100644 ",
                    0o100755 => b"100755 ",
                    LINK => b"120000 ",
                    GITLINK => b"160000 ",
                    _ => return Err(Stop::NotATree),
                };
                tree.complete &= !entry.later;
                at += 1;
                (mode, rest, entry.id)
            }
            Some(slash) => {
                let (folder, name) = (&entry.path[..cut + slash + 1], &rest[..slash]);
                let file = &folder[..folder.len() - 1];
                if name.is_empty() || entries[..at].binary_search_by(|other| other.path.cmp(file)).is_ok() {
                    return Err(Stop::NotATree);
                }
                let end = at + count_below(&entries[at..], folder);
                let id = id_of(name, tree.folders, &entries[at..end], folder.len())?;
                tree.folders += 1;
                at = end;
                (&b"40000 "[..], name, id)
            }
        };
        if !may_stand(name) {
            return Err(Stop::NotATree);
        }
        tree.text.extend_from_slice(mode);
        tree.text.extend_from_slice(name);
        tree.text.push(0);
        tree.text.extend_from_slice(id.as_bytes());
    }
    Ok(tree)
}

/// A valid node and the entries below its folder, whose path (with its slash) takes `cut` bytes.
struct Claim<'a> {
    node: &'a Node<'a>,
    entries: &'a [Entry<'a>],
    cut: usize,
}

/// Whether every valid node in `root` is what the entries give.
fn are_right(entries: &[Entry<'_>], root: &Node, ids: Format, odb: &Odb) -> Result<bool, Error> {
    let mut claims = Vec::new();
    if !claims_of(root, entries, 0, &mut claims) {
        return Ok(false);
    }
    let threads = match entries.len() {
        ..ONE_THREAD => 1,
        _ => std::thread::available_parallelism().map_or(1, |count| count.get().min(4)),
    };
    // (the nodes come in the order of their paths, and a folder and those in it take about the same time each)
    let share = claims.len().div_ceil(threads).max(1);
    let answers: Vec<Result<Option<Vec<_>>, Error>> = std::thread::scope(|scope| {
        let mut shares = claims.chunks(share);
        let own = shares.next();
        let others: Vec<_> = shares.map(|claims| scope.spawn(move || other_ids(claims, ids))).collect();
        let own = own.map(|claims| other_ids(claims, ids));
        let others = others.into_iter().map(|thread| {
            thread
                .join()
                .unwrap_or_else(|_| Err(Error::from_str("a thread that compared the index's trees ended early")))
        });
        own.into_iter().chain(others).collect()
    });
    for answer in answers {
        let Some(others) = answer? else { return Ok(false) };
        for (node, text) in others {
            if !has_early_modes(odb, ids, node.id, &text)? {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// Collects the valid nodes in and below `node`. `false`: one of them is for a folder that has no entries, or for another
/// number of them.
fn claims_of<'a>(node: &'a Node<'a>, entries: &'a [Entry<'a>], cut: usize, claims: &mut Vec<Claim<'a>>) -> bool {
    if node.entries >= 0 {
        if node.entries != entries.len() as i64 {
            return false;
        }
        claims.push(Claim { node, entries, cut });
    }
    let Some(first) = entries.first() else { return !node.children.iter().any(Node::has_valid) };
    let above = &first.path[..cut];
    node.children.iter().all(|child| {
        let folder = [above, child.name, b"/"].concat();
        let from = entries.partition_point(|entry| entry.path < folder.as_slice());
        let below = &entries[from..from + count_below(&entries[from..], &folder)];
        if below.is_empty() { !child.has_valid() } else { claims_of(child, below, folder.len(), claims) }
    })
}

/// A node, and the tree that the entries give for it when that has another id.
type Other<'a> = (&'a Node<'a>, Vec<u8>);

/// Of `claims`, those whose tree has another id than the node says, with that tree. `None`: one of them is no tree.
fn other_ids<'a>(claims: &[Claim<'a>], ids: Format) -> Result<Option<Vec<Other<'a>>>, Error> {
    let mut others = Vec::new();
    for claim in claims {
        // (whether a name may stand in a tree is asked where one is made: this one was made already)
        let made = tree(
            claim.entries,
            claim.cut,
            |_| true,
            |name, place, _, _| {
                let child = claim.node.child(name, place).filter(|child| child.entries >= 0);
                Ok(ids.id_of(child.ok_or(Stop::NotATree)?.id)?)
            },
        );
        let made = match made {
            Ok(made) => made,
            Err(Stop::NotATree) => return Ok(None),
            Err(Stop::Missing(error) | Stop::Failed(error)) => return Err(error),
        };
        if !made.complete || made.folders != claim.node.children.len() {
            return Ok(None);
        }
        if ids.hash(ObjectType::Tree, &made.text)?.as_bytes() != claim.node.id {
            others.push((claim.node, made.text));
        }
    }
    Ok(Some(others))
}

/// Whether the tree `id` holds what `text` does but for the modes of an early Git: such a tree says 100664 where the index
/// says 100644, and Git goes on with it as long as nothing below it changes.
fn has_early_modes(odb: &Odb, ids: Format, id: &[u8], text: &[u8]) -> Result<bool, Error> {
    let Ok(tree) = odb.read(ids.id_of(id)?) else { return Ok(false) };
    Ok(tree.kind() == ObjectType::Tree && same_but_for_modes(tree.data(), text, id.len()))
}

/// The first entry of a tree's content, which is taken off `rest`: the mode as an index has it, and the name, a zero byte
/// and the id.
fn next_in_tree<'t>(rest: &mut &'t [u8], id_len: usize) -> Option<(u32, &'t [u8])> {
    let space = rest.iter().position(|byte| *byte == b' ')?;
    let mode = u32::from_str_radix(std::str::from_utf8(&rest[..space]).ok()?, 8).ok()?;
    let name = space + 1;
    let end = name + rest[name..].iter().position(|byte| *byte == 0)? + 1 + id_len;
    let name_and_id = rest.get(name..end)?;
    *rest = &rest[end..];
    Some((file_mode::recorded(mode), name_and_id))
}

/// Whether two trees have the same names with the same objects, of the same kinds.
fn same_but_for_modes(mut a: &[u8], mut b: &[u8], id_len: usize) -> bool {
    while !a.is_empty() && !b.is_empty() {
        match (next_in_tree(&mut a, id_len), next_in_tree(&mut b, id_len)) {
            (Some(one), Some(other)) if one == other => {}
            _ => return false,
        }
    }
    a.is_empty() && b.is_empty()
}

/// Makes the trees that the index does not remember, and those that the store lacks.
struct Walk<'a> {
    repo: &'a Repository,
    ids: Format,
    odb: &'a Odb<'a>,
    /// Whether the index remembers exactly what the entries give.
    fits: bool,
    /// How many folders the one being made is in.
    depth: usize,
}

struct Made {
    id: Oid,
    /// Whether every entry below it is in it.
    complete: bool,
    /// The folder as the extension holds it, with those below it.
    node: Vec<u8>,
}

impl Walk<'_> {
    /// The tree of `entries`, as in [`tree`]. `node` is what the index remembers of it, and is right.
    fn folder(&mut self, name: &[u8], entries: &[Entry<'_>], cut: usize, node: Option<&Node>) -> Result<Made, Stop> {
        if self.depth > MAX_DEPTH {
            return Err(Stop::NotATree);
        }
        let remembered = node.filter(|node| node.entries >= 0);
        if let Some(node) = remembered
            && self.are_stored(node)?
        {
            let mut out = Vec::new();
            node.write(&mut out);
            return Ok(Made { id: self.ids.id_of(node.id)?, complete: true, node: out });
        }
        self.depth += 1;
        let (mut below, mut complete) = (Vec::new(), true);
        let repo = self.repo;
        let made = tree(
            entries,
            cut,
            |name| repo.is_tree_entry_name(name),
            |name, place, entries, cut| {
                let made = self.folder(name, entries, cut, node.and_then(|node| node.child(name, place)))?;
                complete &= made.complete;
                below.extend_from_slice(&made.node);
                Ok(made.id)
            },
        )?;
        self.depth -= 1;
        complete &= made.complete;
        let id = self.ids.hash(ObjectType::Tree, &made.text)?;
        let right = remembered.is_some_and(|node| node.id == id.as_bytes());
        self.fits &= right == complete && node.is_some_and(|node| node.children.len() == made.folders);
        // (as Git: a file whose object is missing ends the write where its folder's tree is made, and is not looked at
        // where the tree is known; a submodule's commit is never looked at)
        let there = self.odb.exists(id);
        // (those of a folder that is not remembered were looked at before)
        if remembered.is_some() && !(right && there) {
            let mut files = entries.iter().filter(|entry| !entry.path[cut..].contains(&b'/') && entry.mode != GITLINK);
            if !files.all(|entry| self.odb.read_header(entry.id).is_ok_and(|(_, kind)| kind == ObjectType::Blob)) {
                return Err(Stop::NotATree);
            }
        }
        if !there {
            self.odb.write(ObjectType::Tree, &made.text)?;
        }
        let mut node = [name, b"\0"].concat();
        let count = if complete { entries.len() as i64 } else { -1 };
        node.extend_from_slice(format!("{count} {}\n", made.folders).as_bytes());
        if complete {
            node.extend_from_slice(id.as_bytes());
        }
        node.extend_from_slice(&below);
        Ok(Made { id, complete, node })
    }

    fn are_stored(&self, node: &Node) -> Result<bool, Error> {
        if !self.odb.exists(self.ids.id_of(node.id)?) {
            return Ok(false);
        }
        for child in &node.children {
            if !self.are_stored(child)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The entries that are looked at in place are those that are copied, in the same order.
    #[test]
    fn a_view_of_an_entry_says_what_the_entry_does() {
        for (ids, digit) in [(Format::Sha1, "1"), (Format::Sha256, "2")] {
            let mut index = ids.new_index().unwrap();
            for number in 0..200u32 {
                let stage = (number % 4) as u16;
                let index_time = git2::IndexTime::new(1_000 + number as i32, number);
                let entry = git2::IndexEntry {
                    ctime: index_time,
                    mtime: index_time,
                    dev: 0,
                    ino: number,
                    mode: [0o100644, 0o100755, LINK, GITLINK][number as usize / 4 % 4],
                    uid: 0,
                    gid: 0,
                    file_size: number * 7,
                    id: ids.parse(&digit.repeat(ids.hex_len())).unwrap(),
                    flags: (stage << 12) | if number % 3 == 0 { 0x4000 } else { 0 },
                    flags_extended: if number % 3 == 0 { INTENT_TO_ADD } else { 0 },
                    path: [
                        &b"Folder/\xff"[..],
                        "x".repeat(number as usize * 30).as_bytes(),
                        &[b'0' + number as u8 % 10],
                    ]
                    .concat(),
                };
                index.add(&entry).unwrap();
            }
            let copies: Vec<_> = index.iter().collect();
            let mut held = index.views().unwrap();
            let views: Vec<_> = held.iter().collect();
            assert_eq!((copies.len(), views.len()), (200, 200));
            for (copy, view) in copies.iter().zip(views) {
                assert_eq!(
                    (view.path(), view.id(), view.mode(), view.file_size(), view.mtime()),
                    (copy.path.as_slice(), copy.id, copy.mode, copy.file_size, copy.mtime)
                );
                assert_eq!((view.flags(), view.flags_extended()), (copy.flags, copy.flags_extended));
                assert_eq!(format!("{:?}", view.to_entry()), format!("{copy:?}"));
            }
        }
    }

    /// Where the remembered trees say that the index is HEAD's, the comparison of every entry says so too; and they say it
    /// wherever they can.
    #[test]
    fn an_index_is_known_as_a_tree_only_when_every_entry_is() {
        use super::super::integrate::staged_in;
        type Edit = fn(&Repository, &mut Index);
        fn entry(index: &Index, path: &str) -> git2::IndexEntry {
            index.get_path(std::path::Path::new(path), 0).unwrap()
        }
        let nothing: Edit = |_, _| {};
        // (the edit, whether something is staged then, whether the trees say that nothing is)
        let cases: [(&str, Edit, bool, bool); 13] = [
            ("nothing", nothing, false, true),
            ("a folder forgotten", |_, index| index.add(&entry(index, "dir/sub/c")).unwrap(), false, true),
            ("a file at the top forgotten", |_, index| index.add(&entry(index, "a")).unwrap(), false, true),
            ("no trees", |_, index| index.set_tree_cache(&[]).unwrap(), false, false),
            (
                "another content",
                |repo, index| {
                    let id = repo.blob(b"new").unwrap();
                    index.add(&git2::IndexEntry { id, ..entry(index, "dir/sub/c") }).unwrap()
                },
                true,
                false,
            ),
            (
                "another mode",
                |_, index| index.add(&git2::IndexEntry { mode: 0o100755, ..entry(index, "dir/b") }).unwrap(),
                true,
                false,
            ),
            (
                "a new file",
                |_, index| index.add(&git2::IndexEntry { path: b"dir/new".to_vec(), ..entry(index, "a") }).unwrap(),
                true,
                false,
            ),
            (
                "a new last file",
                |_, index| index.add(&git2::IndexEntry { path: b"zz".to_vec(), ..entry(index, "a") }).unwrap(),
                true,
                false,
            ),
            ("a file gone", |_, index| index.remove(std::path::Path::new("dir/b"), 0).unwrap(), true, false),
            ("a folder gone", |_, index| index.remove(std::path::Path::new("dir/sub/c"), 0).unwrap(), true, false),
            (
                "a conflict",
                |_, index| {
                    let entry = entry(index, "dir/b");
                    index.remove(std::path::Path::new("dir/b"), 0).unwrap();
                    index.add(&git2::IndexEntry { flags: 2 << 12, ..entry }).unwrap()
                },
                true,
                false,
            ),
            (
                "a file added with -N",
                |_, index| {
                    let new = git2::IndexEntry { path: b"dir/new".to_vec(), ..entry(index, "a") };
                    index.add(&git2::IndexEntry { flags_extended: INTENT_TO_ADD, ..new }).unwrap()
                },
                true,
                false,
            ),
            (
                "a skipped entry with another content",
                |repo, index| {
                    let id = repo.blob(b"new").unwrap();
                    index.add(&git2::IndexEntry { id, flags_extended: 0x4000, ..entry(index, "dir/b") }).unwrap()
                },
                true,
                false,
            ),
        ];
        let folder = std::env::temp_dir().join(format!("simplegit-known-tree-{}", crate::revisions::unique_name()));
        let repo = Repository::init(&folder).unwrap();
        let blob = repo.blob(b"text").unwrap();
        // (`dir.x` comes before `dir/` in an index and in a tree; one mode is that of an early Git)
        let mut index = Format::Sha1.new_index().unwrap();
        for path in ["a", "dir.x", "dir/b", "dir/sub/c", "dir0", "other/d"] {
            index.add(&git2::IndexEntry { path: path.into(), ..plain_entry(blob) }).unwrap();
        }
        let usual = write(&repo, &mut index, false).unwrap();
        let early = {
            // (libgit2 makes no such tree)
            let odb = repo.odb().unwrap();
            let mut text = odb.read(usual).unwrap().data().to_vec();
            assert!(text.starts_with(b"100644 a\0"));
            text[..6].copy_from_slice(b"100664");
            odb.write(ObjectType::Tree, &text).unwrap()
        };
        for tree in [usual, early] {
            for (name, edit, staged, known) in &cases {
                let mut index = Format::Sha1.new_index().unwrap();
                index.read_tree(&repo.find_tree(tree).unwrap()).unwrap();
                let entries: Vec<_> = index.iter().collect();
                for entry in entries.iter().filter(|entry| entry.mode == 0o100664) {
                    let trees = index.tree_cache().unwrap();
                    index.add(&git2::IndexEntry { mode: 0o100644, ..copy_of(entry) }).unwrap();
                    index.set_tree_cache(&trees).unwrap();
                }
                edit(&repo, &mut index);
                forget_if_wrong(&repo, &mut index).unwrap();
                let compared = staged_in(&repo, &index, tree).unwrap();
                assert_eq!(!compared.is_empty(), *staged, "{name}: {compared:?}");
                assert_eq!(is_known_as(&repo, &index, tree).unwrap(), *known, "{name}, early mode {}", tree == early);
            }
        }
        drop(repo);
        let _ = std::fs::remove_dir_all(folder);
    }

    fn plain_entry(id: Oid) -> git2::IndexEntry {
        let time = git2::IndexTime::new(1, 0);
        git2::IndexEntry {
            ctime: time,
            mtime: time,
            dev: 0,
            ino: 0,
            mode: 0o100644,
            uid: 0,
            gid: 0,
            file_size: 4,
            id,
            flags: 0,
            flags_extended: 0,
            path: Vec::new(),
        }
    }

    fn copy_of(entry: &git2::IndexEntry) -> git2::IndexEntry {
        git2::IndexEntry { path: entry.path.clone(), ..plain_entry(entry.id) }
    }

    /// Another handle of the same index takes all entries out while they are looked at: they stay where they are.
    #[test]
    fn a_view_outlives_its_entry_in_the_index() {
        let folder = std::env::temp_dir().join(format!("simplegit-views-{}", crate::revisions::unique_name()));
        let repo = Repository::init(&folder).unwrap();
        let mut index = repo.index().unwrap();
        for number in 0..500 {
            std::fs::write(folder.join(format!("file{number:03}")), "text").unwrap();
        }
        index.add_all(["*"], git2::IndexAddOption::DEFAULT, None).unwrap();
        let mut views = index.views().unwrap();
        let mut entries = views.iter();
        let first = entries.next().unwrap();
        let mut other = repo.index().unwrap();
        other.clear().unwrap();
        for number in 0..500 {
            std::fs::write(folder.join(format!("other{number:03}")), "other").unwrap();
        }
        other.add_all(["other*"], git2::IndexAddOption::DEFAULT, None).unwrap();
        assert_eq!(first.path(), b"file000");
        let rest: Vec<String> = entries.map(|entry| String::from_utf8(entry.path().to_vec()).unwrap()).collect();
        assert_eq!(rest, (1..500).map(|number| format!("file{number:03}")).collect::<Vec<_>>());
        drop(views);
        assert_eq!((index.len(), other.len()), (500, 500));
        assert!(index.iter().all(|entry| entry.path.starts_with(b"other")));
        drop((index, other, repo));
        let _ = std::fs::remove_dir_all(folder);
    }

    /// Deep folders are libgit2's work, with the same answer.
    #[test]
    fn deep_folders_give_the_tree_that_libgit2_makes() {
        let folder = std::env::temp_dir().join(format!("simplegit-deep-index-{}", crate::revisions::unique_name()));
        let repo = Repository::init(&folder).unwrap();
        let ids = Format::of(&repo).unwrap();
        let blob = repo.blob(b"text\n").unwrap();
        // (a path of 10,000 bytes is no path on Windows)
        let deepest = if cfg!(windows) { 1_500 } else { crate::native::MAX_TREE_DEPTH };
        for depth in [MAX_DEPTH - 1, MAX_DEPTH, MAX_DEPTH + 1, 1_500, deepest, 5_000] {
            if cfg!(windows) && depth > deepest {
                continue;
            }
            let index = || {
                let mut index = ids.new_index().unwrap();
                for path in [[&b"a/".repeat(depth)[..], b"f"].concat(), b"z".to_vec()] {
                    let time = git2::IndexTime::new(0, 0);
                    let entry = git2::IndexEntry {
                        ctime: time,
                        mtime: time,
                        dev: 0,
                        ino: 0,
                        mode: 0o100644,
                        uid: 0,
                        gid: 0,
                        file_size: 0,
                        id: blob,
                        flags: 0,
                        flags_extended: 0,
                        path,
                    };
                    index.add(&entry).unwrap();
                }
                index
            };
            let (mut ours, mut theirs) = (index(), index());
            // (deeper than a tree is read: both say so)
            if depth > crate::native::MAX_TREE_DEPTH {
                let said = theirs.write_tree_to(&repo).unwrap_err();
                assert!(said.message().contains("tree depth"), "{said}");
                assert_eq!(write(&repo, &mut ours, false).unwrap_err().message(), said.message());
                continue;
            }
            let right = theirs.write_tree_to(&repo).unwrap();
            assert_eq!(write(&repo, &mut ours, false).unwrap(), right, "{depth} folders");
            forget_if_wrong(&repo, &mut ours).unwrap();
            assert_eq!(write(&repo, &mut ours, false).unwrap(), right, "{depth} folders, remembered");
        }
        drop(repo);
        let _ = std::fs::remove_dir_all(folder);
    }
}
