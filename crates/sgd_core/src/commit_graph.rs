//! Git's commit-graph file, read-only: which commits exist, and the positions of their parents, without reading a single
//! commit object. History's whole-history questions (how many commits, which commits no remote has) walk a million
//! commits; through libgit2's revwalk that costs a node and a pack read per commit (about 1 GB at 1,000,000 commits),
//! through the graph a bit per commit.
//!
//! Format (gitformat-commit-graph): an 8-byte header (`CGPH`, version 1, hash version 1 = SHA-1 or 2 = SHA-256, chunk
//! count, number of base graphs), a table of chunks (4-byte id, 8-byte offset), then the chunks: `OIDF` (a 256-entry
//! fanout), `OIDL` (the sorted object names), `CDAT` (per commit: the tree name, two parent positions, the generation
//! and the commit time) and `EDGE` (the parents of an octopus merge). A split graph is a chain of such files named in
//! `commit-graphs/commit-graph-chain`, oldest first; positions count across the chain. The hash length comes from the
//! file's own hash-version byte, so a SHA-256 graph reads the same way.
//!
//! A file that is not exactly as the format says is not used (`None`): the caller walks the objects as before. Nothing
//! here answers from a file it cannot account for.

use crate::object_id::{Format, LONGEST_RAW};
use git2::Oid;
use std::cell::RefCell;
use std::fs::File;
use std::path::Path;

/// How many reads were answered through a commit-graph in this process (for tests).
pub(crate) static USES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

const NO_PARENT: u32 = 0x7000_0000;
const EXTRA_EDGES: u32 = 0x8000_0000;
const LAST_EDGE: u32 = 0x8000_0000;
/// A commit with more parents than this in a graph file is treated as corrupt.
const MAX_PARENTS: usize = 1 << 16;

/// A graph file up to this size is read and checked at once; of a larger one only the pages that are asked for are read, so a
/// question about the newest commits costs the same in a long history. (Not mapped: a mapped file that another computer makes
/// shorter ends the process.)
const WHOLE: u64 = 256 * 1024;
const PAGE: usize = 4096;

enum Data {
    Whole(Vec<u8>),
    Pages { file: File, len: usize, pages: RefCell<Vec<Option<Box<[u8]>>>> },
}

impl Data {
    fn len(&self) -> usize {
        match self {
            Data::Whole(data) => data.len(),
            Data::Pages { len, .. } => *len,
        }
    }

    /// Copies what is at `at`; None when the file does not have it (any more).
    fn read(&self, at: usize, into: &mut [u8]) -> Option<()> {
        let end = at.checked_add(into.len()).filter(|end| *end <= self.len())?;
        let (file, len, pages) = match self {
            Data::Whole(data) => {
                into.copy_from_slice(&data[at..end]);
                return Some(());
            }
            Data::Pages { file, len, pages } => (file, *len, pages),
        };
        let mut pages = pages.borrow_mut();
        let mut done = 0;
        while done < into.len() {
            let (number, from) = ((at + done) / PAGE, (at + done) % PAGE);
            let page = match &mut pages[number] {
                Some(page) => page,
                empty => {
                    let mut page = vec![0; PAGE.min(len - number * PAGE)].into_boxed_slice();
                    crate::pack_commits::read_at(file, &mut page, (number * PAGE) as u64).ok()?;
                    empty.insert(page)
                }
            };
            let part = (page.len() - from).min(into.len() - done);
            into[done..done + part].copy_from_slice(&page[from..from + part]);
            done += part;
        }
        Some(())
    }

    fn array<const N: usize>(&self, at: usize) -> Option<[u8; N]> {
        let mut bytes = [0; N];
        self.read(at, &mut bytes)?;
        Some(bytes)
    }

    fn be32(&self, at: usize) -> Option<u32> {
        Some(u32::from_be_bytes(self.array(at)?))
    }

