//! The walk through the history. A *version* is the file as one commit has it (its commit and its name there). The
//! lines that are asked for start at the version that is blamed; each version hands the lines that a parent has too on
//! to that parent, by the line differences Git takes, and keeps the rest: those are the commit's lines. Versions are
//! taken newest first, so lines that come from two sides meet before they go on (one that comes late is taken again,
//! which changes nothing in the answer).

use super::checkout;
use super::mailmap::Mailmap;
use super::settings::{self, Algorithm, Settings};
use super::{
    BLAME_BYTE_LIMIT, Blame, BlameAt, BlameBehindIgnored, BlameCommit, BlameEvent, BlameGroup, BlameIgnored,
    BlameIgnoredShown, BlamePrevious, BlameRequest, OPERATION,
};
use crate::commit_graph::CommitGraph;
use crate::index::IndexFile;
use crate::model::RepositoryLocation;
use crate::native::{Charset, charset_named, decode_text, not_converted};
use crate::native_diff_drivers::{ContentRule, DiffDrivers};
use crate::native_patch::attributes::{Attributes, IndexFallback, NoIndex, Sources};
use crate::native_renames::{Candidate, Files, pair_renames};
use crate::object_id::Format;
use crate::process::{Decline, git_error, unsupported_error};
use crate::{Cancel, Git};
use anyhow::Result;
use git2::{Config, Delta, DiffOptions, ObjectType, Odb, OdbObject, Oid, Patch, Repository};
use std::borrow::Cow;
use std::cell::OnceCell;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

/// The contents of versions that wait to be taken are kept up to this many bytes; the rest is read again.
const HELD_LIMIT: usize = 128 * 1024 * 1024;

const FOLDER: u32 = 0o040000;
const LINK: u32 = 0o120000;
const SUBMODULE: u32 = 0o160000;

pub(super) fn too_large() -> anyhow::Error {
    unsupported_error(
        OPERATION,
        format!("a version of this file is larger than {} MiB", BLAME_BYTE_LIMIT / 1024 / 1024),
    )
}

fn unreadable(id: Oid, error: git2::Error) -> anyhow::Error {
    git_error(format!("fatal: unable to read {id} ({})", error.message()), 128)
}

/// A blob within the limit. Like every object the walk reads, it is only shown, so nothing looks whether it is that
/// of its name (`Odb::read_unchecked`, libgit2-sys patch 139): nothing is written from here.
fn blob_object<'o>(odb: &'o Odb<'_>, id: Oid) -> Result<OdbObject<'o>> {
    let (size, kind) = odb.read_header(id).map_err(|error| unreadable(id, error))?;
    if kind != ObjectType::Blob {
        return Err(git_error(format!("fatal: {id} is not a blob"), 128));
    }
    if size as u64 > BLAME_BYTE_LIMIT {
        return Err(too_large());
    }
    odb.read_unchecked(id).map_err(|error| unreadable(id, error))
}

/// The content of a blob, within the limit.
pub(super) fn read_blob(repo: &Repository, id: Oid) -> Result<Vec<u8>> {
    Ok(blob_object(&repo.odb()?, id)?.data().to_vec())
}

/// A version's bytes: the object as it was read, which is not copied, or what was made here (what is not committed).
enum Bytes<'o> {
    Read(OdbObject<'o>),
    Made(Vec<u8>),
}

impl std::ops::Deref for Bytes<'_> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Bytes::Read(object) => object.data(),
            Bytes::Made(bytes) => bytes,
        }
    }
}

/// Lines `start..start + len` of a version are lines `line..line + len` of the text that is blamed.
#[derive(Debug, Clone, Copy)]
struct Span {
    line: u32,
    len: u32,
    start: u32,
}

/// Lines `child..child + len` of a version are lines `parent..` of its parent's.
#[derive(Debug, Clone, Copy)]
struct Same {
    child: u32,
    parent: u32,
    len: u32,
}

#[derive(Debug, Clone)]
struct Found {
    commit: Oid,
    path: Rc<str>,
    blob: Oid,
    mode: u32,
}

struct Version<'a> {
    of: Found,
    waiting: Vec<Span>,
    queued: bool,
    content: Option<Rc<Bytes<'a>>>,
}

struct Node {
    /// None: what is not committed.
    tree: Option<Oid>,
    parents: Vec<Oid>,
    time: i64,
}

/// The entry of a tree's content under `name`: its id and its mode as Git takes it. `Err`: not the content of a tree.
fn tree_entry(mut tree: &[u8], name: &[u8], format: Format) -> Result<Option<(Oid, u32)>, ()> {
    while !tree.is_empty() {
        let space = tree.iter().position(|byte| *byte == b' ').ok_or(())?;
        let mode = std::str::from_utf8(&tree[..space]).ok().and_then(|mode| u32::from_str_radix(mode, 8).ok());
        let rest = &tree[space + 1..];
        let end = rest.iter().position(|byte| *byte == 0).ok_or(())?;
        let next = end + 1 + format.raw_len();
        let id = rest.get(end + 1..next).ok_or(())?;
        if &rest[..end] == name {
            let id = format.id_of(id).map_err(drop)?;
            return Ok(Some((id, crate::file_mode::recorded(mode.ok_or(())?))));
        }
        tree = &rest[next..];
    }
    Ok(None)
}

