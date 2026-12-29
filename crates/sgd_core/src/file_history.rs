//! The history of one path: what `git log [--follow] --name-status <tip> -- <path>` lists, page by page. New in the Rust
//! edition; no C# file. The path is a name, not a pattern (`git --literal-pathspecs`).
//!
//! What Git answers was found by running it; the twins are tests/native_file_history.rs.
//!
//! - **Without `--follow`** the commits are History's, in History's order, with Git's simplification: a commit whose entry at
//!   the path is its parent's is passed over, and a merge that has the entry of one of its parents goes on along the first such
//!   parent only.
//! - **With `--follow`** every commit is walked and a merge is never listed. Each commit looks for a name of its own: the tip
//!   for the one asked about, and each commit gives its parents the name it takes them to have. That is its own name, or,
//!   where a parent lacks the file, the file it was renamed or copied from there. The child that has its turn later
//!   overwrites what an earlier one gave.
//!
//! The walk is a queue of commits, the newest committer date first (History's), so that a page ends where the next one
//! begins: its [`FileHistoryPlace`] holds the queue, the names and what has been seen, and nothing is read a second time.
//!
//! The walk reads commits and trees as their bytes: of a commit the tree, the parents and the date, of a tree the one entry
//! on the path's way. Whether an object's content is that of its name is not looked at, as `git log` does not look
//! (`an_object_whose_content_is_not_that_of_its_name_is_shown_as_git_shows_it`), and nothing of it is kept. What is listed
//! is read with the look.
//!
//! Reads only. Nothing turns to a Git program: what cannot be answered as Git does is refused by name.

use crate::branch_compare::rename_limit;
use crate::cancel::invalid_argument;
use crate::commit_graph::CommitGraph;
use crate::config_value;
use crate::history_search::MessageSearch;
use crate::model::*;
use crate::native::{self, TreeDelta, check_tree_depth, tree_deltas};
use crate::native_renames::{Candidate, Origin};
use crate::object_id::Format;
use crate::pack_commits::header;
use crate::process::{git_error, unsupported_error};
use crate::{Cancel, Git};
use anyhow::Result;
use git2::{Delta, ObjectType, Odb, OdbObject, Oid, Repository};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

const OPERATION: &str = "read the history of a file";

/// The files of the commits of one page. What is beyond is counted only.
const MOST_FILES: usize = 20_000;
/// The files of a commit that a search for the origin of a renamed file looks through.
const MOST_ORIGINS: usize = 2_000_000;
/// The commits and the trees that are remembered at most, so that each is read once.
const MOST_REMEMBERED: usize = 10_000;

const TREE: u32 = 0o040_000;
const KIND: u32 = 0o170_000;
const GITLINK: u32 = 0o160_000;

/// Every file of a tree with its entry, sorted by path.
type Files = Rc<Vec<(Vec<u8>, Entry)>>;

/// What is asked about one path.
#[derive(Debug, Clone)]
pub struct FileHistoryRequest {
    /// Where the history starts: a commit ID, or a name that Git resolves to a commit.
    pub tip: String,
    /// The path as the repository stores it, `/` between its parts. A `/` at its end asks for a folder.
    pub path: Vec<u8>,
    /// `git log --follow`: renames and copies are followed. For a file; a folder's history has no use for it.
    pub follow: bool,
    /// Only the commits of this history that the History search finds for this text (a commit ID, else the words of the
    /// message); blank for all. The names of a followed file go along the whole history all the same.
    pub search: String,
    pub from: FileHistoryFrom,
    pub page_size: usize,
}

/// Which page is wanted.
#[derive(Debug, Clone)]
pub enum FileHistoryFrom {
    /// Page `n` (from 0), walked from the tip.
    Page(usize),
    /// Where an earlier page of the same question ended.
    Place(FileHistoryPlace),
}

/// One commit of the history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileHistoryEntry {
    pub commit: Commit,
    /// What `--name-status` lists below the commit: one file for the history of a file. Empty for a merge (without
    /// `--follow`), and for a submodule that a setting hides.
    pub files: Vec<CommitFile>,
    /// The only file changed in its mode alone (its `code` is `M`).
    pub mode_only: bool,
    /// Files of this commit that did not fit the page.
    pub files_left_out: usize,
    /// Where this commit moved the followed file, when the entry says it is deleted and the commit's renames, paired as
    /// for its own list of files, say it went on under another name. Looked for in the first entry of the first page
    /// only: there a history ends with what became of the file.
    pub renamed_to: Option<String>,
}

#[derive(Debug, Clone)]
pub struct FileHistoryPage {
    /// From 0.
    pub number: usize,
    pub entries: Vec<FileHistoryEntry>,
    /// Where the next page begins; None when this is the last one.
    pub next: Option<FileHistoryPlace>,
    /// The commit asked about has something at the path. It can have a file for which no commit is listed: one that a merge
    /// brought in by itself (`--follow` lists no merge), or whose commit a setting leaves out.
    pub tip_has_it: bool,
}