    fn be64(&self, at: usize) -> Option<u64> {
        Some(u64::from_be_bytes(self.array(at)?))
    }
}

struct GraphFile {
    data: Data,
    count: u32,
    /// The position of this file's first commit in the whole chain.
    first: u32,
    fanout: usize,
    names: usize,
    commits: usize,
    edges: Option<(usize, usize)>,
}

/// One graph file or a chain of them.
pub(crate) struct CommitGraph {
    files: Vec<GraphFile>,
    total: u32,
    hash_len: usize,
}

impl GraphFile {
    /// Checks the structure of one file; `bases` is the number of files before it in the chain.
    fn parse(data: Data, bases: u32, first: u32) -> Option<(GraphFile, usize)> {
        let head: [u8; 8] = data.array(0)?;
        if &head[..4] != b"CGPH" || head[4] != 1 || u32::from(head[7]) != bases {
            return None;
        }
        let hash_len = match head[5] {
            1 => 20,
            2 => 32,
            _ => return None,
        };
        let chunks = usize::from(head[6]);
        let table = 8usize;
        let trailer = hash_len;
        if data.len() < table + (chunks + 1) * 12 + trailer {
            return None;
        }
        let end = data.len() - trailer;
        let (mut fanout, mut names, mut commits, mut edges) = (None, None, None, None);
        let mut previous_offset = table + (chunks + 1) * 12;
        let mut previous_id: Option<[u8; 4]> = None;
        for entry in 0..=chunks {
            let at = table + entry * 12;
            let id: [u8; 4] = data.array(at)?;
            let offset = usize::try_from(data.be64(at + 4)?).ok()?;
            if let Some(before) = previous_id {
                // The offsets only grow, and each chunk lies inside the file before the checksum.
                if offset < previous_offset || offset > end {
                    return None;
                }
                let length = offset - previous_offset;
                match &before {
                    b"OIDF" => fanout = Some((previous_offset, length)),
                    b"OIDL" => names = Some((previous_offset, length)),
                    b"CDAT" => commits = Some((previous_offset, length)),
                    b"EDGE" => edges = Some((previous_offset, length)),
                    _ => {}
                }
            } else if offset < previous_offset {
                return None;
            }
            if entry == chunks {
                if id != [0; 4] {
                    return None; // the table ends with a zero id
                }
            } else if id == [0; 4] {
                return None;
            }
            previous_id = Some(id);
            previous_offset = offset;
        }
        let (fanout_at, fanout_len) = fanout?;
        let (names_at, names_len) = names?;
        let (commits_at, commits_len) = commits?;
        if fanout_len != 256 * 4 {
            return None;
        }
        let mut last = 0u32;
        for slot in 0..256 {
            let value = data.be32(fanout_at + slot * 4)?;
            if value < last {
                return None;
            }
            last = value;
        }
        let count = last;
        if names_len != count as usize * hash_len || commits_len != count as usize * (hash_len + 16) {
            return None;
        }
        // The positions of one file stay below the flag bits that the parent words use.
        if first.checked_add(count)? >= NO_PARENT {
            return None;
        }
        // The names are strictly increasing, so a search can trust them.
        if let Data::Whole(data) = &data {
            let names = &data[names_at..names_at + names_len];
            if !names.chunks_exact(hash_len).is_sorted_by(|a, b| a < b) {
                return None;
            }
        }
        let file = GraphFile { data, count, first, fanout: fanout_at, names: names_at, commits: commits_at, edges };
        Some((file, hash_len))
    }

    /// The name at `local`, in the first `hash_len` bytes.
    fn name(&self, local: u32, hash_len: usize) -> Option<[u8; LONGEST_RAW]> {
        let mut name = [0; LONGEST_RAW];
        self.data.read(self.names + local as usize * hash_len, &mut name[..hash_len])?;
        Some(name)
    }