/// The entry that was last looked for in a tree at one depth of a path: most commits leave most folders as they were.
struct Seen {
    tree: Oid,
    name: Box<str>,
    entry: Option<(Oid, u32)>,
}

/// What a commit has at a path.
enum At {
    File { blob: Oid, mode: u32 },
    Submodule,
    Folder,
    Nothing,
}

struct Uncommitted<'a> {
    mode: u32,
    content: Rc<Bytes<'a>>,
    index: Arc<IndexFile>,
}

struct Walk<'a> {
    git: &'a Git,
    location: &'a RepositoryLocation,
    repo: &'a Repository,
    odb: &'a Odb<'a>,
    config: &'a Config,
    format: Format,
    settings: Settings,
    ignore_whitespace: bool,
    /// The commits where a shallow history was cut.
    shallow: HashSet<Oid>,
    ignored: HashMap<Oid, String>,
    refuse_ignored: bool,
    shown: HashSet<Oid>,
    shown_file: Option<String>,
    mailmap: OnceCell<Mailmap>,
    worktree: Option<&'a Path>,
    uncommitted: Option<Uncommitted<'a>>,
    /// Where Git reads one: what a commit says of its tree, its parents and its date, without reading the commit.
    graph: Option<CommitGraph>,
    /// The places in the graph of commits that were named there as parents, so that they need no search.
    places: HashMap<Oid, u32>,
    nodes: HashMap<Oid, Rc<Node>>,
    seen: Vec<Option<Seen>>,
    versions: Vec<Version<'a>>,
    /// The places in `versions` that are free again: what is kept grows with the walk's front, not with its length.
    free: Vec<usize>,
    by_name: HashMap<(Oid, Rc<str>), usize>,
    queue: BinaryHeap<(i64, Reverse<u64>, usize)>,
    queued: u64,
    held: usize,
    attributes: OnceCell<Option<Attributes>>,
    drivers: OnceCell<Option<DiffDrivers>>,
    commit_places: HashMap<Oid, usize>,
    answer: Blame,
    cancel: &'a Cancel,
}

/// The number of lines: a last one without its end counts.
fn count_lines(text: &[u8]) -> usize {
    text.iter().filter(|byte| **byte == b'\n').count() + usize::from(text.last().is_some_and(|byte| *byte != b'\n'))
}

/// Git compares without what both files end with, taken in blocks of 1024 bytes and back to a line end. It changes
/// which of two equal lines counts as new, so it is done the same way (libgit2's blame does it, too).
fn without_common_end<'a>(one: &'a [u8], two: &'a [u8]) -> (&'a [u8], &'a [u8]) {
    const BLOCK: usize = 1024;
    let shorter = one.len().min(two.len());
    let mut trimmed = 0;
    while BLOCK + trimmed <= shorter
        && one[one.len() - trimmed - BLOCK..one.len() - trimmed]
            == two[two.len() - trimmed - BLOCK..two.len() - trimmed]
    {
        trimmed += BLOCK;
    }
    let tail = &one[one.len() - trimmed..];
    let recovered = tail.iter().position(|byte| *byte == b'\n').map_or(tail.len(), |at| at + 1);
    let cut = trimmed - recovered;
    (&one[..one.len() - cut], &two[..two.len() - cut])
}

/// Parts `spans` of a child into those the parent has (in the parent's line numbers) and those it has not.
fn split(spans: Vec<Span>, same: &[Same]) -> (Vec<Span>, Vec<Span>) {
    let (mut passed, mut left) = (Vec::new(), Vec::new());
    for span in spans {
        let (mut at, end) = (span.start, span.start + span.len);
        let mut next = same.partition_point(|region| region.child + region.len <= at);
        while at < end {
            let part =
                |from: u32, to: u32, start: u32| Span { line: span.line + (from - span.start), len: to - from, start };
            match same.get(next).filter(|region| region.child < end) {
                Some(region) => {
                    if region.child > at {
                        left.push(part(at, region.child, at));
                        at = region.child;
                    }
                    let stop = end.min(region.child + region.len);
                    passed.push(part(at, stop, region.parent + (at - region.child)));
                    at = stop;
                    next += 1;
                }
                None => {
                    left.push(part(at, end, at));
                    at = end;
                }
            }
        }
    }
    (passed, left)
}

/// The parts of a commit's text that the walk and the answer need.
struct Text<'a> {
    tree: Option<Oid>,
    parents: Vec<Oid>,
    author: Option<&'a [u8]>,
    committer: Option<&'a [u8]>,
    encoding: Option<&'a [u8]>,
    message: &'a [u8],
}