/// Where a page begins. It is good for the question that gave it; one that no longer fits (other settings, a shallow
/// clone that was deepened) is walked from the tip again.
#[derive(Clone)]
pub struct FileHistoryPlace(Arc<Saved>);

impl FileHistoryPlace {
    /// About how many bytes it holds, for the bound of a cache. (The places of one walk share most of it.)
    pub fn bytes(&self) -> usize {
        let walk = &self.0.walk;
        walk.count as usize * 40 + walk.queue.len() * 48 + walk.names.len() * 96
    }
}

impl std::fmt::Debug for FileHistoryPlace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FileHistoryPlace(page {})", self.0.number)
    }
}

struct Saved {
    asked: Asked,
    number: usize,
    walk: Walk,
    /// The first entry of the page: it was found to know that there is one.
    first: FileHistoryEntry,
}

/// What an answer depends on. A place is taken up only where all of it is the same.
#[derive(Clone, PartialEq, Eq)]
struct Asked {
    common: PathBuf,
    tip: Oid,
    path: Vec<u8>,
    follow: bool,
    search: String,
    page_size: usize,
    rules: Rules,
    shallow: String,
}

/// The settings that change what is listed.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Rules {
    renames: Renames,
    /// `diff.renameLimit`; 0 for none.
    limit: usize,
    /// `log.showRoot`
    show_root: bool,
    /// `diff.orderFile` is set: Git would list several files of a commit in another order.
    order_file: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Renames {
    Apart,
    Paired,
    Copies,
}

impl Rules {
    fn read(config: &git2::Config) -> Result<Rules> {
        use config_value::Choose as _;
        let renames = match config_value::setting(config, "diff.renames").unsupported(OPERATION)? {
            None => Renames::Paired,
            Some(setting) => {
                let word = setting.value.as_deref().unwrap_or_default();
                if [&b"copies"[..], b"copy"].iter().any(|copies| word.eq_ignore_ascii_case(copies)) {
                    Renames::Copies
                } else if setting.flag().unsupported(OPERATION)? {
                    Renames::Paired
                } else {
                    Renames::Apart
                }
            }
        };
        Ok(Rules {
            renames,
            limit: rename_limit(config, OPERATION)?,
            show_root: config_value::flag(config, "log.showroot").unsupported(OPERATION)?.unwrap_or(true),
            order_file: native::config_has(config, "diff.orderFile"),
        })
    }
}

/// The name a commit looks for.
type Name = Arc<[u8]>;
/// The id and the mode of what stands at a path.
type Entry = (Oid, u32);
/// The newest committer date first; among equal dates the one queued first.
type Queued = (i64, Reverse<u64>, Oid);

/// Where a walk stands.
#[derive(Clone)]
struct Walk {
    queue: BinaryHeap<Queued>,
    sequence: u64,
    /// Every commit that was ever queued, with the number of those before it. The places of one question share it: a walk
    /// from a place meets the same commits in the same order, so that `count` says which it has met.
    seen: Arc<Mutex<HashMap<Oid, u32>>>,
    count: u32,
    /// With `--follow`: the name that each waiting commit looks for.
    names: HashMap<Oid, Name>,
}

impl Walk {
    fn new() -> Walk {
        Walk { queue: BinaryHeap::new(), sequence: 0, seen: Arc::default(), count: 0, names: HashMap::new() }
    }

    /// True the first time the walk meets `id`.
    fn first_meeting(&mut self, id: Oid) -> bool {
        let mut seen = self.seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let number = *seen.entry(id).or_insert(self.count);
        if number < self.count {
            return false;
        }
        self.count += 1;
        true
    }

    /// Queues the commit, and tells it the name it is to look for (`--follow`): the last one to tell it wins, as long as it
    /// waits.
    fn offer(&mut self, id: Oid, date: i64, name: Option<Name>) {
        if self.first_meeting(id) {
            self.sequence += 1;
            self.queue.push((date, Reverse(self.sequence), id));
            if let Some(name) = name {
                self.names.insert(id, name);
            }
        } else if let Some(name) = name
            && let Some(waiting) = self.names.get_mut(&id)
        {
            *waiting = name;
        }
    }
}

/// What the walk needs of a commit.
struct Node {
    tree: Oid,
    date: i64,
    parents: Vec<Oid>,
}

/// A commit that is listed, before it is made into an entry.
struct Listed {
    id: Oid,
    files: Vec<CommitFile>,
    mode_only: bool,
}