    fn find(&self, wanted: &[u8], hash_len: usize) -> Option<u32> {
        let slot = *wanted.first()? as usize;
        let mut low = if slot == 0 { 0 } else { self.data.be32(self.fanout + (slot - 1) * 4)? };
        let mut high = self.data.be32(self.fanout + slot * 4)?.min(self.count);
        while low < high {
            let middle = low + (high - low) / 2;
            match self.name(middle, hash_len)?[..hash_len].cmp(wanted) {
                std::cmp::Ordering::Equal => return Some(self.first + middle),
                std::cmp::Ordering::Less => low = middle + 1,
                std::cmp::Ordering::Greater => high = middle,
            }
        }
        None
    }
}

fn read_file(path: &Path) -> Option<Data> {
    let file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len <= WHOLE {
        return std::fs::read(path).ok().map(Data::Whole);
    }
    let len = usize::try_from(len).ok()?;
    Some(Data::Pages { file, len, pages: RefCell::new((0..len.div_ceil(PAGE)).map(|_| None).collect()) })
}

impl CommitGraph {
    /// The graph of a repository's object folder: the single file, else the chain. None when there is none or one is
    /// not usable. A repository with alternates is not read through its graph (the alternates' commits would be missing).
    pub(crate) fn open(objects: &Path) -> Option<CommitGraph> {
        if objects.join("info").join("alternates").exists() {
            return None;
        }
        let info = objects.join("info");
        if let Some(data) = read_file(&info.join("commit-graph")) {
            return CommitGraph::of(vec![data]);
        }
        let chain = std::fs::read_to_string(info.join("commit-graphs").join("commit-graph-chain")).ok()?;
        let mut files = Vec::new();
        for line in chain.lines() {
            let line = line.trim();
            if line.is_empty() || !line.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            files.push(read_file(&info.join("commit-graphs").join(format!("graph-{line}.graph")))?);
        }
        CommitGraph::of(files)
    }

    /// A graph made of the given file contents, oldest first.
    #[cfg(test)]
    pub(crate) fn from_files(contents: Vec<Vec<u8>>) -> Option<CommitGraph> {
        CommitGraph::of(contents.into_iter().map(Data::Whole).collect())
    }

    fn of(contents: Vec<Data>) -> Option<CommitGraph> {
        if contents.is_empty() {
            return None;
        }
        let mut files = Vec::new();
        let mut total = 0u32;
        let mut length = None;
        for (index, data) in contents.into_iter().enumerate() {
            let (file, hash_len) = GraphFile::parse(data, index as u32, total)?;
            if length.is_some_and(|known| known != hash_len) {
                return None;
            }
            length = Some(hash_len);
            total = total.checked_add(file.count)?;
            files.push(file);
        }
        Some(CommitGraph { files, total, hash_len: length? })
    }

    /// The length of an object name in this graph: 20 (SHA-1) or 32 (SHA-256).
    pub(crate) fn hash_len(&self) -> usize {
        self.hash_len
    }

    /// The number of commits in the graph.
    pub(crate) fn len(&self) -> u32 {
        self.total
    }

    /// The position of the commit with this object name, when the graph has it.
    pub(crate) fn find(&self, name: &[u8]) -> Option<u32> {
        if name.len() != self.hash_len {
            return None;
        }
        self.files.iter().rev().find_map(|file| file.find(name, self.hash_len))
    }

    fn file_of(&self, position: u32) -> Option<&GraphFile> {
        self.files.iter().rev().find(|file| position >= file.first && position - file.first < file.count)
    }

    /// The object name at a position.
    pub(crate) fn name(&self, position: u32) -> Option<Oid> {
        let file = self.file_of(position)?;
        let format = [Format::Sha1, Format::Sha256].into_iter().find(|format| format.raw_len() == self.hash_len)?;
        format.id_of(&file.name(position - file.first, self.hash_len)?[..self.hash_len]).ok()
    }

