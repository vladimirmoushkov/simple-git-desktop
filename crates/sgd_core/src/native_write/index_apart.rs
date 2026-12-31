//! What a tree and an index do not have alike, from one walk through both.
//!
//! A folder that the index remembers with the id that the tree has for it is not opened, so its tree need not be there, as with
//! Git (`an_object_that_an_abort_does_not_need_may_be_missing` in `native_abort.rs`).

use super::checkout_guards::{Leaf, side};
use super::index_tree::{Entry, count_below, entries_of, whole};
use super::kept_trees::{FOLDER, Raw, Trees};
use crate::cache_tree::{Node, Nodes};
use crate::object_id::Format;
use git2::{Error, Index, Oid, Repository};
use std::cmp::Ordering;

/// A path of one of the two, or of both and not alike. A file on one side and a folder on the other are several.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Apart {
    pub path: Vec<u8>,
    pub tree: Leaf,
    /// The ordinary entry. A path in conflict has one only in a damaged index.
    pub index: Leaf,
    /// How many versions of a conflict the index has there, with any it is listed whatever the tree has; 0: no conflict.
    pub versions: usize,
}

/// A folder that is to be gone through: all that the index has below it, its path with a slash, and what is known of it.
struct Folder<'e, 'n> {
    entries: &'e [Entry<'e>],
    path: Vec<u8>,
    tree: Option<Oid>,
    node: Option<Node<'n>>,
}

