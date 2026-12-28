//! The cache-tree extension (`TREE`) of an index file libgit2 wrote.

use crate::object_id::Format;
use std::cmp::Ordering;
use std::path::Path;

/// The folders of the extension, each before those in it. They are one list, and what goes through them is a loop: how much
/// stack a thread has differs, and folders can be deep.
pub(crate) struct Nodes<'a>(Vec<Item<'a>>);

struct Item<'a> {
    name: &'a [u8],
    counts: &'a [u8],
    entries: i64,
    id: &'a [u8],
    /// The places of the folders in it.
    children: Vec<usize>,
    /// The place after the last folder below it.
    end: usize,
}

/// One folder of [`Nodes`].
#[derive(Clone, Copy)]
pub(crate) struct Node<'n> {
    all: &'n [Item<'n>],
    at: usize,
}

impl<'a> Nodes<'a> {
    pub fn root(&self) -> Node<'_> {
        Node { all: &self.0, at: 0 }
    }

    /// Only when they are in the order of trees.
    pub fn has_a_folder_twice(&self) -> bool {
        self.0.iter().any(|item| item.children.windows(2).any(|two| self.0[two[0]].name == self.0[two[1]].name))
    }

    /// Puts the subfolders in the order of the index's entries and of tree objects, in which a folder's name ends with `/`.
    fn sort_as_trees(&mut self) {
        self.sort_by(|a, b| as_folder(a).cmp(as_folder(b)));
    }

    fn sort_by(&mut self, order: impl Fn(&[u8], &[u8]) -> Ordering) {
        for at in 0..self.0.len() {
            let mut children = std::mem::take(&mut self.0[at].children);
            children.sort_by(|a, b| order(self.0[*a].name, self.0[*b].name));
            self.0[at].children = children;
        }
    }
}

impl<'n> Node<'n> {
    /// How many index entries are below the folder; negative when the node is not valid.
    pub fn entries(self) -> i64 {
        self.all[self.at].entries
    }

    /// The tree's id; none when the counts say the node is not valid.
    pub fn id(self) -> &'n [u8] {
        self.all[self.at].id
    }

    pub fn name(self) -> &'n [u8] {
        self.all[self.at].name
    }

    pub fn folders(self) -> usize {
        self.all[self.at].children.len()
    }

    pub fn children(self) -> impl DoubleEndedIterator<Item = Node<'n>> {
        self.all[self.at].children.iter().map(move |at| Node { all: self.all, at: *at })
    }

    /// The subfolder `name`, which is most often the one at `place`. Only when they are in the order of trees.
    pub fn child(self, name: &[u8], place: usize) -> Option<Node<'n>> {
        let children = &self.all[self.at].children;
        let there = children.get(place).filter(|at| self.all[**at].name == name);
        let at = there.or_else(|| {
            let order = |at: &usize| as_folder(self.all[*at].name).cmp(as_folder(name));
            children.binary_search_by(order).ok().map(|found| &children[found])
        })?;
        Some(Node { all: self.all, at: *at })
    }

    /// It, and every folder below it.
    pub fn with_all_below(self) -> impl Iterator<Item = Node<'n>> {
        (self.at..self.all[self.at].end).map(move |at| Node { all: self.all, at })
    }

    /// Whether a node in it, or it, is valid.
    pub fn has_valid(self) -> bool {
        self.with_all_below().any(|node| node.entries() >= 0)
    }

    /// Writes it as the extension holds it.
    pub fn write(self, out: &mut Vec<u8>) {
        let mut next = vec![self];
        while let Some(node) = next.pop() {
            let item = &node.all[node.at];
            out.extend_from_slice(item.name);
            out.push(0);
            out.extend_from_slice(item.counts);
            out.push(b'\n');
            out.extend_from_slice(item.id);
            next.extend(node.children().rev());
        }
    }
}

fn as_folder(name: &[u8]) -> impl Iterator<Item = &u8> {
    name.iter().chain(b"/")
}

/// Deeper folders than this are neither read here nor made by `native_write::index_tree`: libgit2 makes their trees. An ordinary
/// path has no room for many more.
pub(crate) const MAX_DEPTH: usize = 500;

/// The folder at `at`, with those in it, in the order of trees. `None`: it cannot be read, or is deeper than [`MAX_DEPTH`].
pub(crate) fn parse<'a>(bytes: &'a [u8], at: &mut usize, id_len: usize) -> Option<Nodes<'a>> {
    let mut nodes = parse_as_written(bytes, at, id_len)?;
    nodes.sort_as_trees();
    Some(nodes)
}

