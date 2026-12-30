//! What two trees have different. Only the folders whose id differs are opened: a commit that touches one file of a tree with
//! a hundred thousand reads the trees on the way to it, not all of them.
//!
//! A commit that changes files all over a large checkout has thousands of small folders to compare. So the bytes of the two
//! trees are walked side by side, line by line, and nothing is kept of a line that both have. That needs lines in Git's order: a
//! pair of folders that is not plainly so is compared by name (`by_name`). When something can't be read, the whole comparison is
//! made again that way: the words of the error are libgit2's then, and one folder is named, whichever pairs came first.

use crate::native::{TreeDelta, check_tree_depth};
use crate::object_id::Format;
use git2::{Delta, ObjectType, Odb, OdbObject, Oid, Repository};
use std::cmp::Ordering;
use std::collections::BTreeMap;

const KIND: u32 = 0o170_000;
const TREE: u32 = 0o040_000;

/// The changed files between two trees (`before` None: an empty one), sorted by path, as libgit2's tree comparison with
/// type changes lists them. A name that is not text is shown with the replacement character (`TreeDelta::text`). Modes are
/// read as Git reads them (`a_mode_is_taken_as_git_takes_it`: a regular file is 100644 or 100755, whatever bits an old Git
/// stored). The folders are walked with a list of pending pairs, not by recursion: a tree a thousand folders deep must not
/// use the thread's stack (History runs on a pool thread with 1 MiB). Err is what could not be read, named.
pub(crate) fn tree_deltas(
    repo: &Repository,
    before: Option<Oid>,
    after: Oid,
    stop: &dyn Fn() -> bool,
) -> Result<Vec<TreeDelta>, String> {
    let odb = repo.odb().ok();
    compared(repo, odb.as_ref(), before, after, stop).or_else(|_| compared(repo, None, before, after, stop))
}

/// Two folders in the same place: where they are, the old tree, the new tree, how deep. One of them can be missing.
struct Pair {
    prefix: Vec<u8>,
    old: Option<Oid>,
    new: Option<Oid>,
    depth: usize,
}

/// The comparison. `lines`: the pairs are compared line by line where that is possible, from these objects.
fn compared(
    repo: &Repository,
    lines: Option<&Odb<'_>>,
    before: Option<Oid>,
    after: Oid,
    stop: &dyn Fn() -> bool,
) -> Result<Vec<TreeDelta>, String> {
    let mut found = Found { pending: Vec::new(), files: Vec::new() };
    if before != Some(after) {
        found.pending.push(Pair { prefix: Vec::new(), old: before, new: Some(after), depth: 0 });
    }
    while let Some(pair) = found.pending.pop() {
        // (the caller knows why it stopped and says so in its own words)
        if stop() {
            return Err("the read was stopped".to_string());
        }
        check_tree_depth(pair.depth).map_err(|error| format!("fatal: {error}"))?;
        let is_done = match lines {
            Some(odb) => found.by_line(odb, &pair).map_err(|error| error.message().to_string())?,
            None => false,
        };
        if !is_done {
            found.by_name(repo, &pair)?;
        }
    }
    found.files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(found.files)
}

/// What is known so far: the pairs of folders still to compare, and the changed files.
struct Found {
    pending: Vec<Pair>,
    files: Vec<TreeDelta>,
}