fn commit_text(raw: &[u8], format: Format) -> Text<'_> {
    let mut text =
        Text { tree: None, parents: Vec::new(), author: None, committer: None, encoding: None, message: b"" };
    let id = |value: &[u8]| std::str::from_utf8(value).ok().and_then(|value| format.parse(value).ok());
    let mut rest = raw;
    while !rest.is_empty() {
        let end = rest.iter().position(|byte| *byte == b'\n').unwrap_or(rest.len());
        let line = &rest[..end];
        rest = rest.get(end + 1..).unwrap_or_default();
        if line.is_empty() {
            // (for Git a message ends at a zero byte)
            text.message = rest.split(|byte| *byte == 0).next().unwrap_or_default();
            break;
        }
        // Of a line that is there twice the first one counts, and the parents come before the author.
        if let Some(value) = line.strip_prefix(b"tree ") {
            text.tree = text.tree.or_else(|| id(value));
        } else if let Some(value) = line.strip_prefix(b"parent ") {
            if text.author.is_none() && text.committer.is_none() {
                text.parents.extend(id(value));
            }
        } else if let Some(value) = line.strip_prefix(b"author ") {
            text.author.get_or_insert(value);
        } else if let Some(value) = line.strip_prefix(b"committer ") {
            text.committer.get_or_insert(value);
        } else if let Some(value) = line.strip_prefix(b"encoding ") {
            text.encoding.get_or_insert(value);
        }
    }
    text
}

/// When a commit was made, for the order of the walk: also from a line that lacks the zone.
fn commit_time(line: &[u8]) -> i64 {
    let date = line.iter().rposition(|byte| *byte == b'>').map_or(&line[..0], |at| &line[at + 1..]);
    let word = date.split(|byte| *byte == b' ').find(|word| !word.is_empty());
    word.and_then(|word| std::str::from_utf8(word).ok()?.parse().ok()).unwrap_or(0)
}

/// Name, address, time and zone (in minutes) of a line that names a person. A line without an address names nobody, and
/// a date that is not whole is none.
fn person(line: &[u8]) -> (&[u8], &[u8], i64, i32) {
    let Some((name, email)) = line.iter().position(|byte| *byte == b'<').and_then(|open| {
        let after = &line[open + 1..];
        Some((line[..open].trim_ascii_end(), &after[..after.iter().position(|byte| *byte == b'>')?]))
    }) else {
        return (b"(unknown)", b"(unknown)", 0, 0);
    };
    let date = line.iter().rposition(|byte| *byte == b'>').map_or(&line[..0], |at| &line[at + 1..]);
    let mut words = date.split(|byte| *byte == b' ').filter(|word| !word.is_empty());
    let number = |word: &[u8]| std::str::from_utf8(word).ok().and_then(|word| word.parse::<i64>().ok());
    let time = words.next().filter(|word| word.iter().all(u8::is_ascii_digit)).and_then(number);
    let zone = words.next().filter(|word| matches!(word.first(), Some(b'+' | b'-'))).and_then(number);
    let (time, zone) = time.zip(zone).map_or((0, 0), |(time, zone)| (time, zone.clamp(-9999, 9999)));
    (name, email, time, (zone / 100 * 60 + zone % 100) as i32)
}

/// A name, an address or a message in UTF-8: from the commit's character set, and as it is where that is not converted.
fn in_utf8(charset: Option<Charset>, bytes: &[u8]) -> Cow<'_, [u8]> {
    match charset.filter(|charset| *charset != Charset::Utf8).and_then(|charset| decode_text(charset, bytes)) {
        Some(text) => Cow::Owned(text.into_bytes()),
        None => Cow::Borrowed(bytes),
    }
}

/// The first line of a message that is not blank, as it is.
fn summary(message: &[u8]) -> Option<&[u8]> {
    message.split(|byte| *byte == b'\n').find(|line| line.iter().any(|byte| !matches!(byte, b' ' | b'\t' | b'\r')))
}

impl<'a> Walk<'a> {
    fn node(&mut self, id: Oid) -> Result<Rc<Node>> {
        if let Some(node) = self.nodes.get(&id) {
            return Ok(node.clone());
        }
        let node = Rc::new(match self.node_of_graph(id) {
            Some(node) => node,
            None => self.node_of_commit(id)?,
        });
        self.nodes.insert(id, node.clone());
        Ok(node)
    }

    /// A commit as the commit-graph has it; `None` for one that is not in it, or that it says nothing usable of.
    fn node_of_graph(&mut self, id: Oid) -> Option<Node> {
        let graph = self.graph.as_ref()?;
        let position = self.places.get(&id).copied().or_else(|| graph.find(id.as_bytes()))?;
        let (tree, date) = (graph.tree(position)?, graph.generation(position)?.1);
        let mut numbers = Vec::new();
        graph.parents(position, &mut numbers)?;
        let mut parents = Vec::with_capacity(numbers.len());
        for number in numbers {
            let parent = graph.name(number)?;
            self.places.insert(parent, number);
            parents.push(parent);
        }
        Some(Node { tree: Some(tree), parents, time: i64::try_from(date).ok()? })
    }

