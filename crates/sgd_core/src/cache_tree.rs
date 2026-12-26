//! The cache-tree extension (`TREE`) of an index file libgit2 wrote.

use crate::object_id::Format;
use std::path::Path;

pub(crate) struct Node<'a> {
    pub name: &'a [u8],
    counts: &'a [u8],
    /// How many index entries are below the folder; negative when the node is not valid.
    pub entries: i64,
    /// The tree's id; none when the counts say the node is not valid.
    pub id: &'a [u8],
    pub children: Vec<Node<'a>>,
}

impl Node<'_> {
    /// Puts the subfolders in the order of the index's entries and of tree objects, in which a folder's name ends with `/`.
    pub fn sort_as_trees(&mut self) {
        self.children.sort_by(|a, b| as_folder(a.name).cmp(as_folder(b.name)));
        self.children.iter_mut().for_each(Node::sort_as_trees);
    }

    /// The subfolder `name`, which is most often the one at `place`. Only after [`Node::sort_as_trees`].
    pub fn child(&self, name: &[u8], place: usize) -> Option<&Node<'_>> {
        let there = self.children.get(place).filter(|child| child.name == name);
        there.or_else(|| {
            let found = self.children.binary_search_by(|child| as_folder(child.name).cmp(as_folder(name)));
            found.ok().map(|at| &self.children[at])
        })
    }

    /// Whether a node in it, or it, is valid.
    pub fn has_valid(&self) -> bool {
        self.entries >= 0 || self.children.iter().any(Node::has_valid)
    }

    /// Writes it as the extension holds it.
    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(self.name);
        out.push(0);
        out.extend_from_slice(self.counts);
        out.push(b'\n');
        out.extend_from_slice(self.id);
        self.children.iter().for_each(|child| child.write(out));
    }
}

fn as_folder(name: &[u8]) -> impl Iterator<Item = &u8> {
    name.iter().chain(b"/")
}

/// Deeper folders than this are neither read here nor made by `native_write::index_tree`: libgit2 makes their trees. An ordinary
/// path has no room for many more.
pub(crate) const MAX_DEPTH: usize = 500;

/// The folder at `at`, with those in it. `None`: it cannot be read, or is deeper than [`MAX_DEPTH`].
pub(crate) fn parse<'a>(bytes: &'a [u8], at: &mut usize, id_len: usize) -> Option<Node<'a>> {
    parse_below(bytes, at, id_len, MAX_DEPTH)
}

fn parse_below<'a>(bytes: &'a [u8], at: &mut usize, id_len: usize, depth: usize) -> Option<Node<'a>> {
    let nul = bytes.get(*at..)?.iter().position(|b| *b == 0)? + *at;
    let name = &bytes[*at..nul];
    let newline = bytes.get(nul + 1..)?.iter().position(|b| *b == b'\n')? + nul + 1;
    let counts = &bytes[nul + 1..newline];
    let (entries, subtrees) = std::str::from_utf8(counts).ok()?.split_once(' ')?;
    let (entries, subtrees): (i64, usize) = (entries.parse().ok()?, subtrees.parse().ok()?);
    *at = newline + 1;
    let id = bytes.get(*at..*at + if entries >= 0 { id_len } else { 0 })?;
    *at += id.len();
    let mut children = Vec::new();
    for _ in 0..subtrees {
        children.push(parse_below(bytes, at, id_len, depth.checked_sub(1)?)?);
    }
    Some(Node { name, counts, entries, id, children })
}

fn sort_as_git(node: &mut Node) {
    node.children.sort_by_key(|child| (child.name.len(), child.name));
    node.children.iter_mut().for_each(sort_as_git);
}

/// Puts the subfolders of the index's cache-tree extension (TREE) in the order Git writes them (`subtree_name_cmp`:
/// the shorter name first, then by bytes; libgit2 keeps the order of the tree objects) and renews the checksum, so
/// that the new worktree's index is the file `git worktree add` leaves. Anything it does not understand leaves the
/// file as libgit2 wrote it: the cache-tree is an optimisation, and nobody here believes it (`native_write::index_tree`). `index` is the locked private
/// copy; after an error it may be cut off, and must not become the index.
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
    let mut root = parse(bytes, &mut at, ids.raw_len())?;
    if at != end {
        return None;
    }
    let mut out = Vec::with_capacity(end - start - 8);
    sort_as_git(&mut root);
    root.write(&mut out);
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