    /// The generation of the commit at `position` (more than that of each of its parents; 0 when the file has none) and its
    /// date in seconds.
    pub(crate) fn generation(&self, position: u32) -> Option<(u32, u64)> {
        let file = self.file_of(position)?;
        let local = (position - file.first) as usize;
        let word = file.data.be64(file.commits + local * (self.hash_len + 16) + self.hash_len + 8)?;
        Some(((word >> 34) as u32, word & ((1 << 34) - 1)))
    }

    /// The name of the tree of the commit at `position`.
    pub(crate) fn tree(&self, position: u32) -> Option<Oid> {
        let file = self.file_of(position)?;
        let local = (position - file.first) as usize;
        let mut name = [0; LONGEST_RAW];
        file.data.read(file.commits + local * (self.hash_len + 16), &mut name[..self.hash_len])?;
        let format = [Format::Sha1, Format::Sha256].into_iter().find(|format| format.raw_len() == self.hash_len)?;
        format.id_of(&name[..self.hash_len]).ok()
    }

    /// The positions of the parents of the commit at `position`, in order, into `out` (cleared first). None when the
    /// file says something impossible (a parent beyond the graph, an edge list that does not end): the caller then
    /// stops using the graph.
    pub(crate) fn parents(&self, position: u32, out: &mut Vec<u32>) -> Option<()> {
        out.clear();
        let file = self.file_of(position)?;
        let local = (position - file.first) as usize;
        let record = file.commits + local * (self.hash_len + 16) + self.hash_len;
        let first = file.data.be32(record)?;
        let second = file.data.be32(record + 4)?;
        let check = |value: u32| (value < self.total).then_some(value);
        if first == NO_PARENT {
            return (second == NO_PARENT).then_some(());
        }
        out.push(check(first)?);
        if second == NO_PARENT {
            return Some(());
        }
        if second & EXTRA_EDGES == 0 {
            out.push(check(second)?);
            return Some(());
        }
        let (edges, length) = file.edges?;
        let mut at = (second & !EXTRA_EDGES) as usize * 4;
        loop {
            if at + 4 > length || out.len() > MAX_PARENTS {
                return None;
            }
            let value = file.data.be32(edges + at)?;
            out.push(check(value & !LAST_EDGE)?);
            if value & LAST_EDGE != 0 {
                return Some(());
            }
            at += 4;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A graph file made by hand: `commits` are (name, first parent, second parent) in name order, `edges` the EDGE list.
    pub(super) fn build(hash_len: usize, bases: u8, commits: &[(Vec<u8>, u32, u32)], edges: &[u32]) -> Vec<u8> {
        let mut out = b"CGPH".to_vec();
        out.push(1);
        out.push(if hash_len == 20 { 1 } else { 2 });
        let chunks: u8 = if edges.is_empty() { 3 } else { 4 };
        out.push(chunks);
        out.push(bases);
        let table = 8 + (chunks as usize + 1) * 12;
        let mut fanout = Vec::new();
        for slot in 0..256usize {
            let n = commits.iter().filter(|c| c.0[0] as usize <= slot).count() as u32;
            fanout.extend_from_slice(&n.to_be_bytes());
        }
        let names: Vec<u8> = commits.iter().flat_map(|c| c.0.clone()).collect();
        let mut data = Vec::new();
        for (name, first, second) in commits {
            let _ = name;
            data.extend(std::iter::repeat_n(0u8, hash_len)); // the tree
            data.extend_from_slice(&first.to_be_bytes());
            data.extend_from_slice(&second.to_be_bytes());
            data.extend_from_slice(&[0, 0, 0, 4]); // generation 1
            data.extend_from_slice(&100u32.to_be_bytes());
        }
        let edge_bytes: Vec<u8> = edges.iter().flat_map(|e| e.to_be_bytes()).collect();
        let mut parts: Vec<&Vec<u8>> = vec![&fanout, &names, &data];
        if !edges.is_empty() {
            parts.push(&edge_bytes);
        }
        let mut offsets = vec![table];
        for part in &parts {
            offsets.push(offsets.last().unwrap() + part.len());
        }
        let ids: [&[u8; 4]; 4] = [b"OIDF", b"OIDL", b"CDAT", b"EDGE"];
        for (n, id) in ids.iter().take(parts.len()).enumerate() {
            out.extend_from_slice(*id);
            out.extend_from_slice(&(offsets[n] as u64).to_be_bytes());
        }
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&(offsets[parts.len()] as u64).to_be_bytes());
        out.extend_from_slice(&fanout);
        out.extend_from_slice(&names);
        out.extend_from_slice(&data);
        out.extend_from_slice(&edge_bytes);
        out.extend(std::iter::repeat_n(0u8, hash_len)); // the checksum
        out
    }

    fn name(hash_len: usize, n: u8) -> Vec<u8> {
        let mut v = vec![n; hash_len];
        v[hash_len - 1] = n.wrapping_add(1);
        v
    }

    fn sample(hash_len: usize) -> CommitGraph {
        // 0 <- 1 <- 2, and 3 merges 1 and 2, and 4 is an octopus of 0, 1, 2 (the first parent 0, then edges 1 and 2, the last flagged).
        let commits = vec![
            (name(hash_len, 1), NO_PARENT, NO_PARENT),
            (name(hash_len, 2), 0, NO_PARENT),
            (name(hash_len, 3), 1, NO_PARENT),
            (name(hash_len, 4), 1, 2),
            (name(hash_len, 5), 0, EXTRA_EDGES),
        ];
        let edges = [1u32, 2 | LAST_EDGE];
        CommitGraph::from_files(vec![build(hash_len, 0, &commits, &edges)]).expect("a graph")
    }

    #[test]
    fn a_sha1_graph_is_read() {
        let graph = sample(20);
        assert_eq!((graph.hash_len(), graph.len()), (20, 5));
        let mut parents = Vec::new();
        assert_eq!(graph.find(&name(20, 3)), Some(2));
        assert_eq!(graph.find(&name(20, 9)), None);
        graph.parents(0, &mut parents).unwrap();
        assert!(parents.is_empty());
        graph.parents(3, &mut parents).unwrap();
        assert_eq!(parents, [1, 2]);
        graph.parents(4, &mut parents).unwrap();
        assert_eq!(parents, [0, 1, 2]);
        assert_eq!(graph.name(4), Format::Sha1.id_of(&name(20, 5)).ok());
    }

    /// The hash-version byte decides the name length: a hand-built SHA-256 graph reads like the SHA-1 one.
    #[test]
    fn a_sha256_graph_is_read_with_its_own_hash_length() {
        let graph = sample(32);
        assert_eq!((graph.hash_len(), graph.len()), (32, 5));
        assert_eq!(graph.find(&name(32, 4)), Some(3));
        assert_eq!(graph.find(&name(20, 4)), None, "a SHA-1 length name is not looked up in a SHA-256 graph");
        let mut parents = Vec::new();
        graph.parents(4, &mut parents).unwrap();
        assert_eq!(parents, [0, 1, 2]);
        // The header says SHA-256 (2) and the same bytes read as SHA-1 do not pass the size checks.
        let mut bytes = build(32, 0, &[(name(32, 1), NO_PARENT, NO_PARENT)], &[]);
        assert!(CommitGraph::from_files(vec![bytes.clone()]).is_some());
        bytes[5] = 1;
        assert!(CommitGraph::from_files(vec![bytes.clone()]).is_none());
        bytes[5] = 3;
        assert!(CommitGraph::from_files(vec![bytes]).is_none());
    }

    /// A file that is read page by page answers as one that is read at once, across the edges of the pages too.
    #[test]
    fn pages_say_what_the_whole_file_says() {
        let commits: Vec<_> = (0..3_000u32)
            .map(|n| {
                let mut name = vec![0; 20];
                name[..4].copy_from_slice(&(n * 1_400_000).to_be_bytes());
                (name, if n == 0 { NO_PARENT } else { n - 1 }, if n > 9 { n / 2 } else { NO_PARENT })
            })
            .collect();
        let bytes = build(20, 0, &commits, &[]);
        let path = std::env::temp_dir().join(format!("sgd-graph-pages-{}", std::process::id()));
        std::fs::write(&path, &bytes).unwrap();
        let (file, len) = (File::open(&path).unwrap(), bytes.len());
        let pages = RefCell::new((0..len.div_ceil(PAGE)).map(|_| None).collect());
        let paged = CommitGraph::of(vec![Data::Pages { file, len, pages }]).expect("a graph");
        std::fs::remove_file(&path).unwrap();
        let whole = CommitGraph::from_files(vec![bytes]).expect("a graph");
        let (mut one, mut two) = (Vec::new(), Vec::new());
        for (n, (name, ..)) in commits.iter().enumerate() {
            let n = n as u32;
            assert_eq!((paged.find(name), whole.find(name)), (Some(n), Some(n)));
            assert_eq!((paged.name(n), paged.generation(n)), (whole.name(n), Some((1, 100))));
            paged.parents(n, &mut one).unwrap();
            whole.parents(n, &mut two).unwrap();
            assert_eq!(one, two);
        }
        assert_eq!(paged.find(&[7; 20]), None);
    }

    #[test]
    fn a_damaged_file_is_not_used() {
        let commits = vec![(name(20, 1), NO_PARENT, NO_PARENT), (name(20, 2), 0, NO_PARENT)];
        let good = build(20, 0, &commits, &[]);
        assert!(CommitGraph::from_files(vec![good.clone()]).is_some());
        for cut in [0, 7, 20, good.len() / 2, good.len() - 21] {
            assert!(CommitGraph::from_files(vec![good[..cut].to_vec()]).is_none(), "cut at {cut}");
        }
        let mut wrong = good.clone();
        wrong[0] = b'X';
        assert!(CommitGraph::from_files(vec![wrong]).is_none());
        let mut wrong = good.clone();
        wrong[4] = 2; // version
        assert!(CommitGraph::from_files(vec![wrong]).is_none());
        // A parent beyond the graph: found while reading, so the walk stops using the graph.
        let bad_parent = build(20, 0, &[(name(20, 1), 7, NO_PARENT)], &[]);
        let graph = CommitGraph::from_files(vec![bad_parent]).expect("the structure is fine");
        assert!(graph.parents(0, &mut Vec::new()).is_none());
        // Names out of order.
        let unsorted = build(20, 0, &[(name(20, 2), NO_PARENT, NO_PARENT), (name(20, 1), NO_PARENT, NO_PARENT)], &[]);
        assert!(CommitGraph::from_files(vec![unsorted]).is_none());
        // An octopus edge list that never ends.
        let endless = build(20, 0, &[(name(20, 1), 0, EXTRA_EDGES)], &[0]);
        let graph = CommitGraph::from_files(vec![endless]).expect("the structure is fine");
        assert!(graph.parents(0, &mut Vec::new()).is_none());
    }

    #[test]
    fn a_chain_counts_positions_across_its_files() {
        let base = build(20, 0, &[(name(20, 1), NO_PARENT, NO_PARENT), (name(20, 3), 0, NO_PARENT)], &[]);
        // The second file's commit has the base's position 1 as its parent.
        let top = build(20, 1, &[(name(20, 2), 1, NO_PARENT)], &[]);
        let graph = CommitGraph::from_files(vec![base.clone(), top]).expect("a chain");
        assert_eq!(graph.len(), 3);
        assert_eq!(graph.find(&name(20, 2)), Some(2));
        let mut parents = Vec::new();
        graph.parents(2, &mut parents).unwrap();
        assert_eq!(parents, [1]);
        // A file that names the wrong number of bases does not fit the chain.
        assert!(CommitGraph::from_files(vec![base.clone(), base]).is_none());
    }
}