struct Reader<'a> {
    git: &'a Git,
    location: &'a RepositoryLocation,
    repo: &'a Repository,
    odb: Odb<'a>,
    format: Format,
    config: &'a git2::Config,
    graph: Option<CommitGraph>,
    /// The commits where a shallow clone's history begins: they have no parents.
    shallow: HashSet<Oid>,
    rules: Rules,
    /// The path asked about, without a `/` at its end.
    name: Name,
    folder_only: bool,
    follow: bool,
    zulu: Option<bool>,
    cancel: &'a Cancel,
    /// Commits read as parents of others, until their own turn.
    nodes: HashMap<Oid, Rc<Node>>,
    /// The entry that was last looked for in a tree, and what was found.
    entries: HashMap<Oid, (Box<[u8]>, Option<Entry>)>,
    /// The files of the tree that was last looked through for an origin.
    listing: Option<(Oid, Files)>,
}

impl Git {
    /// `git log [--follow] --name-status <tip> -- <path>`, a page at a time. See the module.
    pub fn file_history(
        &self,
        location: &RepositoryLocation,
        request: &FileHistoryRequest,
        cancel: &Cancel,
    ) -> Result<FileHistoryPage> {
        cancel.check()?;
        let found = crate::held_file::one_answer(self, location, "the history", || {
            self.file_history_once(location, request, cancel)
        });
        cancel.check()?;
        found
    }

    fn file_history_once(
        &self,
        location: &RepositoryLocation,
        request: &FileHistoryRequest,
        cancel: &Cancel,
    ) -> Result<FileHistoryPage> {
        let (name, folder_only) = normal_path(&request.path)?;
        let page_size = request.page_size.max(1);
        let tip = self.resolve_commit(location, &request.tip)?;
        let (lease, zulu) = native::commit_reader(self, location).map_err(|why| {
            let reason = why.unwrap_or_else(|| {
                "this history cannot be read yet (a replaced or grafted commit, or a setting that changes what Git shows)"
                    .to_string()
            });
            declined(self, location, &reason)
        })?;
        let repo = lease.repository();
        let format = Format::of(repo).map_err(|error| git_error(format!("fatal: {error}"), 128))?;
        let tip = format.parse(&tip).map_err(|_| git_error(format!("{} is not a commit.", request.tip), 1))?;
        let config = crate::ignored_submodules::settings_of(self, location, repo)
            .ok_or_else(|| declined(self, location, "the settings of the repository cannot be read"))?;
        let shallow = location.common_directory.join("shallow");
        let odb = repo.odb().map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
        let asked = Asked {
            common: location.common_directory.clone(),
            tip,
            path: request.path.clone(),
            follow: request.follow,
            search: request.search.trim().to_string(),
            page_size,
            rules: Rules::read(&config)?,
            shallow: native::file_stamp(&shallow),
        };
        // (Git uses no graph in a shallow repository, where commits have other parents than it was written with)
        let graph = (!shallow.exists() && !matches!(config_value::flag(&config, "core.commitgraph"), Ok(Some(false))))
            .then(|| CommitGraph::open(&repo.commondir().join("objects")))
            .flatten()
            .filter(|graph| graph.hash_len() == format.raw_len());
        let mut reader = Reader {
            git: self,
            location,
            repo,
            odb,
            format,
            config: &config,
            graph,
            shallow: shallow_commits(&shallow, format)?,
            rules: asked.rules,
            name: Arc::from(name),
            folder_only,
            follow: request.follow,
            zulu,
            cancel,
            nodes: HashMap::new(),
            entries: HashMap::new(),
            listing: None,
        };
        let (mut walk, number, first, mut skip) = match &request.from {
            FileHistoryFrom::Place(place) if place.0.asked == asked => {
                (place.0.walk.clone(), place.0.number, Some(place.0.first.clone()), 0)
            }
            other => {
                let number = match other {
                    FileHistoryFrom::Page(number) => *number,
                    FileHistoryFrom::Place(place) => place.0.number,
                };
                let mut walk = Walk::new();
                let date = reader.node(tip)?.date;
                walk.offer(tip, date, reader.follow.then(|| reader.name.clone()));
                (walk, number, None, number.saturating_mul(page_size))
            }
        };
        let tree = reader.node(tip)?.tree;
        let name = reader.name.clone();
        let tip_has_it = reader.differing(tree, None, &name)?.is_some();
        let mut entries: Vec<FileHistoryEntry> = Vec::new();
        let mut files = 0;
        if let Some(first) = first {
            files += first.files.len();
            entries.push(first);
        }
        let mut next = None;
        let wanted = Wanted::of(self, location, format, request.search.trim());
        while let Some(listed) = reader.next(&mut walk)? {
            if !reader.is_wanted(&wanted, listed.id)? {
                continue;
            }
            if skip > 0 {
                skip -= 1;
                continue;
            }
            let id = listed.id;
            let mut entry = reader.entry(listed, MOST_FILES.saturating_sub(files))?;
            if request.follow && number == 0 && entries.is_empty() {
                entry.renamed_to = reader.destination(id, &entry.files)?;
            }
            if entries.len() == page_size {
                next = Some(FileHistoryPlace(Arc::new(Saved { asked, number: number + 1, walk, first: entry })));
                break;
            }
            files += entry.files.len();
            entries.push(entry);
        }
        self.used("file_history", true);
        Ok(FileHistoryPage { number, entries, next, tip_has_it })
    }
}