impl Found {
    /// Compares the entries of two folders by their names. The trees are read by libgit2, which says what is wrong with one.
    fn by_name(&mut self, repo: &Repository, pair: &Pair) -> Result<(), String> {
        type Entries = BTreeMap<Vec<u8>, (Oid, u32)>;
        let entries = |id: Option<Oid>| -> Result<Entries, String> {
            let Some(id) = id else { return Ok(Entries::new()) };
            let tree = repo.find_tree(id).map_err(|e| format!("the tree {id} could not be read: {}", e.message()))?;
            let entry = |entry: git2::TreeEntry<'_>| {
                (entry.name_bytes().to_vec(), (entry.id(), crate::file_mode::recorded(entry.filemode_raw() as u32)))
            };
            Ok(tree.iter().map(entry).collect())
        };
        let (before, after) = (entries(pair.old)?, entries(pair.new)?);
        for name in before.keys().chain(after.keys().filter(|name| !before.contains_key(*name))) {
            match (before.get(name).copied(), after.get(name).copied()) {
                (Some(old), Some(new)) if is_tree(old) == is_tree(new) => self.on_both_sides(pair, name, old, new),
                (old, new) => {
                    old.into_iter().for_each(|old| self.on_one_side(pair, name, old, false));
                    new.into_iter().for_each(|new| self.on_one_side(pair, name, new, true));
                }
            }
        }
        Ok(())
    }

    /// Compares the bytes of two trees side by side. False, and nothing is changed: a line can't be taken as it stands.
    fn by_line(&mut self, odb: &Odb<'_>, pair: &Pair) -> Result<bool, git2::Error> {
        let read = |id: Option<Oid>| id.map(|id| odb.read(id)).transpose();
        let (old, new) = (read(pair.old)?, read(pair.new)?);
        if [&old, &new].into_iter().flatten().any(|object| object.kind() != ObjectType::Tree) {
            return Ok(false);
        }
        let format = pair.old.or(pair.new).map_or(Format::Sha1, Format::of_id);
        let (pending, files) = (self.pending.len(), self.files.len());
        let is_done = self.side_by_side(pair, Lines::of(data(&old), format), Lines::of(data(&new), format)).is_some();
        if !is_done {
            self.pending.truncate(pending);
            self.files.truncate(files);
        }
        Ok(is_done)
    }

    fn side_by_side(&mut self, pair: &Pair, mut olds: Lines<'_>, mut news: Lines<'_>) -> Option<()> {
        let (mut old, mut new) = (olds.next()?, news.next()?);
        loop {
            // (a file and a folder of one name are not equal: Git has them in different places)
            let order = match (&old, &new) {
                (None, None) => return Some(()),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (Some(old), Some(new)) => old.order(new),
            };
            match (&old, &new) {
                (Some(old), Some(new)) if order.is_eq() => {
                    if old.whole != new.whole {
                        self.on_both_sides(pair, old.name, olds.entry(old)?, news.entry(new)?);
                    }
                }
                (Some(old), _) if order.is_lt() => self.on_one_side(pair, old.name, olds.entry(old)?, false),
                (_, Some(new)) => self.on_one_side(pair, new.name, news.entry(new)?, true),
                _ => {}
            }
            if order.is_le() {
                old = olds.next()?;
            }
            if order.is_ge() {
                new = news.next()?;
            }
        }
    }

    /// `name` is a folder on both sides, or on none.
    fn on_both_sides(&mut self, pair: &Pair, name: &[u8], old: (Oid, u32), new: (Oid, u32)) {
        if is_tree(old) {
            if old.0 != new.0 {
                self.pending.push(pair.below(name, Some(old.0), Some(new.0)));
            }
        } else if old != new {
            let status = if old.1 & KIND != new.1 & KIND { Delta::Typechange } else { Delta::Modified };
            self.files.push(TreeDelta { status, path: join(&pair.prefix, name), old: Some(old), new: Some(new) });
        }
    }

    /// `name` is on one side only. Everything in a folder is added or deleted then.
    fn on_one_side(&mut self, pair: &Pair, name: &[u8], entry: (Oid, u32), is_new: bool) {
        let (status, old, new) =
            if is_new { (Delta::Added, None, Some(entry)) } else { (Delta::Deleted, Some(entry), None) };
        if is_tree(entry) {
            self.pending.push(pair.below(name, old.map(|(id, _)| id), new.map(|(id, _)| id)));
        } else {
            self.files.push(TreeDelta { status, path: join(&pair.prefix, name), old, new });
        }
    }
}

impl Pair {
    fn below(&self, name: &[u8], old: Option<Oid>, new: Option<Oid>) -> Pair {
        Pair { prefix: join(&self.prefix, name), old, new, depth: self.depth + 1 }
    }
}

/// No object: the lines of an empty tree.
fn data<'o>(object: &'o Option<OdbObject<'_>>) -> &'o [u8] {
    object.as_ref().map_or(&[], |object| object.data())
}

fn join(prefix: &[u8], name: &[u8]) -> Vec<u8> {
    if prefix.is_empty() { name.to_vec() } else { [prefix, b"/", name].concat() }
}

fn is_tree(entry: (Oid, u32)) -> bool {
    entry.1 & KIND == TREE
}

/// A line of a tree: the mode in octal digits, a space, the name, a zero byte, the id.
struct Line<'t> {
    whole: &'t [u8],
    mode: u32,
    name: &'t [u8],
    id: &'t [u8],
}

impl Line<'_> {
    /// Git's order: by name, that of a folder as if it ended with a slash.
    fn order(&self, other: &Line<'_>) -> Ordering {
        let both = self.name.len().min(other.name.len());
        let end = |line: &Line<'_>| line.name.get(both).copied().unwrap_or(if line.is_tree() { b'/' } else { 0 });
        self.name[..both].cmp(&other.name[..both]).then_with(|| end(self).cmp(&end(other)))
    }

    fn is_tree(&self) -> bool {
        self.mode & KIND == TREE
    }
}

/// The lines of a tree in Git's order, each name once.
struct Lines<'t> {
    rest: &'t [u8],
    format: Format,
    last: Option<(&'t [u8], u32)>,
}