/// What `tree` and `index` do not have alike, by path. What the index remembers of its trees is known to be right
/// ([`super::index_tree::forget_if_wrong`]). A file that was added with `git add -N` is there, with the content that its entry
/// has: none (`a_refused_abort_of_a_merge_changes_nothing`).
pub(super) fn apart(repo: &Repository, index: &Index, tree: Oid) -> Result<Vec<Apart>, Error> {
    let (ids, trees) = (Format::of(repo)?, Trees::of(repo)?);
    let remembered = index.tree_cache()?;
    let nodes = whole(&remembered, ids);
    let mut views = index.views()?;
    let entries = entries_of(&mut views);
    let mut found: Vec<Apart> = Vec::new();
    let node = nodes.as_ref().map(Nodes::root);
    // (a list, so that no depth of folders is too much)
    let mut open = vec![Folder { entries: &entries, path: Vec::new(), tree: Some(tree), node }];
    while let Some(Folder { entries: mut rest, path: above, tree, node }) = open.pop() {
        if let (Some(node), Some(tree)) = (node, tree)
            && node.entries() >= 0
            && node.id() == tree.as_bytes()
        {
            continue;
        }
        let text = tree.map(|id| trees.read(id)).transpose()?.flatten();
        let named;
        let of_tree: Vec<Raw<'_>> = match text.as_ref().and_then(|text| text.entries()) {
            Some(raw) => raw.collect(),
            None => {
                named = side(repo, &above, tree)?;
                let raw = named.iter().map(|((_, path), id, mode)| Raw {
                    mode: *mode,
                    name: &path[above.len()..],
                    id: id.as_bytes(),
                });
                let mut raw: Vec<Raw<'_>> = raw.collect();
                raw.sort_by(Raw::order);
                raw
            }
        };
        let mut of_tree = of_tree.into_iter().peekable();
        let mut folders = 0;
        loop {
            if let (Some(raw), Some(entry)) = (of_tree.peek(), rest.first())
                && raw.mode == entry.mode
                && raw.id == entry.id.as_bytes()
                && raw.name == &entry.path[above.len()..]
                && entry.stage == 0
                // (in a damaged index the versions of a conflict can follow the ordinary entry)
                && rest.get(1).is_none_or(|next| next.stage == 0)
            {
                of_tree.next();
                rest = &rest[1..];
                continue;
            }
            // the next file or folder of the index
            let here = rest.first().map(|first| {
                let name = &first.path[above.len()..];
                match name.iter().position(|byte| *byte == b'/') {
                    Some(end) => {
                        let folder = &first.path[..above.len() + end + 1];
                        (Raw { mode: FOLDER, name: &name[..end], id: b"" }, count_below(rest, folder))
                    }
                    None => {
                        let sides = rest.iter().take_while(|entry| entry.path == first.path).count();
                        (Raw { mode: first.mode, name, id: first.id.as_bytes() }, sides)
                    }
                }
            });
            let order = match (of_tree.peek(), &here) {
                (Some(raw), Some((here, _))) => raw.order(here),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => break,
            };
            let there = if order.is_le() { of_tree.next() } else { None };
            let (below, here) = match here.filter(|_| order.is_ge()) {
                Some((here, count)) => {
                    let (below, after) = rest.split_at(count);
                    rest = after;
                    (below, Some(here))
                }
                None => (&rest[..0], None),
            };
            let Some(any) = here.or(there) else { break };
            let path = [above.as_slice(), any.name].concat();
            if any.mode == FOLDER {
                let node = here.and_then(|here| {
                    folders += 1;
                    node.and_then(|node| node.child(here.name, folders - 1))
                });
                let tree = there.map(|there| ids.id_of(there.id)).transpose()?;
                open.push(Folder { entries: below, path: [path.as_slice(), b"/"].concat(), tree, node });
                continue;
            }
            let tree = there.map(|there| Ok::<_, Error>((ids.id_of(there.id)?, there.mode))).transpose()?;
            let versions = below.iter().filter(|entry| entry.stage != 0).count();
            let index = below.first().filter(|entry| entry.stage == 0).map(|entry| (entry.id, entry.mode));
            if versions > 0 || tree != index {
                found.push(Apart { path, tree, index, versions });
            }
        }
    }
    found.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_write::index_tree;
    use git2::{IndexEntry, IndexTime, ObjectType};
    use std::collections::BTreeMap;

    const FILE: u32 = 0o100_644;
    type Files = BTreeMap<Vec<u8>, (Oid, u32)>;

    fn entry(path: &[u8], (id, mode): (Oid, u32), stage: u16) -> IndexEntry {
        let time = IndexTime::new(0, 0);
        IndexEntry {
            ctime: time,
            mtime: time,
            dev: 0,
            ino: 0,
            mode,
            uid: 0,
            gid: 0,
            file_size: 0,
            id,
            flags: stage << 12,
            flags_extended: 0,
            path: path.to_vec(),
        }
    }

    /// The tree of `files`, as Git writes it.
    fn tree_of(repo: &Repository, files: &Files) -> Oid {
        let mut index = Format::of(repo).unwrap().new_index().unwrap();
        files.iter().for_each(|(path, leaf)| index.add(&entry(path, *leaf, 0)).unwrap());
        index.write_tree_to(repo).unwrap()
    }

    /// Many small trees and indexes against the lists of their files. Names that sort otherwise as folders (`a`, `a.b`, `a/b`), a
    /// file on one side and a folder on the other, links, submodules, conflicts, with nothing remembered and with much.
    #[test]
    fn what_is_apart_is_what_the_lists_of_files_say() {
        let top = std::env::temp_dir().join(format!("sgd-apart-{}", std::process::id()));
        let repo = Repository::init_bare(&top).unwrap();
        let blobs: Vec<Oid> = ["one", "two", "three"].map(|text| repo.blob(text.as_bytes()).unwrap()).to_vec();
        let names = ["a", "a.b", "a/b", "a/b/c", "a/c", "a0", "b/a", "b/a.b/c", "b/b/b", "c"];
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut random = |below: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % below as u64) as usize
        };
        let (mut rows, mut skipped, mut conflicts, mut damaged) = (0, 0, 0, 0);
        for round in 0..5_000 {
            let some = |random: &mut dyn FnMut(usize) -> usize, like: Option<&Files>| -> Files {
                let mut files = Files::new();
                for name in names {
                    let name = name.as_bytes().to_vec();
                    let known = like.and_then(|like| like.get(&name)).copied();
                    let new = (blobs[random(3)], [FILE, FILE, 0o100_755, 0o120_000, 0o160_000][random(5)]);
                    let leaf = match (like.is_some(), random(8)) {
                        (true, 0..=6) => known,
                        (false, 0..=3) => None,
                        _ => Some(new),
                    };
                    // (no file where a folder is, nor the other way round)
                    let is_free = files.keys().all(|other: &Vec<u8>| !name.starts_with(&[other, &b"/"[..]].concat()));
                    if let Some(leaf) = leaf.filter(|_| is_free) {
                        files.insert(name, leaf);
                    }
                }
                files
            };
            let in_tree = some(&mut random, None);
            let in_index = some(&mut random, Some(&in_tree));
            let tree = tree_of(&repo, &in_tree);
            let mut index = Format::of(&repo).unwrap().new_index().unwrap();
            in_index.iter().for_each(|(path, leaf)| index.add(&entry(path, *leaf, 0)).unwrap());
            if round % 3 > 0 {
                index_tree::remember(&repo, &mut index, if round % 3 == 1 { tree } else { tree_of(&repo, &in_index) })
                    .unwrap();
            }
            let mut right: BTreeMap<Vec<u8>, Apart> = BTreeMap::new();
            for path in in_tree.keys().chain(in_index.keys()) {
                let (tree, index) = (in_tree.get(path).copied(), in_index.get(path).copied());
                if tree != index {
                    right.insert(path.clone(), Apart { path: path.clone(), tree, index, versions: 0 });
                }
            }
            if random(3) == 0 {
                let path = names[random(names.len())].as_bytes().to_vec();
                let is_free = in_index.keys().all(|other| {
                    let below = |a: &[u8], b: &[u8]| a.starts_with(&[b, b"/"].concat());
                    !below(other, &path) && !below(&path, other)
                });
                if is_free {
                    let is_damaged = random(4) == 0;
                    if !is_damaged {
                        // (it is an error where there was none)
                        let _ = index.remove(std::path::Path::new(std::str::from_utf8(&path).unwrap()), 0);
                    }
                    let kept = in_index.get(&path).copied().filter(|_| is_damaged);
                    (1..=3).for_each(|stage| index.add(&entry(&path, (blobs[0], FILE), stage)).unwrap());
                    let tree = in_tree.get(&path).copied();
                    right.insert(path.clone(), Apart { path, tree, index: kept, versions: 3 });
                    damaged += usize::from(kept.is_some());
                    conflicts += 1;
                }
            }
            skipped += usize::from(!index.tree_cache().unwrap().is_empty());
            let found = apart(&repo, &index, tree).unwrap();
            assert_eq!(found, right.into_values().collect::<Vec<_>>(), "round {round}: {in_tree:?} {in_index:?}");
            rows += found.len();
        }
        let counts = (rows, skipped, conflicts, damaged);
        assert!(rows > 5_000 && skipped > 1_000 && conflicts > 300 && damaged > 100, "{counts:?}");
        drop(repo);
        std::fs::remove_dir_all(&top).unwrap();
    }

    /// The mode that an early Git wrote into trees is an ordinary file's, and a tree out of order is read as libgit2 reads it.
    #[test]
    fn trees_that_git_does_not_write_any_more_are_read() {
        let top = std::env::temp_dir().join(format!("sgd-apart-odd-{}", std::process::id()));
        let repo = Repository::init_bare(&top).unwrap();
        let blob = repo.blob(b"one").unwrap();
        let mut index = Format::of(&repo).unwrap().new_index().unwrap();
        for name in ["a", "b"] {
            index.add(&entry(name.as_bytes(), (blob, FILE), 0)).unwrap();
        }
        for (modes, names) in [(["100664", "100644"], ["a", "b"]), (["100644", "100644"], ["b", "a"])] {
            let text = std::iter::zip(modes, names)
                .flat_map(|(mode, name)| [format!("{mode} {name}\0").as_bytes(), blob.as_bytes()].concat());
            let tree = repo.odb().unwrap().write(ObjectType::Tree, &text.collect::<Vec<u8>>()).unwrap();
            assert_eq!(apart(&repo, &index, tree).unwrap(), [], "{modes:?} {names:?}");
        }
        drop((index, repo));
        std::fs::remove_dir_all(&top).unwrap();
    }
}