/// What of the listed commits is asked for.
enum Wanted {
    All,
    Commit(Oid),
    Message(MessageSearch),
}

impl Wanted {
    /// As the History search reads `text`: a commit ID that names a commit, else words of the message.
    fn of(git: &Git, location: &RepositoryLocation, format: Format, text: &str) -> Wanted {
        if text.is_empty() {
            return Wanted::All;
        }
        let named = crate::settings::looks_like_commit_id(text)
            .then(|| native::try_read_commit_by_id(git, location, text))
            .flatten();
        match named.and_then(|commit| format.parse(&commit.id).ok()) {
            Some(id) => Wanted::Commit(id),
            None => Wanted::Message(MessageSearch::new(text)),
        }
    }
}

/// The path without a `/` at its end, and whether it had one.
fn normal_path(path: &[u8]) -> Result<(Vec<u8>, bool)> {
    let (name, folder) = match path.strip_suffix(b"/") {
        Some(name) => (name, true),
        None => (path, false),
    };
    let parts = || name.split(|byte| *byte == b'/');
    if parts().any(|part| part.is_empty() || part == b"." || part == b".." || part.contains(&0)) {
        return Err(invalid_argument("A path inside the repository is required."));
    }
    check_tree_depth(parts().count()).map_err(|error| git_error(format!("fatal: {error}"), 128))?;
    Ok((name.to_vec(), folder))
}

/// The refusal of the read, named.
fn declined(git: &Git, location: &RepositoryLocation, reason: &str) -> anyhow::Error {
    unsupported_error(OPERATION, native::other_objects_in(git, location).unwrap_or_else(|| reason.to_string()))
}

/// A path's bytes as a list shows them.
fn candidate(path: &[u8], (id, mode): Entry) -> Candidate {
    Candidate { path: shown(path), id, mode }
}

fn shown(path: &[u8]) -> String {
    String::from_utf8_lossy(path).into_owned()
}

fn file_name(path: &[u8]) -> &[u8] {
    path.rsplit(|byte| *byte == b'/').next().unwrap_or(path)
}

fn is_tree(entry: &Entry) -> bool {
    entry.1 & KIND == TREE
}

fn unreadable(what: &str, id: Oid, why: &str) -> anyhow::Error {
    git_error(format!("fatal: the {what} {id} could not be read: {why}"), 128)
}

/// The commits that the `shallow` file of a repository names; none without the file.
fn shallow_commits(file: &Path, format: Format) -> Result<HashSet<Oid>> {
    let text = match std::fs::read(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(HashSet::new()),
        Err(error) => return Err(git_error(format!("fatal: could not read {}: {error}", file.display()), 128)),
    };
    let id = |line: &[u8]| {
        let digits = std::str::from_utf8(line.get(..format.hex_len())?).ok()?;
        format.parse(digits).ok()
    };
    let lines = text.split(|byte| *byte == b'\n').filter(|line| !line.is_empty());
    lines.map(|line| id(line).ok_or_else(|| git_error("fatal: the shallow file cannot be read.", 128))).collect()
}

/// The entry of this name among the lines of a tree's bytes: the mode in octal, a space, the name, a zero byte, the ID.
/// None where the bytes are no tree.
fn entry_of(mut rest: &[u8], name: &[u8], format: Format) -> Option<Option<Entry>> {
    while !rest.is_empty() {
        let space = rest.iter().position(|byte| *byte == b' ')?;
        let (mode, after) = (&rest[..space], &rest[space + 1..]);
        let zero = after.iter().position(|byte| *byte == 0)?;
        let (id, next) = after[zero + 1..].split_at_checked(format.raw_len())?;
        if &after[..zero] == name {
            let mode = mode.iter().try_fold(0_u32, |mode, digit| {
                matches!(digit, b'0'..=b'7').then(|| mode.checked_mul(8)?.checked_add(u32::from(digit - b'0')))?
            })?;
            return Some(Some((format.id_of(id).ok()?, crate::file_mode::recorded(mode))));
        }
        rest = next;
    }
    Some(None)
}