    fn node_of_commit(&self, id: Oid) -> Result<Node> {
        let object = self
            .odb
            .read_unchecked(id)
            .ok()
            .filter(|object| object.kind() == ObjectType::Commit)
            .ok_or_else(|| git_error(format!("fatal: could not read commit {id}"), 128))?;
        let text = commit_text(object.data(), self.format);
        let parents = if self.shallow.contains(&id) { Vec::new() } else { text.parents };
        let tree = text.tree.ok_or_else(|| git_error(format!("fatal: commit {id} names no tree"), 128))?;
        Ok(Node { tree: Some(tree), parents, time: commit_time(text.committer.unwrap_or_default()) })
    }

    /// The entry of a tree under `name`, the `depth`th part of a path.
    fn entry(&mut self, depth: usize, tree: Oid, name: &str) -> Result<Option<(Oid, u32)>> {
        if let Some(Some(seen)) = self.seen.get(depth)
            && seen.tree == tree
            && &*seen.name == name
        {
            return Ok(seen.entry);
        }
        let object = self.odb.read_unchecked(tree).map_err(|error| unreadable(tree, error))?;
        let entry = (object.kind() == ObjectType::Tree)
            .then(|| tree_entry(object.data(), name.as_bytes(), self.format).ok())
            .flatten()
            .ok_or_else(|| git_error(format!("fatal: unable to read tree ({tree})"), 128))?;
        self.seen.resize_with(self.seen.len().max(depth + 1), || None);
        self.seen[depth] = Some(Seen { tree, name: name.into(), entry });
        Ok(entry)
    }

    /// What a tree has at a path.
    fn at(&mut self, mut tree: Oid, path: &str) -> Result<At> {
        let mut parts = path.split('/').enumerate().peekable();
        while let Some((depth, part)) = parts.next() {
            let Some((id, mode)) = self.entry(depth, tree, part)? else { break };
            if parts.peek().is_none() {
                return Ok(match mode {
                    FOLDER => At::Folder,
                    SUBMODULE => At::Submodule,
                    mode => At::File { blob: id, mode },
                });
            }
            if mode != FOLDER {
                break;
            }
            tree = id;
        }
        Ok(At::Nothing)
    }