impl<'t> Lines<'t> {
    fn of(bytes: &'t [u8], format: Format) -> Lines<'t> {
        Lines { rest: bytes, format, last: None }
    }

    /// The next line, or that there is none. None: it isn't one that every reader takes for the same, or not in its place.
    fn next(&mut self) -> Option<Option<Line<'t>>> {
        if self.rest.is_empty() {
            return Some(None);
        }
        // (up to six digits: what else libgit2 takes for a mode, it reads)
        let digits = self.rest.iter().take(7).position(|byte| *byte == b' ').filter(|digits| *digits > 0)?;
        let mode = self.rest[..digits]
            .iter()
            .try_fold(0_u32, |mode, digit| matches!(digit, b'0'..=b'7').then(|| mode << 3 | u32::from(digit - b'0')))?;
        let named = &self.rest[digits + 1..];
        // (a slash is no part of a name)
        let end = named.iter().position(|byte| matches!(byte, 0 | b'/')).filter(|end| *end > 0 && named[*end] == 0)?;
        let id = named.get(end + 1..end + 1 + self.format.raw_len())?;
        let (whole, rest) = self.rest.split_at(digits + 1 + end + 1 + id.len());
        let line = Line { whole, mode, name: &named[..end], id };
        if mode > u32::from(u16::MAX) || end > usize::from(u16::MAX) || !self.is_in_its_place(&line) {
            return None;
        }
        self.last = Some((line.name, mode));
        self.rest = rest;
        Some(Some(line))
    }

    /// Whether the line comes after the last one. A file with the name of a folder is before it, and between the two are only
    /// names that begin with theirs (`a`, `a-b`, `a/`): so a folder is not taken here behind such a name.
    fn is_in_its_place(&self, line: &Line<'_>) -> bool {
        let Some((name, mode)) = self.last else { return true };
        let last = Line { whole: &[], mode, name, id: &[] };
        last.order(line).is_lt() && !(line.is_tree() && name.starts_with(line.name))
    }