impl Reader<'_> {
    fn node(&mut self, id: Oid) -> Result<Rc<Node>> {
        if let Some(node) = self.nodes.get(&id) {
            return Ok(node.clone());
        }
        let node = Rc::new(match self.graph.as_ref().and_then(|graph| graph_node(graph, id)) {
            Some(node) => node,
            None => self.commit_node(id)?,
        });
        // (bounded: the commits of the queue, and a few that were met again)
        if self.nodes.len() >= MOST_REMEMBERED {
            self.nodes.clear();
        }
        self.nodes.insert(id, node.clone());
        Ok(node)
    }

    /// The bytes of an object of this kind, not looked at beside its name and not kept.
    fn object(&self, id: Oid, kind: ObjectType) -> Result<OdbObject<'_>> {
        let object = self.odb.read_unchecked(id).map_err(|error| unreadable(kind.str(), id, error.message()))?;
        if object.kind() != kind {
            return Err(unreadable(kind.str(), id, "the object is of another kind"));
        }
        Ok(object)
    }

    fn commit_node(&self, id: Oid) -> Result<Node> {
        let object = self.object(id, ObjectType::Commit)?;
        let text = object.data();
        let tree = text
            .get(5..5 + self.format.hex_len())
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| self.format.parse(digits).ok());
        let (Some(found), Some(tree)) = (header(text, self.format), tree) else {
            return Err(unreadable("commit", id, "its first lines are not those of a commit"));
        };
        let parents = if self.shallow.contains(&id) { Vec::new() } else { found.parents };
        Ok(Node { tree, date: i64::try_from(found.date).unwrap_or(i64::MAX), parents })
    }

    fn is_wanted(&self, wanted: &Wanted, id: Oid) -> Result<bool> {
        Ok(match wanted {
            Wanted::All => true,
            Wanted::Commit(named) => *named == id,
            Wanted::Message(search) => {
                let commit = self.repo.find_commit(id).map_err(|error| unreadable("commit", id, error.message()))?;
                let (_, message) = native::commit_texts(&commit).ok_or_else(|| {
                    declined(self.git, self.location, "the message of a commit cannot be read as Git reads it")
                })?;
                search.matches(&message)
            }
        })
    }

    /// The next commit that Git lists, or None at the end.
    fn next(&mut self, walk: &mut Walk) -> Result<Option<Listed>> {
        loop {
            self.cancel.check()?;
            let Some((_, _, id)) = walk.queue.pop() else { return Ok(None) };
            let node = self.node(id)?;
            self.nodes.remove(&id);
            let found = if self.follow { self.followed(walk, id, &node)? } else { self.simplified(walk, id, &node)? };
            if found.is_some() {
                return Ok(found);
            }
        }
    }

    /// One commit with `--follow`.
    fn followed(&mut self, walk: &mut Walk, id: Oid, node: &Node) -> Result<Option<Listed>> {
        let name = walk.names.remove(&id).unwrap_or_else(|| self.name.clone());
        let single = node.parents.len() == 1;
        let mut listed = None;
        for &parent in &node.parents {
            let before = self.node(parent)?;
            let mut carried = name.clone();
            if let Some((new, old)) = self.differing(node.tree, Some(before.tree), &name)? {
                // Git looks for an origin when the difference in the path is the file that was added, and nothing else. (A
                // folder that was there may have held nothing but submodules that a setting hides.)
                let may_be_added =
                    old.as_ref().is_none_or(is_tree) && new.as_ref().is_some_and(|entry| !is_tree(entry));
                // (a merge lists nothing: only the name is of interest)
                if single || may_be_added {
                    let changes = self.changes(new, old, &name)?;
                    let added = matches!(&changes[..], [one] if one.status == Delta::Added && *one.path == *name);
                    let origin = match new {
                        Some(entry) if added && may_be_added => self.origin(node.tree, before.tree, &name, entry)?,
                        _ => None,
                    };
                    if let Some((from, gone)) = &origin {
                        carried = from.clone();
                        if single {
                            let code = if *gone { 'R' } else { 'C' };
                            let file = CommitFile { path: shown(&name), old_path: Some(shown(from)), code };
                            listed = Some(Listed { id, files: vec![file], mode_only: false });
                        }
                    } else if single && !changes.is_empty() {
                        listed = Some(self.list(id, &changes)?);
                    }
                }
            }
            walk.offer(parent, before.date, Some(carried));
        }
        if node.parents.is_empty()
            && self.rules.show_root
            && let Some((new, _)) = self.differing(node.tree, None, &name)?
        {
            let changes = self.changes(new, None, &name)?;
            if !changes.is_empty() {
                listed = Some(self.list(id, &changes)?);
            }
        }
        Ok(listed)
    }

    /// One commit without `--follow`: History's walk with Git's simplification.
    fn simplified(&mut self, walk: &mut Walk, id: Oid, node: &Node) -> Result<Option<Listed>> {
        let name = self.name.clone();
        match node.parents[..] {
            [] => match self.differing(node.tree, None, &name)? {
                // (without `log.showRoot` the first commit is listed, with no files)
                Some(_) if !self.rules.show_root => Ok(Some(Listed { id, files: Vec::new(), mode_only: false })),
                Some((new, old)) => {
                    let changes = self.changes(new, old, &name)?;
                    Ok(Some(self.list(id, &changes)?))
                }
                None => Ok(None),
            },
            [parent] => {
                let before = self.node(parent)?;
                let listed = match self.differing(node.tree, Some(before.tree), &name)? {
                    Some((new, old)) => {
                        let changes = self.changes(new, old, &name)?;
                        Some(self.list(id, &changes)?)
                    }
                    None => None,
                };
                walk.offer(parent, before.date, None);
                Ok(listed)
            }
            _ => {
                let mut parents = Vec::with_capacity(node.parents.len());
                for &parent in &node.parents {
                    let before = self.node(parent)?;
                    if self.differing(node.tree, Some(before.tree), &name)?.is_none() {
                        // the first parent with the same entry: the walk goes on there, and the merge is not listed
                        walk.offer(parent, before.date, None);
                        return Ok(None);
                    }
                    parents.push((parent, before.date));
                }
                for (parent, date) in parents {
                    walk.offer(parent, date, None);
                }
                Ok(Some(Listed { id, files: Vec::new(), mode_only: false }))
            }
        }
    }

    /// What stands at `name` in each of the two trees, or None when that is the same.
    #[allow(clippy::type_complexity)]
    fn differing(&mut self, new: Oid, old: Option<Oid>, name: &[u8]) -> Result<Option<(Option<Entry>, Option<Entry>)>> {
        if old == Some(new) {
            return Ok(None);
        }
        let folder = |entry: Option<Entry>| entry.filter(is_tree).map(|(id, _)| id);
        let (mut new_tree, mut old_tree) = (Some(new), old);
        let mut parts = name.split(|byte| *byte == b'/').peekable();
        while let Some(part) = parts.next() {
            let mut new = self.child(new_tree, part)?;
            let mut old = self.child(old_tree, part)?;
            if new == old {
                return Ok(None);
            }
            if parts.peek().is_none() {
                if self.folder_only {
                    new = new.filter(is_tree);
                    old = old.filter(is_tree);
                }
                return Ok((new != old).then_some((new, old)));
            }
            (new_tree, old_tree) = (folder(new), folder(old));
            if new_tree.is_none() && old_tree.is_none() {
                break;
            }
        }
        Ok(None)
    }

    /// What stands at `name` in a tree.
    fn child(&mut self, tree: Option<Oid>, name: &[u8]) -> Result<Option<Entry>> {
        let Some(id) = tree else { return Ok(None) };
        if let Some((known, found)) = self.entries.get(&id)
            && **known == *name
        {
            return Ok(*found);
        }
        let found = entry_of(self.object(id, ObjectType::Tree)?.data(), name, self.format)
            .ok_or_else(|| unreadable("tree", id, "its bytes are not those of a tree"))?;
        if self.entries.len() >= MOST_REMEMBERED {
            self.entries.clear();
        }
        self.entries.insert(id, (name.into(), found));
        Ok(found)
    }

    /// What differs below `name`, as the path limit of `git log` lists it before renames are paired: sorted by path.
    fn changes(&self, new: Option<Entry>, old: Option<Entry>, name: &[u8]) -> Result<Vec<TreeDelta>> {
        let mut changes = Vec::new();
        let file = |entry: Option<Entry>| entry.filter(|entry| !is_tree(entry));
        match (file(new), file(old)) {
            (Some(new), Some(old)) => {
                let status = if new.1 & KIND != old.1 & KIND { Delta::Typechange } else { Delta::Modified };
                changes.push(TreeDelta { status, path: name.to_vec(), old: Some(old), new: Some(new) });
            }
            (Some(new), None) => {
                changes.push(TreeDelta { status: Delta::Added, path: name.to_vec(), old: None, new: Some(new) });
            }
            (None, Some(old)) => {
                changes.push(TreeDelta { status: Delta::Deleted, path: name.to_vec(), old: Some(old), new: None });
            }
            (None, None) => {}
        }
        let folder = |entry: Option<Entry>| entry.filter(is_tree).map(|(id, _)| id);
        let stop = || self.cancel.is_cancelled();
        let below = |deltas: std::result::Result<Vec<TreeDelta>, String>| {
            deltas.map_err(|message| {
                if self.cancel.is_cancelled() { anyhow::Error::new(crate::Cancelled) } else { git_error(message, 128) }
            })
        };
        let under = |mut delta: TreeDelta| {
            delta.path = [name, b"/", &delta.path].concat();
            delta
        };
        match (folder(new), folder(old)) {
            (Some(new), old) => changes.extend(below(tree_deltas(self.repo, old, new, &stop))?.into_iter().map(under)),
            // (all of the folder that went: read as added, then turned round)
            (None, Some(old)) => {
                changes.extend(below(tree_deltas(self.repo, None, old, &stop))?.into_iter().map(|delta| {
                    let delta = under(delta);
                    TreeDelta { status: Delta::Deleted, path: delta.path, old: delta.new, new: None }
                }))
            }
            (None, None) => {}
        }
        changes.sort_by(|one, other| one.path.cmp(&other.path));
        self.leave_out_hidden(&mut changes)?;
        Ok(changes)
    }

    fn leave_out_hidden(&self, changes: &mut Vec<TreeDelta>) -> Result<()> {
        let is_pointer = |entry: Option<Entry>| entry.is_some_and(|(_, mode)| mode & KIND == GITLINK);
        if changes.iter().any(|delta| is_pointer(delta.old) || is_pointer(delta.new)) {
            crate::ignored_submodules::leave_out(self.git, self.location, self.config, changes)
                .map_err(|message| git_error(message, 128))?;
        }
        Ok(())
    }

    /// The files of a commit as `--name-status` lists them.
    fn list(&self, id: Oid, changes: &[TreeDelta]) -> Result<Listed> {
        let mode_only = matches!(changes, [one] if one.status == Delta::Modified
            && one.old.map(|(id, _)| id) == one.new.map(|(id, _)| id));
        let has = |status: Delta| changes.iter().any(|delta| delta.status == status);
        let files = if self.rules.renames == Renames::Apart || !(has(Delta::Added) && has(Delta::Deleted)) {
            if self.rules.renames == Renames::Copies
                && has(Delta::Added)
                && (has(Delta::Modified) || has(Delta::Typechange))
            {
                return Err(declined(
                    self.git,
                    self.location,
                    "diff.renames is set to copies, which is not reproduced for the history of a folder",
                ));
            }
            changes
                .iter()
                .map(|delta| {
                    let code = match delta.status {
                        Delta::Added => 'A',
                        Delta::Deleted => 'D',
                        Delta::Typechange => 'T',
                        _ => 'M',
                    };
                    CommitFile { path: delta.text(), old_path: None, code }
                })
                .collect()
        } else {
            if self.rules.renames == Renames::Copies {
                return Err(declined(
                    self.git,
                    self.location,
                    "diff.renames is set to copies, which is not reproduced for the history of a folder",
                ));
            }
            let stop = || self.cancel.is_cancelled();
            let paired =
                native::paired_files(self.git, self.location, self.repo, self.config, changes, self.rules.limit, &stop)
                    .map_err(|message| git_error(message, 128))?;
            self.cancel.check()?;
            paired.ok_or_else(|| {
                declined(self.git, self.location, "the renames of a commit cannot be paired as Git pairs them")
            })?
        };
        if self.rules.order_file && files.len() > 1 {
            return Err(declined(
                self.git,
                self.location,
                "diff.orderFile is set, which is not reproduced for a commit with several files",
            ));
        }
        Ok(Listed { id, files, mode_only })
    }

    /// The file of the commit before that the added `name` (`entry`) was renamed or copied from, and whether the commit
    /// deletes it.
    fn origin(&mut self, new: Oid, old: Oid, name: &[u8], entry: Entry) -> Result<Option<(Name, bool)>> {
        let stop = || self.cancel.is_cancelled();
        let mut changes = tree_deltas(self.repo, Some(old), new, &stop).map_err(|message| git_error(message, 128))?;
        self.cancel.check()?;
        self.leave_out_hidden(&mut changes)?;
        let (mut gone, mut changed) = (HashSet::new(), HashSet::new());
        for delta in &changes {
            if delta.status == Delta::Deleted {
                gone.insert(delta.path.as_slice());
            }
            if delta.status != Delta::Added {
                changed.insert(delta.path.as_slice());
            }
        }
        let files = self.files_of(old)?;
        // (a submodule that a setting hides is none of the files, changed or not: they are counted against
        // `diff.renameLimit`)
        let pointer = |(path, entry): &(Vec<u8>, Entry)| {
            let same = Some(*entry);
            (entry.1 & KIND == GITLINK).then(|| TreeDelta {
                status: Delta::Modified,
                path: path.clone(),
                old: same,
                new: same,
            })
        };
        let mut pointers: Vec<TreeDelta> = files.iter().filter_map(pointer).collect();
        let files = if pointers.is_empty() {
            files
        } else {
            self.leave_out_hidden(&mut pointers)?;
            let kept: HashSet<Vec<u8>> = pointers.into_iter().map(|delta| delta.path).collect();
            let shown = |(path, entry): &&(Vec<u8>, Entry)| entry.1 & KIND != GITLINK || kept.contains(path);
            Rc::new(files.iter().filter(shown).cloned().collect())
        };
        let origins: Vec<Origin> = files
            .iter()
            .map(|(path, entry)| Origin {
                file: candidate(path, *entry),
                gone: gone.contains(path.as_slice()),
                changed: changed.contains(path.as_slice()),
                namesake: file_name(path) == file_name(name),
            })
            .collect();
        let stop = || self.cancel.is_cancelled();
        let found = native::origin_of(
            self.git,
            self.location,
            self.repo,
            self.config,
            &origins,
            &candidate(name, entry),
            self.rules.limit,
            &stop,
        );
        self.cancel.check()?;
        let found = found.map_err(|message| git_error(message, 128))?.map_err(|why| {
            let why = format!("the file that {} was renamed or copied from cannot be looked for: {why}", shown(name));
            declined(self.git, self.location, &why)
        })?;
        Ok(found.map(|place| (Arc::from(files[place].0.as_slice()), origins[place].gone)))
    }

    /// Every file, link and submodule of a tree, sorted by path.
    fn files_of(&mut self, root: Oid) -> Result<Files> {
        if let Some((id, files)) = &self.listing
            && *id == root
        {
            return Ok(files.clone());
        }
        let mut files = Vec::new();
        let mut pending = vec![(Vec::new(), root, 0_usize)];
        while let Some((folder, id, depth)) = pending.pop() {
            self.cancel.check()?;
            check_tree_depth(depth).map_err(|error| git_error(format!("fatal: {error}"), 128))?;
            let tree = self.repo.find_tree(id).map_err(|error| unreadable("tree", id, error.message()))?;
            for entry in tree.iter() {
                let mode = crate::file_mode::recorded(entry.filemode_raw() as u32);
                let path = if folder.is_empty() {
                    entry.name_bytes().to_vec()
                } else {
                    [&folder[..], b"/", entry.name_bytes()].concat()
                };
                if mode & KIND == TREE {
                    pending.push((path, entry.id(), depth + 1));
                } else {
                    files.push((path, (entry.id(), mode)));
                }
            }
            if files.len() > MOST_ORIGINS {
                return Err(declined(
                    self.git,
                    self.location,
                    "there are too many files to look for the one that was renamed or copied",
                ));
            }
        }
        files.sort_by(|one, other| one.0.cmp(&other.0));
        let files = Rc::new(files);
        self.listing = Some((root, files.clone()));
        Ok(files)
    }

    /// The entry of a listed commit, with at most `room` files.
    fn entry(&self, mut listed: Listed, room: usize) -> Result<FileHistoryEntry> {
        let Some(commit) = native::commit_record(self.repo, listed.id, self.zulu) else {
            // (what is listed is read with the look whether it is what its name says, which the walk leaves out)
            if let Err(error) = self.repo.find_commit(listed.id) {
                return Err(unreadable("commit", listed.id, error.message()));
            }
            return Err(declined(
                self.git,
                self.location,
                "a commit of this history cannot be shown as Git shows it (its date or message)",
            ));
        };
        let files_left_out = listed.files.len().saturating_sub(room);
        listed.files.truncate(room);
        let files = listed.files;
        Ok(FileHistoryEntry { commit, files, mode_only: listed.mode_only, files_left_out, renamed_to: None })
    }

    /// The new name of the file that `files`, the list of the commit `id`, shows as deleted. A hint beside Git's answer:
    /// a commit whose renames cannot be paired just says nothing.
    fn destination(&mut self, id: Oid, files: &[CommitFile]) -> Result<Option<String>> {
        let [file @ CommitFile { code: 'D', .. }] = files else { return Ok(None) };
        let node = self.node(id)?;
        let [parent] = node.parents[..] else { return Ok(None) };
        let before = self.node(parent)?;
        let stop = || self.cancel.is_cancelled();
        let changes = tree_deltas(self.repo, Some(before.tree), node.tree, &stop);
        self.cancel.check()?;
        let Ok(mut changes) = changes else { return Ok(None) };
        self.leave_out_hidden(&mut changes)?;
        let paired =
            native::paired_files(self.git, self.location, self.repo, self.config, &changes, self.rules.limit, &stop);
        self.cancel.check()?;
        let renamed = |other: &CommitFile| other.code == 'R' && other.old_path.as_deref() == Some(file.path.as_str());
        Ok(paired.ok().flatten().and_then(|all| all.into_iter().find(renamed)).map(|other| other.path))
    }
}

/// A commit as the graph tells it; None where the graph does not have it, or says something that cannot be.
fn graph_node(graph: &CommitGraph, id: Oid) -> Option<Node> {
    let position = graph.find(id.as_bytes())?;
    let tree = graph.tree(position)?;
    let (_, date) = graph.generation(position)?;
    let mut places = Vec::new();
    graph.parents(position, &mut places)?;
    let parents = places.into_iter().map(|place| graph.name(place)).collect::<Option<Vec<_>>>()?;
    Some(Node { tree, date: i64::try_from(date).ok()?, parents })
}