fn parse_as_written<'a>(bytes: &'a [u8], at: &mut usize, id_len: usize) -> Option<Nodes<'a>> {
    let mut all: Vec<Item<'a>> = Vec::new();
    // (the folders that the next one is in, each with how many are still to come in it)
    let mut open: Vec<(usize, usize)> = Vec::new();
    loop {
        if open.len() > MAX_DEPTH {
            return None;
        }
        let nul = bytes.get(*at..)?.iter().position(|b| *b == 0)? + *at;
        let name = &bytes[*at..nul];
        let newline = bytes.get(nul + 1..)?.iter().position(|b| *b == b'\n')? + nul + 1;
        let counts = &bytes[nul + 1..newline];
        let (entries, subtrees) = std::str::from_utf8(counts).ok()?.split_once(' ')?;
        let (entries, subtrees): (i64, usize) = (entries.parse().ok()?, subtrees.parse().ok()?);
        *at = newline + 1;
        let id = bytes.get(*at..*at + if entries >= 0 { id_len } else { 0 })?;
        *at += id.len();
        let place = all.len();
        if let Some((parent, _)) = open.last() {
            all[*parent].children.push(place);
        }
        all.push(Item { name, counts, entries, id, children: Vec::new(), end: place + 1 });
        open.push((place, subtrees));
        while let Some((place, left)) = open.last_mut() {
            if *left > 0 {
                *left -= 1;
                break;
            }
            all[*place].end = all.len();
            open.pop();
        }
        if open.is_empty() {
            return Some(Nodes(all));
        }
    }
}

/// Puts the subfolders of the index's cache-tree extension (TREE) in the order Git writes them (the shorter name
/// first, then by bytes; libgit2 keeps the order of the tree objects) and renews the checksum, so that the new
/// worktree's index is the file `git worktree add` leaves. Anything it does not understand leaves the file as libgit2
/// wrote it: the cache-tree is an optimisation, and nobody here believes it (`native_write::index_tree`). `index` is
/// the locked private copy; after an error it may be cut off, and must not become the index.
pub(crate) fn reorder(index: &Path, ids: Format) -> std::io::Result<()> {
    let mut bytes = crate::held_file::read(index)?;
    if reorder_bytes(&mut bytes, ids).is_some() {
        crate::written::write(index, &bytes)?;
    }
    Ok(())
}

fn reorder_bytes(bytes: &mut [u8], ids: Format) -> Option<()> {
    // the header, one extension's header and the checksum
    let end = bytes.len().checked_sub(ids.raw_len()).filter(|end| *end >= 12 + 8)?;
    // the TREE extension: the last one, ending where the checksum starts
    let start = (12..end - 7).rev().find(|&at| {
        &bytes[at..at + 4] == b"TREE"
            && u32::from_be_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize + at + 8 == end
    })?;
    let mut at = start + 8;
    let mut nodes = parse_as_written(bytes, &mut at, ids.raw_len())?;
    if at != end {
        return None;
    }
    let mut out = Vec::with_capacity(end - start - 8);
    nodes.sort_by(|a, b| (a.len(), a).cmp(&(b.len(), b)));
    nodes.root().write(&mut out);
    if out.len() != end - start - 8 {
        return None;
    }
    bytes[start + 8..end].copy_from_slice(&out);
    let sum = ids.file_digest(&bytes[..end]);
    bytes[end..].copy_from_slice(&sum);
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An index without entries whose TREE has the folders in `order` (and an invalid one first).
    fn index(order: &[&str], ids: Format) -> Vec<u8> {
        let mut tree = format!("\x003 {}\n", order.len() + 1).into_bytes();
        tree.extend_from_slice(&vec![1; ids.raw_len()]);
        tree.extend_from_slice(b"z\0-1 0\n");
        for name in order {
            tree.extend_from_slice(format!("{name}\x001 0\n").as_bytes());
            tree.extend_from_slice(&vec![name.len() as u8; ids.raw_len()]);
        }
        let mut bytes = b"DIRC\0\0\0\x02\0\0\0\0TREE".to_vec();
        bytes.extend_from_slice(&(tree.len() as u32).to_be_bytes());
        bytes.extend_from_slice(&tree);
        let sum = ids.file_digest(&bytes);
        bytes.extend_from_slice(&sum);
        bytes
    }

    #[test]
    fn the_folders_come_in_gits_order_in_both_formats() {
        for ids in [Format::Sha1, Format::Sha256] {
            let mut bytes = index(&["long", "bb", "ab"], ids);
            reorder_bytes(&mut bytes, ids).expect("an index this understands");
            assert_eq!(bytes, index(&["ab", "bb", "long"], ids), "{ids:?}");
        }
    }

    #[test]
    fn a_file_of_the_other_format_is_left_alone() {
        let mut bytes = index(&["bb", "a"], Format::Sha256);
        assert!(reorder_bytes(&mut bytes, Format::Sha1).is_none());
        assert_eq!(bytes, index(&["bb", "a"], Format::Sha256));
        assert!(reorder_bytes(&mut [0; 30], Format::Sha1).is_none());
    }
}