    fn entry(&self, line: &Line<'_>) -> Option<(Oid, u32)> {
        Some((self.format.id_of(line.id).ok()?, crate::file_mode::recorded(line.mode)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (a fixed row of numbers: the same trees in every run)
    fn next(state: &mut u64, below: usize) -> usize {
        *state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((*state >> 33) % below as u64) as usize
    }

    type Entries = Vec<(&'static str, &'static [u8], Oid)>;

    fn bytes(entries: &Entries) -> Vec<u8> {
        entries
            .iter()
            .flat_map(|(mode, name, id)| [mode.as_bytes(), b" ", name, b"\0", id.as_bytes()].concat())
            .collect()
    }

    fn in_order(entries: &mut Entries) {
        let key = |(mode, name, _): &(&str, &[u8], Oid)| [name, &b"/"[..usize::from(mode.ends_with("40000"))]].concat();
        entries.sort_by_key(key);
    }

    /// `NAMES` has those that Git sorts apart as a file and as a folder.
    const NAMES: [&[u8]; 9] = [b"a", b"a-b", b"a.c", b"a0", b"ab", b"b", b"b\xff", b"Case", b"case"];

    /// What the two ways list for the same trees: also for trees that are not in order, have a name twice or are cut off.
    #[test]
    fn line_by_line_and_by_name_the_answer_is_the_same() {
        let folder = std::env::temp_dir().join(format!("sgd-tree-lines-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let formats = [(Format::Sha1, git2::ObjectFormat::Sha1), (Format::Sha256, git2::ObjectFormat::Sha256)];
        for (format, kind) in formats {
            let mut options = git2::RepositoryInitOptions::new();
            options.bare(true).object_format(kind);
            let repo = Repository::init_opts(folder.join(format!("{format:?}")), &options).unwrap();
            let odb = repo.odb().unwrap();
            let blobs: Vec<Oid> = (0..3).map(|n| odb.write(ObjectType::Blob, &[b'0' + n]).unwrap()).collect();
            let missing = format.hash(ObjectType::Tree, b"nowhere").unwrap();
            let (mut state, mut below) = (20_261_230_u64, vec![format.hash(ObjectType::Tree, b"").unwrap()]);
            odb.write(ObjectType::Tree, b"").unwrap();
            // how often: line by line, by name, an error
            let mut ways = [0; 3];
            for round in 0..1_500 {
                let mut tree = || {
                    let mut entries: Entries = Vec::new();
                    for name in NAMES {
                        let times = if next(&mut state, 200) == 0 { 2 } else { next(&mut state, 2) };
                        for _ in 0..times {
                            let blob = blobs[next(&mut state, blobs.len())];
                            let inner = below[next(&mut state, below.len())];
                            entries.push(match next(&mut state, 14) {
                                0..=4 => ("100644", name, blob),
                                5 => ("100755", name, blob),
                                6 => ("100664", name, blob),
                                7 => ("120000", name, blob),
                                8 => ("160000", name, blob),
                                9 => ("040000", name, inner),
                                _ => ("40000", name, inner),
                            });
                        }
                    }
                    in_order(&mut entries);
                    if entries.len() > 1 && next(&mut state, 6) == 0 {
                        let (one, other) = (next(&mut state, entries.len()), next(&mut state, entries.len()));
                        entries.swap(one, other);
                    }
                    let mut bytes = bytes(&entries);
                    match next(&mut state, 70) {
                        0 => bytes.truncate(bytes.len().saturating_sub(1 + next(&mut state, 30))),
                        1 => bytes.extend_from_slice([&b"0100644 z\0"[..], blobs[0].as_bytes()].concat().as_slice()),
                        2 => bytes.extend_from_slice([&b"100644 y/z\0"[..], blobs[0].as_bytes()].concat().as_slice()),
                        3 => bytes.extend_from_slice([&b"200000 z\0"[..], blobs[0].as_bytes()].concat().as_slice()),
                        4 => bytes.extend_from_slice([&b"100644 \0"[..], blobs[0].as_bytes()].concat().as_slice()),
                        5 => bytes.extend_from_slice([&b"40000 zz\0"[..], missing.as_bytes()].concat().as_slice()),
                        6 => bytes.extend_from_slice([&b"40000 zz\0"[..], blobs[0].as_bytes()].concat().as_slice()),
                        _ => {}
                    }
                    odb.write(ObjectType::Tree, &bytes).unwrap()
                };
                let (one, other) = (tree(), tree());
                // (few folders are below others: a tree must not have millions of files. And none that can't be read, or most
                // comparisons would be an error)
                if below.len() < 6 && compared(&repo, None, None, one, &|| false).is_ok() {
                    below.push(one);
                }
                let answer = |way: Result<Vec<TreeDelta>, String>| {
                    way.map(|all| all.into_iter().map(|d| (d.status, d.path, d.old, d.new)).collect::<Vec<_>>())
                };
                for before in [Some(other), None] {
                    let by_name = answer(compared(&repo, None, before, one, &|| false));
                    assert_eq!(answer(tree_deltas(&repo, before, one, &|| false)), by_name, "round {round}");
                    let mut found = Found { pending: Vec::new(), files: Vec::new() };
                    let pair = Pair { prefix: b"x".to_vec(), old: before, new: Some(one), depth: 0 };
                    let is_by_line = found.by_line(&odb, &pair).unwrap();
                    assert!(is_by_line || (found.pending.is_empty() && found.files.is_empty()), "round {round}");
                    ways[if by_name.is_err() { 2 } else { usize::from(!is_by_line) }] += 1;
                }
            }
            assert!(ways.iter().all(|times| *times > 200), "each of them happened: {ways:?}");
        }
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// Most folders of a commit have lines that both trees have: nothing is told about them, and a pair in order is not
    /// compared by name.
    #[test]
    fn what_is_taken_line_by_line() {
        let folder = std::env::temp_dir().join(format!("sgd-tree-line-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let repo = Repository::init_bare(&folder).unwrap();
        let odb = repo.odb().unwrap();
        let blob = |text: &[u8]| odb.write(ObjectType::Blob, text).unwrap();
        let (one, two) = (blob(b"1"), blob(b"2"));
        let inner = odb.write(ObjectType::Tree, &bytes(&vec![("100644", b"f", one)])).unwrap();
        for (entries, is_by_line) in [
            (vec![("100644", &b"a"[..], one), ("40000", b"b", inner)], true),
            (vec![], true),
            // the old way to write the mode of a folder
            (vec![("040000", b"b", inner)], true),
            // a folder in the place of a file, next to names that come between the two
            (vec![("100644", b"a", one), ("100644", b"a-b", one), ("100644", b"b", one)], true),
            (vec![("100644", b"b", one), ("100644", b"a", one)], false),
            (vec![("100644", b"a", one), ("100644", b"a", one)], false),
            (vec![("100644", b"a", one), ("100644", b"a-b", one), ("40000", b"a", inner)], false),
            // (the same without the file: told apart by nobody here)
            (vec![("100644", b"a-b", one), ("40000", b"a", inner)], false),
        ] {
            let changed: Entries = vec![("100644", b"a", two), ("40000", b"b", inner)];
            let (old, new) = (bytes(&entries), bytes(&changed));
            let pair = Pair {
                prefix: Vec::new(),
                old: Some(odb.write(ObjectType::Tree, &old).unwrap()),
                new: Some(odb.write(ObjectType::Tree, &new).unwrap()),
                depth: 0,
            };
            let mut found = Found { pending: Vec::new(), files: Vec::new() };
            assert_eq!(found.by_line(&odb, &pair).unwrap(), is_by_line, "{}", String::from_utf8_lossy(&old));
        }
        let _ = std::fs::remove_dir_all(&folder);
    }
}