    /// A blob as a version's bytes.
    fn blob(&self, id: Oid) -> Result<Rc<Bytes<'a>>> {
        Ok(Rc::new(Bytes::Read(blob_object(self.odb, id)?)))
    }

    fn content(&self, version: usize) -> Result<Rc<Bytes<'a>>> {
        let version = &self.versions[version];
        match (&version.content, &self.uncommitted) {
            (Some(content), _) => Ok(content.clone()),
            (None, Some(uncommitted)) if version.of.commit.is_zero() => Ok(uncommitted.content.clone()),
            (None, _) => self.blob(version.of.blob),
        }
    }

    /// The lines that are the same in both, as parts of the child.
    fn compare(&self, parent: &[u8], child: &[u8]) -> Result<Vec<Same>> {
        let mut options = DiffOptions::new();
        // (only the hunks are read, so the two versions are not named: patch 141)
        options.context_lines(0).interhunk_lines(0).force_text(true).skip_buffer_ids(true);
        options.ignore_whitespace(self.ignore_whitespace).indent_heuristic(self.settings.indent_heuristic);
        match self.settings.algorithm {
            Algorithm::Myers => {}
            Algorithm::Minimal => {
                options.minimal(true);
            }
            Algorithm::Patience => {
                options.patience(true);
            }
            Algorithm::Histogram => {
                options.histogram(true);
            }
        }
        let (parent, child) = without_common_end(parent, child);
        let patch = Patch::from_buffers(parent, None, child, None, Some(&mut options))?;
        let mut same = Vec::with_capacity(patch.num_hunks() + 1);
        let (mut old, mut new) = (0, 0);
        for number in 0..patch.num_hunks() {
            let (hunk, _) = patch.hunk(number)?;
            // (a side without lines names the line before the place)
            let first = |start: u32, lines: u32| if lines > 0 { start.saturating_sub(1) } else { start };
            let old_first = first(hunk.old_start(), hunk.old_lines());
            let new_first = first(hunk.new_start(), hunk.new_lines());
            if new_first > new {
                same.push(Same { child: new, parent: old, len: new_first - new });
            }
            old = old_first + hunk.old_lines();
            new = new_first + hunk.new_lines();
        }
        // what follows the last change, to the end of the file
        same.push(Same { child: new, parent: old, len: u32::MAX - new });
        Ok(same)
    }

    /// Hands lines on to a parent's version.
    fn give(&mut self, to: Found, spans: Vec<Span>, content: Option<Rc<Bytes<'a>>>) -> Result<()> {
        let name = (to.commit, to.path.clone());
        let number = match self.by_name.get(&name) {
            Some(number) => *number,
            None => {
                let version = Version { of: to, waiting: Vec::new(), queued: false, content: None };
                let number = match self.free.pop() {
                    Some(number) => {
                        self.versions[number] = version;
                        number
                    }
                    None => {
                        self.versions.push(version);
                        self.versions.len() - 1
                    }
                };
                self.by_name.insert(name, number);
                number
            }
        };
        if let Some(content) = content
            && self.versions[number].content.is_none()
            && self.held + content.len() <= HELD_LIMIT
        {
            self.held += content.len();
            self.versions[number].content = Some(content);
        }
        self.versions[number].waiting.extend(spans);
        if !self.versions[number].queued {
            self.versions[number].queued = true;
            let time = self.node(self.versions[number].of.commit)?.time;
            self.queued += 1;
            self.queue.push((time, Reverse(self.queued), number));
        }
        Ok(())
    }

    /// The deleted files of the step from `parent` to the version's commit, one of which may be the file under an
    /// older name. A name that is not text is marked.
    fn deleted(&self, parent_tree: Oid, tree: Option<Oid>) -> Result<(Vec<Candidate>, HashSet<usize>)> {
        let mut odd = HashSet::new();
        let Some(tree) = tree else {
            let Some(uncommitted) = &self.uncommitted else { return Ok((Vec::new(), odd)) };
            return Ok((checkout::gone_from_index(self.repo, parent_tree, &uncommitted.index, self.cancel)?, odd));
        };
        let (old, new) = (self.repo.find_tree(parent_tree)?, self.repo.find_tree(tree)?);
        let mut options = DiffOptions::new();
        // (a file that became a link is no deleted file)
        options.include_typechange(true).skip_binary_check(true);
        let diff = self.repo.diff_tree_to_tree(Some(&old), Some(&new), Some(&mut options))?;
        let mut gone = Vec::new();
        for delta in diff.deltas().filter(|delta| delta.status() == Delta::Deleted) {
            let file = delta.old_file();
            let Some(bytes) = file.path_bytes() else { continue };
            if std::str::from_utf8(bytes).is_err() {
                odd.insert(gone.len());
            }
            let path = String::from_utf8_lossy(bytes).into_owned();
            gone.push(Candidate { path, id: file.id(), mode: u32::from(file.mode()) });
        }
        Ok((gone, odd))
    }

    /// The version of `parent` under another name, when the file was renamed in the step to `of`'s commit.
    fn renamed(&mut self, of: &Found, parent: Oid) -> Result<Option<Found>> {
        let parent_tree = self.node(parent)?.tree.unwrap_or_else(|| self.format.empty_tree());
        let tree = self.node(of.commit)?.tree;
        let (gone, odd) = self.deleted(parent_tree, tree)?;
        if gone.is_empty() {
            return Ok(None);
        }
        let target = [Candidate { path: of.path.to_string(), id: of.blob, mode: of.mode }];
        let files = Blobs { walk: self, own: self.uncommitted.as_ref().filter(|_| of.commit.is_zero()), id: of.blob };
        let pairs = pair_renames(&gone, &target, 0, &files);
        self.cancel.check()?;
        let pairs = pairs.map_err(|decline| {
            unsupported_error(OPERATION, format!("the file's older name could not be looked for ({decline})"))
        })?;
        let Some(pair) = pairs.first() else { return Ok(None) };
        if odd.contains(&pair.source) {
            return Err(unsupported_error(OPERATION, "the file had a name that is not UTF-8 text before"));
        }
        let source = &gone[pair.source];
        Ok(Some(Found { commit: parent, path: source.path.as_str().into(), blob: source.id, mode: source.mode }))
    }

    /// What the attributes of `path` say about its content, for the score of a rename (as for History's).
    fn content_rule(&self, path: &str) -> Result<ContentRule, Decline> {
        let attributes = self.attributes.get_or_init(|| {
            let places = self.git.standard_attribute_locations().ok()?;
            let info = Some(self.location.common_directory.join("info").join("attributes"));
            let worktree = self.worktree?.to_path_buf();
            Sources::new(self.config, places.system, places.xdg, info, worktree, IndexFallback::Use)
                .ok()
                .map(Attributes::new)
        });
        let drivers = self.drivers.get_or_init(|| DiffDrivers::of(self.config).ok());
        match (attributes, drivers) {
            (Some(attributes), Some(drivers)) => drivers.rule(&attributes.resolve(path, &NoIndex)?.get("diff")),
            _ => Ok(ContentRule::Look),
        }
    }

    /// Who and when a commit is (zeros: what is not committed, of `path`).
    fn commit_record(&self, id: Oid, path: &str) -> Result<BlameCommit> {
        let mailmap =
            self.mailmap.get_or_init(|| Mailmap::read(self.git, self.repo, self.config, self.worktree, self.cancel));
        Ok(if id.is_zero() {
            let now = git2::Signature::now("-", "-")?.when();
            let (name, email) = mailmap.map(b"Not Committed Yet", b"not.committed.yet");
            BlameCommit {
                id: self.format.zero_hex().to_string(),
                author: String::from_utf8_lossy(name).into_owned(),
                email: String::from_utf8_lossy(email).into_owned(),
                time: now.seconds(),
                offset_minutes: now.offset_minutes(),
                summary: format!("Version of {path} from {path}"),
                boundary: false,
                uncommitted: true,
            }
        } else {
            let object = self.odb.read_unchecked(id).map_err(|error| unreadable(id, error))?;
            let text = commit_text(object.data(), self.format);
            let (name, email, time, offset_minutes) = person(text.author.unwrap_or_default());
            let encoding = String::from_utf8_lossy(text.encoding.unwrap_or_default());
            let charset = charset_named(&encoding);
            // (the mailmap is in UTF-8, whatever the commit is in)
            let (name, email) = (in_utf8(charset, name), in_utf8(charset, email));
            let (name, email) = mailmap.map(&name, &email);
            let said = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
            let summary = summary(text.message).map_or_else(|| format!("({id})"), |line| said(&in_utf8(charset, line)));
            let boundary = self.nodes.get(&id).is_some_and(|node| node.parents.is_empty()) && !self.settings.show_root;
            BlameCommit {
                id: id.to_string(),
                author: said(name),
                email: said(email),
                time,
                offset_minutes,
                summary: match charset {
                    Some(_) => summary,
                    None => format!("{summary} {}", not_converted(&encoding)),
                },
                boundary,
                uncommitted: false,
            }
        })
    }

    /// The place of a commit in the answer; it is read and announced when it is first needed.
    fn commit_place(&mut self, id: Oid, path: &str, found: &mut dyn FnMut(BlameEvent<'_>)) -> Result<usize> {
        // (what is not committed says which file)
        if let Some(place) = self.commit_places.get(&id) {
            return Ok(*place);
        }
        let commit = self.commit_record(id, path)?;
        let place = self.answer.commits.len();
        found(BlameEvent::Commit(&commit));
        self.answer.commits.push(commit);
        self.commit_places.insert(id, place);
        Ok(place)
    }

    /// The lines that no parent has are the version's own.
    fn settle(
        &mut self,
        of: &Found,
        mut spans: Vec<Span>,
        previous: Option<&Found>,
        found: &mut dyn FnMut(BlameEvent<'_>),
    ) -> Result<()> {
        // a listed commit with an older version: Git would guess which lines of it these were
        if let Some(file) = self.ignored.get(&of.commit).filter(|_| previous.is_some()) {
            if self.refuse_ignored {
                return Err(anyhow::Error::new(BlameBehindIgnored { file: file.clone() }));
            }
            self.shown.insert(of.commit);
            self.shown_file.get_or_insert_with(|| file.clone());
        }
        let commit = self.commit_place(of.commit, &of.path, found)?;
        let previous =
            previous.map(|found| BlamePrevious { commit: found.commit.to_string(), path: found.path.to_string() });
        spans.sort_unstable_by_key(|span| span.line);
        let mut group: Option<BlameGroup> = None;
        for span in spans {
            match &mut group {
                Some(open)
                    if open.first_line + open.lines == span.line + 1
                        && open.original_line + open.lines == span.start + 1 =>
                {
                    open.lines += span.len;
                }
                _ => {
                    if let Some(done) = group.take() {
                        found(BlameEvent::Group(&done));
                        self.answer.groups.push(done);
                    }
                    group = Some(BlameGroup {
                        first_line: span.line + 1,
                        lines: span.len,
                        commit,
                        path: of.path.to_string(),
                        original_line: span.start + 1,
                        previous: previous.clone(),
                    });
                }
            }
        }
        if let Some(done) = group {
            found(BlameEvent::Group(&done));
            self.answer.groups.push(done);
        }
        Ok(())
    }

    /// Lets go of a version that was taken. Should a child that is older than its date says hand it lines again, it
    /// is made again and taken again, which changes nothing in the answer.
    fn forget(&mut self, number: usize) {
        let version = &mut self.versions[number];
        if version.queued {
            return;
        }
        if let Some(content) = version.content.take() {
            self.held -= content.len();
        }
        let commit = version.of.commit;
        self.by_name.remove(&(commit, version.of.path.clone()));
        self.free.push(number);
        self.nodes.remove(&commit);
        self.places.remove(&commit);
    }

    /// Takes one version: its waiting lines go to its parents or are settled.
    fn take(&mut self, number: usize, found: &mut dyn FnMut(BlameEvent<'_>)) -> Result<()> {
        let version = &mut self.versions[number];
        version.queued = false;
        let spans = std::mem::take(&mut version.waiting);
        if spans.is_empty() {
            return Ok(());
        }
        let of = version.of.clone();
        let node = self.node(of.commit)?;
        let mut origins: Vec<Option<Found>> = vec![None; node.parents.len()];
        // a parent that has something else under the name (a link for a file) is not searched for another name
        let mut barred = vec![false; node.parents.len()];
        // every parent under the file's name first, then the ones without it under other names; a parent whose file
        // is the same takes all
        for by_name in [true, false] {
            for (at, parent) in node.parents.iter().copied().enumerate() {
                if origins[at].is_some() || barred[at] {
                    continue;
                }
                self.cancel.check()?;
                let origin = if by_name {
                    let tree = self.node(parent)?.tree.unwrap_or_else(|| self.format.empty_tree());
                    match self.at(tree, &of.path)? {
                        At::File { blob, mode } if (mode == LINK) == (of.mode == LINK) => {
                            Some(Found { commit: parent, path: of.path.clone(), blob, mode })
                        }
                        At::File { .. } | At::Submodule => {
                            barred[at] = true;
                            None
                        }
                        At::Folder | At::Nothing => None,
                    }
                } else {
                    self.renamed(&of, parent)?
                };
                let Some(origin) = origin else { continue };
                if origin.blob == of.blob {
                    let content = self.versions[number].content.take();
                    self.held -= content.as_ref().map_or(0, |content| content.len());
                    return self.give(origin, spans, content);
                }
                origins[at] = Some(origin);
            }
        }
        let previous = origins.iter().flatten().next().cloned();
        let mut rest = spans;
        let mut compared = Vec::new();
        let child = if previous.is_some() { Some(self.content(number)?) } else { None };
        for origin in origins.into_iter().flatten() {
            let Some(child) = &child else { break };
            if rest.is_empty() || compared.contains(&origin.blob) {
                continue;
            }
            compared.push(origin.blob);
            self.cancel.check()?;
            // (a version that waits for more lines has its content still)
            let waiting = self.by_name.get(&(origin.commit, origin.path.clone()));
            let content = match waiting.and_then(|number| self.versions[*number].content.clone()) {
                Some(content) => content,
                None => self.blob(origin.blob)?,
            };
            let same = self.compare(&content, child)?;
            let (passed, left) = split(rest, &same);
            rest = left;
            if !passed.is_empty() {
                self.give(origin, passed, Some(content))?;
            }
        }
        if let Some(content) = self.versions[number].content.take() {
            self.held -= content.len();
        }
        if !rest.is_empty() {
            self.settle(&of, rest, previous.as_ref(), found)?;
        }
        Ok(())
    }
}

/// The contents a rename is judged by.
struct Blobs<'w, 'a> {
    walk: &'w Walk<'a>,
    /// What is not committed is in no object database.
    own: Option<&'w Uncommitted<'a>>,
    id: Oid,
}

impl Blobs<'_, '_> {
    fn check(&self) -> Result<(), Decline> {
        match self.walk.cancel.is_cancelled() {
            true => Err(Decline::new("cancelled")),
            false => Ok(()),
        }
    }
}

impl Files for Blobs<'_, '_> {
    fn size(&self, id: Oid) -> Result<u64, Decline> {
        if let Some(own) = self.own.filter(|_| id == self.id) {
            return Ok(own.content.len() as u64);
        }
        let header = self.walk.odb.read_header(id);
        header.map(|(size, _)| size as u64).map_err(|error| Decline::new(format!("{id}: {}", error.message())))
    }

    fn show(&self, id: Oid, look: &mut dyn FnMut(&[u8])) -> Result<(), Decline> {
        self.check()?;
        if let Some(own) = self.own.filter(|_| id == self.id) {
            look(&own.content);
            return Ok(());
        }
        look(blob_object(self.walk.odb, id).map_err(|error| Decline::new(error.to_string()))?.data());
        Ok(())
    }

    fn content_rule(&self, path: &str) -> Result<ContentRule, Decline> {
        self.walk.content_rule(path)
    }
}

/// The commits where a shallow clone was cut: they have no parents here.
fn shallow_cuts(location: &RepositoryLocation, format: Format) -> Result<HashSet<Oid>> {
    let file = location.common_directory.join("shallow");
    let text = match crate::plain_file::read(&file) {
        Ok(text) => text,
        Err(error) if crate::not_there::is_missing(&error) => return Ok(HashSet::new()),
        Err(error) => return Err(git_error(format!("fatal: could not read {}: {error}", file.display()), 128)),
    };
    let id = |line: &[u8]| {
        let id = line.get(..format.hex_len())?;
        format.parse(std::str::from_utf8(id).ok()?).ok()
    };
    Ok(text.split(|byte| *byte == b'\n').filter_map(id).collect())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run(
    git: &Git,
    location: &RepositoryLocation,
    repo: &Repository,
    config: &Config,
    request: &BlameRequest,
    checkout: Option<&Path>,
    found: &mut dyn FnMut(BlameEvent<'_>),
    cancel: &Cancel,
) -> Result<Blame> {
    let format = Format::of(repo)?;
    let settings = settings::read(config)?;
    let worktree = location.worktree_path.as_deref();
    let top = worktree.unwrap_or(&location.git_directory);
    let listed = settings::ignored(git, repo, config, top, format, cancel);
    let refuse_ignored = request.ignored == BlameIgnored::AsGit;
    let odb = repo.odb()?;
    let mut walk = Walk {
        git,
        location,
        repo,
        odb: &odb,
        config,
        format,
        settings,
        ignore_whitespace: request.ignore_whitespace,
        shallow: shallow_cuts(location, format)?,
        // (without the list, one that cannot be read only costs the note)
        ignored: if refuse_ignored { listed? } else { listed.unwrap_or_default() },
        refuse_ignored,
        shown: HashSet::new(),
        shown_file: None,
        mailmap: OnceCell::new(),
        worktree,
        uncommitted: None,
        graph: None,
        places: HashMap::new(),
        nodes: HashMap::new(),
        seen: Vec::new(),
        versions: Vec::new(),
        free: Vec::new(),
        by_name: HashMap::new(),
        queue: BinaryHeap::new(),
        queued: 0,
        held: 0,
        attributes: OnceCell::new(),
        drivers: OnceCell::new(),
        commit_places: HashMap::new(),
        answer: Blame::default(),
        cancel,
    };
    // (Git does not use it where a commit has other parents than it was written with: a shallow history's cuts)
    if walk.settings.commit_graph && walk.shallow.is_empty() {
        walk.graph = CommitGraph::open(&location.common_directory.join("objects"))
            .filter(|graph| graph.hash_len() == format.raw_len());
    }
    let start = match checkout {
        Some(worktree) => {
            let working = checkout::read(git, location, repo, config, worktree, &request.path, format, cancel)?;
            let blob = format.hash(ObjectType::Blob, &working.bytes)?;
            let content = Rc::new(Bytes::Made(working.bytes));
            let now = git2::Signature::now("-", "-")?.when().seconds();
            let zero = format.zero();
            walk.nodes.insert(zero, Rc::new(Node { tree: None, parents: working.parents, time: now }));
            walk.uncommitted = Some(Uncommitted { mode: working.mode, content, index: working.index });
            let mode = walk.uncommitted.as_ref().map_or(0, |uncommitted| uncommitted.mode);
            Found { commit: zero, path: request.path.as_str().into(), blob, mode }
        }
        None => {
            let (name, commit) = match &request.at {
                BlameAt::Commit(id) => {
                    // (a commit is read by `commit_text`, which takes also what libgit2 refuses, as Git does)
                    let commit = format.parse(id).and_then(|id| match odb.read_header(id)? {
                        (_, ObjectType::Commit) => Ok(id),
                        _ => Ok(repo.find_object(id, None)?.peel_to_commit()?.id()),
                    });
                    (id.clone(), commit.map_err(|_| git_error(format!("fatal: bad revision '{id}'"), 128))?)
                }
                BlameAt::Checkout => {
                    let head = repo.head().and_then(|head| head.peel_to_commit());
                    ("HEAD".to_string(), head.map_err(|_| git_error("fatal: no such ref: HEAD", 128))?.id())
                }
            };
            let tree = walk.node(commit)?.tree.unwrap_or_else(|| format.empty_tree());
            match walk.at(tree, &request.path)? {
                At::File { blob, mode } => Found { commit, path: request.path.as_str().into(), blob, mode },
                _ => return Err(git_error(format!("fatal: no such path {} in {name}", request.path), 128)),
            }
        }
    };
    let content = match &walk.uncommitted {
        Some(uncommitted) => uncommitted.content.clone(),
        None => walk.blob(start.blob)?,
    };
    found(BlameEvent::Text(&content));
    if walk.uncommitted.is_none() {
        let of = walk.commit_record(start.commit, &start.path)?;
        found(BlameEvent::Of(&of));
        walk.answer.of = Some(of);
    }
    let total = count_lines(&content);
    let total = u32::try_from(total).map_err(|_| too_large())?;
    let (first, last) = match request.lines {
        None => (1, total),
        Some((0, _) | (_, 0)) => return Err(git_error("fatal: -L invalid line number: 0", 128)),
        Some((first, last)) => (first.min(last), first.max(last)),
    };
    if request.lines.is_some() && first > total {
        let lines = if total == 1 { "line" } else { "lines" };
        return Err(git_error(format!("fatal: file {} has only {total} {lines}", request.path), 128));
    }
    let last = last.min(total);
    if last >= first {
        walk.give(
            start,
            vec![Span { line: first - 1, len: last - first + 1, start: first - 1 }],
            Some(content.clone()),
        )?;
    }
    while let Some((_, _, number)) = walk.queue.pop() {
        cancel.check()?;
        walk.take(number, found)?;
        walk.forget(number);
    }

    let mut answer = std::mem::take(&mut walk.answer);
    answer.groups.sort_unstable_by_key(|group| group.first_line);
    answer.groups.dedup_by(|next, group| {
        let joins = next.commit == group.commit
            && next.path == group.path
            && next.first_line == group.first_line + group.lines
            && next.original_line == group.original_line + group.lines;
        if joins {
            group.lines += next.lines;
        }
        joins
    });
    if !walk.shown.is_empty() {
        answer.ignored =
            Some(BlameIgnoredShown { commits: walk.shown.len(), file: walk.shown_file.take().unwrap_or_default() });
    }
    drop(walk);
    answer.text = content.to_vec();
    Ok(answer)
}
