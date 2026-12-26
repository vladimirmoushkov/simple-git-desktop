//! Whether everything is here that the commits, tags and files need which a fetch is about to give a reference. An object
//! that is in the store proves nothing: it can be left over from a copy or a cleanup, without what it leads to.
//! What Git's fetch does then is in tests/native_whole_history.rs, beside the engine.
//!
//! **What counts as whole without a look.** The object a reference of the repository is at, and what lies behind it: an
//! ordinary fetch without news reads nothing here. The packs a partial clone has from its promisor remote (`.promisor`), and
//! what an object in them names. A submodule's commit is never looked for.
//!
//! **What is walked.** From each other object to the commits that the references reach, as `git replace`, `info/grafts` and
//! `shallow` show the history. A folder is compared with the one of its commit's parents: what is the same there is known,
//! or is looked at with the parent. Commits, folders and tags are read; of a file only whether it is there.
//!
//! **What a new pack has** was unpacked and named by the indexer, which also noted what those objects name and the pack does
//! not have (`git2::PackOutside`). When all of that is whole, so is the pack, and nothing of it is read again. After a clone
//! nothing is outside. After a fetch it is what the references have: commits, and the folders and files the new commits left
//! as they were. The parents that `shallow` cuts off do not count. Where that does not settle it, the walk does.
//!
//! The references that the fetch moves are asked first, by where they are now: that settles most fetches. Only then are all
//! listed. Which commits they reach is found by date. A wrong date can only make the walk look at more than it has to: before
//! something is called lost, all that the references reach is known.

use crate::ancestry::Ancestry;
use crate::cancel::{Cancelled, Stop};
use crate::object_id::Format;
use crate::pack_commits::header;
use crate::process::git_error;
use anyhow::Result;
use git2::{ObjectType, Odb, OdbLookupFlags, OdbObject, Oid, Outside, PackOutside, Repository};
use std::cell::{Cell, OnceCell};
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::rc::Rc;

/// Commits that are read before the references' own are: most fetches go on from the tip of one.
const FEW: usize = 256;
/// With fewer new objects than this the walk is as quick as anything.
const MANY: usize = 512;
/// Parents a commit's folders are compared with.
const PARENTS: usize = 2;

thread_local! {
    /// Objects that were read or asked for on this thread (for tests).
    pub(crate) static STEPS: Cell<usize> = const { Cell::new(0) };
}

/// What keeps an object from being whole.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Lost {
    /// It is not here.
    Missing(Oid),
    /// It is not here. In a partial clone without folders it may be promised, by a folder that is not here either.
    Unsure(Oid),
    /// It is here and cannot be read; why.
    Damaged(Oid, String),
    /// A folder that lies deeper than folders are read; how deep that is.
    TooDeep(Oid, String),
}

struct Commit {
    date: u64,
    tree: Oid,
    parents: Vec<Oid>,
}

const NEW: u8 = 1;
const KNOWN: u8 = 2;
const WAITING: u8 = 4;

/// How this repository shows its history, and what it does not have to have.
struct Rules<'r> {
    format: Format,
    stop: &'r dyn Stop,
    replaced: HashMap<Oid, Oid>,
    grafts: HashMap<Oid, Vec<Oid>>,
    promised: Vec<Names>,
}

struct Walk<'r> {
    odb: &'r Odb<'r>,
    rules: &'r Rules<'r>,
    commits: HashMap<Oid, Rc<Commit>>,
    /// Folders and files that were looked at.
    seen: HashSet<Oid>,
    /// Files that known commits have. (Not in `seen`: a new folder can name one of them as a folder.)
    known_files: HashSet<Oid>,
    missing: Vec<Oid>,
    /// In a partial clone: a folder that a new one goes on from is not here, so nobody can tell what is new in that one.
    undecided: bool,
    steps: usize,
}

/// How the new commits are found.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    /// From `wanted` on, until each line ends at a tip.
    Straight,
    /// By date, together with what the tips reach, as long as few are new.
    Few,
    Date,
    /// All that the tips reach.
    Whole,
}

/// A folder to look at, and those of the commits before.
type Job = (Oid, Vec<Oid>);

/// What `wanted` needs and lacks; `None` when all is here. `arrived`: what was noted of the packs that came, and their folder. `near`: where the
/// references are that are about to move; `tips`: where all are.
pub(crate) fn lost(
    repo: &Repository,
    wanted: &[Oid],
    arrived: Option<(&PackOutside<'_>, &Path)>,
    near: &HashSet<Oid>,
    tips: &dyn Fn() -> Result<HashSet<Oid>>,
    stop: &dyn Stop,
) -> Result<Option<Lost>> {
    let wanted: Vec<Oid> = wanted.iter().filter(|id| !near.contains(*id)).copied().collect();
    if wanted.is_empty() {
        return Ok(None);
    }
    let failed = |error: git2::Error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128);
    let format = Format::of(repo).map_err(failed)?;
    let (replaced, grafts) = Ancestry::open(repo, stop)?.into_changed();
    let packs = repo.commondir().join("objects/pack");
    let promised = promisor_packs(&packs, format)?;
    let rules = Rules { format, stop, replaced, grafts, promised };
    let odb = repo.odb().map_err(failed)?;
    // (packs that arrived are found from here on, and nothing looks for them again)
    odb.refresh().map_err(failed)?;
    let known = Known { near, tips, all: OnceCell::new() };
    if rules.as_written()
        && let Some(new) = arrived.and_then(|(arrived, folder)| Arrived::read(arrived, folder, format))
        && Walk::new(&odb, &rules).whole(&wanted, new, &known)?
    {
        return Ok(None);
    }
    Walk::new(&odb, &rules).look(&wanted, &known)
}

/// Where the references are.
struct Known<'k> {
    near: &'k HashSet<Oid>,
    tips: &'k dyn Fn() -> Result<HashSet<Oid>>,
    all: OnceCell<HashSet<Oid>>,
}

impl Known<'_> {
    /// All of them are listed when they are first asked for.
    fn all(&self) -> Result<&HashSet<Oid>> {
        if self.all.get().is_none() {
            let _ = self.all.set((self.tips)()?);
        }
        Ok(self.all.get().expect("it was set"))
    }
}

/// The packs that came.
struct Arrived {
    indexes: Vec<PackIndex>,
    /// What an object in them names that is not in the same pack.
    outside: Vec<Outside>,
}

impl Arrived {
    /// `None`: nothing came, or not all is known of it.
    fn read(arrived: &PackOutside<'_>, folder: &Path, format: Format) -> Option<Arrived> {
        let names = arrived.packs().filter(|names| !names.is_empty())?;
        let open = |name: &String| PackIndex::read(&folder.join(format!("pack-{name}.idx")), format);
        Some(Arrived { indexes: names.iter().map(open).collect::<Option<_>>()?, outside: arrived.outside() })
    }

    /// Takes out of `ids`, which is in order, what the packs have.
    fn take_out(&mut self, ids: &mut Vec<Oid>) -> Option<()> {
        for index in &mut self.indexes {
            index.take_out(ids)?;
        }
        Some(())
    }
}

/// The index of a pack, of which only the parts are read that are asked for: it can be as large as the names of millions of
/// objects.
struct PackIndex {
    file: File,
    ends: Vec<u32>,
    raw: usize,
}

impl PackIndex {
    /// `None`: it cannot be read here.
    fn read(path: &Path, format: Format) -> Option<PackIndex> {
        let mut file = File::open(path).ok()?;
        let mut start = vec![0; Names::START];
        file.read_exact(&mut start).ok()?;
        let ends = start[8..].as_chunks::<4>().0.iter().map(|end| u32::from_be_bytes(*end)).collect();
        start.starts_with(INDEX_2).then_some(PackIndex { file, ends, raw: format.raw_len() })
    }

    fn count(&self) -> usize {
        self.ends[255] as usize
    }

    fn take_out(&mut self, ids: &mut Vec<Oid>) -> Option<()> {
        let mut part = Vec::new();
        let mut read = None;
        let mut failed = false;
        let raw = self.raw;
        ids.retain(|id| {
            let first = usize::from(id.as_bytes()[0]);
            if read != Some(first) {
                read = Some(first);
                let start = if first == 0 { 0 } else { self.ends[first - 1] as usize };
                let count = (self.ends[first] as usize).saturating_sub(start);
                part.resize(count * raw, 0);
                let at = Names::START as u64 + start as u64 * raw as u64;
                failed |= self.file.seek(SeekFrom::Start(at)).is_err() || self.file.read_exact(&mut part).is_err();
            }
            let at = |n: usize| &part[n * raw..][..raw];
            let (mut low, mut high) = (0, part.len() / raw);
            while low < high {
                let middle = low + (high - low) / 2;
                match at(middle).cmp(id.as_bytes()) {
                    std::cmp::Ordering::Equal => return false,
                    std::cmp::Ordering::Less => low = middle + 1,
                    std::cmp::Ordering::Greater => high = middle,
                }
            }
            true
        });
        (!failed).then_some(())
    }
}

enum End {
    Lost(Lost),
    Failed(anyhow::Error),
}

type Step<T> = std::result::Result<T, End>;

impl Rules<'_> {
    /// Whether each object leads to what it names, or to less (`shallow`).
    fn as_written(&self) -> bool {
        self.replaced.is_empty() && self.promised.is_empty() && self.grafts.values().all(|parents| parents.is_empty())
    }
}

impl<'r> Walk<'r> {
    fn new(odb: &'r Odb<'r>, rules: &'r Rules<'r>) -> Walk<'r> {
        Walk {
            odb,
            rules,
            commits: HashMap::new(),
            seen: HashSet::new(),
            known_files: HashSet::new(),
            missing: Vec::new(),
            undecided: false,
            steps: 0,
        }
    }

    fn step(&mut self) -> Step<()> {
        self.steps += 1;
        STEPS.set(STEPS.get() + 1);
        if self.steps.is_multiple_of(256) && self.rules.stop.is_stopped() {
            return Err(End::Failed(Cancelled.into()));
        }
        Ok(())
    }

    /// The object `id` means. `None` when it is not here; that is the end, except in a partial clone: it may be promised.
    fn read(&mut self, id: Oid) -> Step<Option<OdbObject<'r>>> {
        self.step()?;
        let source = self.rules.replaced.get(&id).copied().unwrap_or(id);
        // (asked first: a miss would make the store look for new packs every time)
        if !self.odb.exists_ext(source, OdbLookupFlags::NO_REFRESH) {
            self.miss(source)?;
            return Ok(None);
        }
        match self.odb.read(source) {
            Ok(object) => Ok(Some(object)),
            Err(error) => Err(End::Lost(Lost::Damaged(source, error.message().to_string()))),
        }
    }

    fn miss(&mut self, id: Oid) -> Step<()> {
        if self.rules.promised.is_empty() {
            return Err(End::Lost(Lost::Missing(id)));
        }
        self.missing.push(id);
        Ok(())
    }

    fn is_promised(&self, id: Oid) -> bool {
        self.rules.promised.iter().any(|pack| pack.has(id.as_bytes()))
    }

    fn damaged(id: Oid, what: &str) -> End {
        End::Lost(Lost::Damaged(id, format!("it is no {what}")))
    }

    fn commit(&mut self, id: Oid) -> Step<Option<Rc<Commit>>> {
        if let Some(commit) = self.commits.get(&id) {
            return Ok(Some(commit.clone()));
        }
        let Some(object) = self.read(id)? else { return Ok(None) };
        let commit = self.parse_commit(id, &object).ok_or_else(|| Walk::damaged(id, "commit"))?;
        let commit = Rc::new(commit);
        self.commits.insert(id, commit.clone());
        Ok(Some(commit))
    }

    fn parse_commit(&self, id: Oid, object: &OdbObject<'_>) -> Option<Commit> {
        if object.kind() != ObjectType::Commit {
            return None;
        }
        let text = object.data();
        let found = header(text, self.rules.format)?;
        let tree = std::str::from_utf8(text.get(5..5 + self.rules.format.hex_len())?).ok()?;
        let parents = self.rules.grafts.get(&id).cloned().unwrap_or(found.parents);
        Some(Commit { date: found.date, tree: self.rules.format.parse(tree).ok()?, parents })
    }

    /// Looks at the commits that `wanted` has and `tips` do not, found in this `way`, and at their folders. `None`: this way
    /// does not tell which they are.
    fn try_way(&mut self, wanted: &[Oid], tips: &HashSet<Oid>, way: Way) -> Step<Option<()>> {
        let (mut met, mut starts) = (HashSet::new(), Vec::new());
        for id in wanted {
            self.start(*id, tips, &mut met, &mut starts)?;
        }
        let new = match way {
            Way::Straight => self.straight_to_the_tips(&starts, tips)?,
            _ => self.by_date(&starts, tips, way)?,
        };
        let Some(new) = new else { return Ok(None) };
        if way == Way::Whole {
            self.pass_what_known_commits_have(&new)?;
        }
        for (tree, before) in self.jobs(new)? {
            self.folders(tree, before)?;
        }
        Ok(Some(()))
    }

    /// All that is in the commits which the `new` ones go on from counts as whole, also where a new commit has it under
    /// another name. (These commits are known. What of them is not here says nothing.)
    fn pass_what_known_commits_have(&mut self, new: &[Oid]) -> Step<()> {
        let among: HashSet<Oid> = new.iter().copied().collect();
        let mut open = Vec::new();
        for id in new {
            let Some(commit) = self.commit(*id)? else { continue };
            let known = commit.parents.iter().filter(|parent| !among.contains(*parent));
            open.extend(known.filter_map(|parent| Some(self.try_commit(*parent)?.tree)).collect::<Vec<_>>());
        }
        while let Some(id) = open.pop() {
            if !self.seen.insert(id) {
                continue;
            }
            self.step()?;
            let source = self.rules.replaced.get(&id).copied().unwrap_or(id);
            let Ok(object) = self.odb.read(source) else { continue };
            if object.kind() != ObjectType::Tree {
                continue;
            }
            let mut entries = Entries { rest: object.data(), raw: self.rules.format.raw_len() };
            while let Some(entry) = entries.next() {
                let Ok(id) = self.rules.format.id_of(entry.id) else { continue };
                if entry.is_folder() {
                    open.push(id);
                } else {
                    self.known_files.insert(id);
                }
            }
        }
        Ok(())
    }

    /// The folder of each commit with those of its parents, the oldest commit first: what it is compared with was read just
    /// before.
    fn jobs(&mut self, new: Vec<Oid>) -> Step<Vec<Job>> {
        let mut jobs = Vec::with_capacity(new.len());
        for id in new.into_iter().rev() {
            let Some(commit) = self.commit(id)? else { continue };
            let parents = commit.parents.iter().take(PARENTS);
            // (one that cannot be read is told of where it matters)
            let before = parents.filter_map(|parent| Some(self.try_commit(*parent)?.tree)).collect();
            jobs.push((commit.tree, before));
        }
        Ok(jobs)
    }

    /// The walk from `wanted` to what the references reach. The quick ways can take a commit for new that a reference reaches
    /// (one that a merged branch began at). When all is there, that changes nothing. So they can say that nothing is
    /// lost, and only the last way can say what is.
    fn look(mut self, wanted: &[Oid], known: &Known<'_>) -> Result<Option<Lost>> {
        let near = [Way::Straight, Way::Few].map(|way| (false, way));
        let all = [Way::Straight, Way::Date, Way::Whole].map(|way| (true, way));
        let mut found = None;
        for (all, way) in near.into_iter().filter(|_| !known.near.is_empty()).chain(all) {
            let tips = if all { known.all()? } else { known.near };
            let wanted: Vec<Oid> = wanted.iter().filter(|id| !tips.contains(*id)).copied().collect();
            // (what was read stays; what was looked at is looked at again)
            self = Walk { commits: self.commits, steps: self.steps, ..Walk::new(self.odb, self.rules) };
            found = match self.try_way(&wanted, tips, way) {
                Ok(None) => continue,
                Ok(Some(())) => self.answer()?,
                Err(End::Lost(lost)) => Some(lost),
                Err(End::Failed(error)) => return Err(error),
            };
            if found.is_none() || tips.is_empty() {
                break;
            }
        }
        Ok(found)
    }

    /// Whether `wanted` is whole because all is that the packs that came do not have. `false` says nothing.
    fn whole(mut self, wanted: &[Oid], mut new: Arrived, known: &Known<'_>) -> Result<bool> {
        let mut starts = wanted.to_vec();
        starts.sort_unstable();
        if new.take_out(&mut starts).is_none() || starts.len() == wanted.len() {
            return Ok(false);
        }
        let mut outside = std::mem::take(&mut new.outside);
        if !outside.is_empty() {
            let mut ids: Vec<Oid> = outside.iter().map(|named| named.id).collect();
            ids.sort_unstable();
            ids.dedup();
            if new.take_out(&mut ids).is_none() {
                return Ok(false);
            }
            // (one that another of the packs has, or the same as something else than it is named for)
            let mut other = false;
            outside.retain(|named| {
                let stays = ids.binary_search(&named.id).is_ok();
                if !stays && let Some(kind) = named.kind {
                    other |= !self.is(named.id, kind);
                }
                stays
            });
            if !other && !self.without_what_is_cut_off(&mut new, &mut outside) {
                return Ok(false);
            }
            let count = new.indexes.iter().map(PackIndex::count).sum::<usize>();
            if other || (!outside.is_empty() && count < MANY) {
                return Ok(false);
            }
            // The commits first: the references reach them, or the walk looks at them.
            let (mut commits, mut others) = (Vec::new(), Vec::new());
            for named in outside.extract_if(.., |named| named.kind != Some(ObjectType::Tree)) {
                if self.is(named.id, ObjectType::Commit) {
                    commits.push(named.id);
                } else if named.kind.is_some() {
                    return Ok(false);
                } else {
                    others.push(named.id);
                }
            }
            starts.extend(&commits);
            // Then the folders and files, in what those commits have. That is worth less reading than the new folders are.
            let mut left: HashMap<Oid, bool> = others.into_iter().map(|id| (id, false)).collect();
            left.extend(outside.into_iter().map(|named| (named.id, true)));
            if !left.is_empty() && !self.found_in(&commits, &mut left, count / 2)? {
                return Ok(false);
            }
        }
        starts.sort_unstable();
        starts.dedup();
        starts.retain(|id| !known.near.contains(id));
        Ok(starts.is_empty() || Walk::new(self.odb, self.rules).look(&starts, known)?.is_none())
    }

    fn is(&self, id: Oid, kind: ObjectType) -> bool {
        self.odb.read_header(id).is_ok_and(|(_, is)| is == kind)
    }

    /// Takes out of `outside` the parents that no new commit has but those that `shallow` cuts them off. `false`: one of
    /// these commits cannot be read.
    fn without_what_is_cut_off(&self, new: &mut Arrived, outside: &mut Vec<Outside>) -> bool {
        let mut cut: Vec<Oid> = self.rules.grafts.keys().copied().collect();
        if cut.is_empty() || outside.is_empty() {
            return true;
        }
        cut.sort_unstable();
        let mut not_new = cut.clone();
        if new.take_out(&mut not_new).is_none() {
            return false;
        }
        cut.retain(|id| not_new.binary_search(id).is_err());
        let mut times: HashMap<Oid, usize> = HashMap::new();
        for id in cut {
            let parents =
                self.odb.read(id).ok().and_then(|object| Some(header(object.data(), self.rules.format)?.parents));
            let Some(parents) = parents else { return false };
            for parent in parents {
                *times.entry(parent).or_default() += 1;
            }
        }
        outside.retain(|named| named.kind != Some(ObjectType::Commit) || times.get(&named.id) != Some(&named.parents));
        true
    }

    /// Whether the folders of `commits` have all that is `left`, by reading `most` of them. `left`: the object, and whether
    /// it has to be a folder.
    fn found_in(&mut self, commits: &[Oid], left: &mut HashMap<Oid, bool>, most: usize) -> Result<bool> {
        let mut open: Vec<Oid> = commits.iter().rev().filter_map(|id| Some(self.try_commit(*id)?.tree)).collect();
        let mut read = 0;
        while let Some(id) = open.pop() {
            if left.is_empty() || read == most {
                break;
            }
            if !self.seen.insert(id) {
                continue;
            }
            read += 1;
            match self.step() {
                Err(End::Failed(error)) => return Err(error),
                Err(End::Lost(_)) => return Ok(false),
                Ok(()) => {}
            }
            let Ok(object) = self.odb.read(id) else { continue };
            if object.kind() != ObjectType::Tree {
                continue;
            }
            left.remove(&id);
            let mut entries = Entries { rest: object.data(), raw: self.rules.format.raw_len() };
            while let Some(entry) = entries.next() {
                let Ok(id) = self.rules.format.id_of(entry.id) else { continue };
                if entry.is_folder() {
                    open.push(id);
                } else if !entry.is_submodule() && left.get(&id).is_some_and(|folder| !folder) {
                    left.remove(&id);
                }
            }
        }
        Ok(left.is_empty())
    }

    /// What `id` names when it is a tag, and so on; what is no commit is looked at here.
    fn start(&mut self, id: Oid, tips: &HashSet<Oid>, met: &mut HashSet<Oid>, starts: &mut Vec<Oid>) -> Step<()> {
        let mut id = id;
        while !tips.contains(&id) && !self.is_promised(id) && met.insert(id) {
            let Some(object) = self.read(id)? else { return Ok(()) };
            match object.kind() {
                ObjectType::Tag => {
                    let target = object.data().strip_prefix(b"object ").and_then(|text| {
                        let text = std::str::from_utf8(text.get(..self.rules.format.hex_len())?).ok()?;
                        self.rules.format.parse(text).ok()
                    });
                    // (a tag that was seen can't be met again: its name follows from what it names)
                    id = target.ok_or_else(|| Walk::damaged(id, "tag"))?;
                }
                ObjectType::Commit => {
                    starts.push(id);
                    break;
                }
                ObjectType::Tree => return self.folders(id, Vec::new()),
                _ => break,
            }
        }
        Ok(())
    }

    /// The new commits, newest first in each line, when every line ends at a tip. `None`: there are more than a few, or a
    /// line ends elsewhere, at a commit without one before it: it can have gone past a tip, along what that one reaches.
    /// (With no reference at all there is nothing else to know.)
    fn straight_to_the_tips(&mut self, starts: &[Oid], tips: &HashSet<Oid>) -> Step<Option<Vec<Oid>>> {
        let mut new = Vec::new();
        let mut open: Vec<Oid> = starts.to_vec();
        let mut met: HashSet<Oid> = open.iter().copied().collect();
        while let Some(id) = open.pop() {
            if new.len() >= FEW && !tips.is_empty() {
                return Ok(None);
            }
            // (it may lie behind a reference that is broken there itself: the walk by date tells)
            let source = self.rules.replaced.get(&id).copied().unwrap_or(id);
            if !tips.is_empty() && !self.odb.exists_ext(source, OdbLookupFlags::NO_REFRESH) {
                return Ok(None);
            }
            let Some(commit) = self.commit(id)? else { continue };
            if commit.parents.is_empty() && !tips.is_empty() {
                return Ok(None);
            }
            new.push(id);
            for parent in &commit.parents {
                if !tips.contains(parent) && !self.is_promised(*parent) && met.insert(*parent) {
                    open.push(*parent);
                }
            }
        }
        Ok(Some(new))
    }

    /// The commits that `starts` reach and no tip does, newest first. By their dates the walk knows when nothing new can
    /// follow; `Way::Whole` does not trust them. `None`, only with `Way::Few`: these tips do not settle it soon.
    fn by_date(&mut self, starts: &[Oid], tips: &HashSet<Oid>, way: Way) -> Step<Option<Vec<Oid>>> {
        let few = way == Way::Few;
        let mut state: HashMap<Oid, u8> = HashMap::new();
        let mut open: BinaryHeap<(u64, Oid)> = BinaryHeap::new();
        // new commits in the line, and those that are missing and not known to be behind a tip
        let (mut waiting, mut order, mut gone) = (0usize, Vec::new(), Vec::new());
        for tip in tips {
            self.step()?;
            // (a reference that leads to no commit, or to a damaged one, says nothing)
            let mut id = *tip;
            while let Ok(object) = self.odb.read(self.rules.replaced.get(&id).copied().unwrap_or(id)) {
                match object.kind() {
                    ObjectType::Commit => {
                        if let Some(commit) = self.parse_commit(id, &object) {
                            state.insert(id, KNOWN | WAITING);
                            open.push((commit.date, id));
                            self.commits.insert(id, Rc::new(commit));
                        }
                        break;
                    }
                    ObjectType::Tag => {
                        let target = object.data().get(7..7 + self.rules.format.hex_len());
                        let target =
                            target.and_then(|text| self.rules.format.parse(std::str::from_utf8(text).ok()?).ok());
                        let Some(target) = target else { break };
                        id = target;
                    }
                    _ => break,
                }
            }
        }
        for id in starts {
            if let Some(commit) = self.commit(*id)?
                && !state.contains_key(id)
            {
                state.insert(*id, NEW | WAITING);
                waiting += 1;
                open.push((commit.date, *id));
            }
        }
        // (when one is missing, all that the tips reach has to be known)
        while (waiting > 0 || !gone.is_empty() || way == Way::Whole)
            && let Some((_, id)) = open.pop()
        {
            self.step()?;
            let now = state.entry(id).or_default();
            *now &= !WAITING;
            let side = *now & (NEW | KNOWN);
            if side == NEW {
                waiting -= 1;
                order.push(id);
            }
            let commit = match self.commits.get(&id) {
                Some(commit) => commit.clone(),
                None => continue,
            };
            if few && side == NEW && (order.len() > FEW || commit.parents.is_empty()) {
                return Ok(None);
            }
            for parent in &commit.parents {
                let before = state.get(parent).copied().unwrap_or(0);
                let after = before | side;
                // (what a tip reaches is known, whoever else reaches it)
                if after == before || before & KNOWN != 0 {
                    continue;
                }
                if before & WAITING != 0 {
                    waiting -= usize::from(before & KNOWN == 0 && after & KNOWN != 0);
                    state.insert(*parent, after);
                    continue;
                }
                state.insert(*parent, after);
                if after & KNOWN == 0 && self.is_promised(*parent) {
                    continue;
                }
                let read = match self.try_commit(*parent) {
                    Some(read) => read,
                    None => {
                        if after & KNOWN == 0 {
                            if few {
                                return Ok(None);
                            }
                            gone.push(*parent);
                        }
                        continue;
                    }
                };
                state.insert(*parent, after | WAITING);
                waiting += usize::from(after & KNOWN == 0);
                open.push((read.date, *parent));
            }
        }
        for id in gone {
            if state.get(&id).is_some_and(|state| state & KNOWN == 0) {
                // (says which: missing, or damaged)
                self.commit(id)?;
            }
        }
        order.retain(|id| state.get(id).is_some_and(|state| state & KNOWN == 0));
        let mut once = HashSet::new();
        order.retain(|id| once.insert(*id));
        Ok(Some(order))
    }

    fn try_commit(&mut self, id: Oid) -> Option<Rc<Commit>> {
        if let Some(commit) = self.commits.get(&id) {
            return Some(commit.clone());
        }
        let source = self.rules.replaced.get(&id).copied().unwrap_or(id);
        if !self.odb.exists_ext(source, OdbLookupFlags::NO_REFRESH) {
            return None;
        }
        let object = self.odb.read(source).ok()?;
        let commit = Rc::new(self.parse_commit(id, &object)?);
        self.commits.insert(id, commit.clone());
        Some(commit)
    }

    /// Looks at a folder and all in it, except what one of `before`, the same folder in the parents, has too.
    fn folders(&mut self, tree: Oid, before: Vec<Oid>) -> Step<()> {
        let raw = self.rules.format.raw_len();
        // (a list and not a function that calls itself: the depth is the server's choice)
        let mut open = vec![(tree, before, 0)];
        while let Some((id, before, depth)) = open.pop() {
            if before.contains(&id) || self.is_promised(id) || !self.seen.insert(id) {
                continue;
            }
            crate::native::check_tree_depth(depth).map_err(|why| End::Lost(Lost::TooDeep(id, why)))?;
            let Some(object) = self.read(id)? else { continue };
            if object.kind() != ObjectType::Tree {
                return Err(Walk::damaged(id, "folder"));
            }
            let mut others = Vec::with_capacity(before.len());
            for other in before {
                let source = self.rules.replaced.get(&other).copied().unwrap_or(other);
                match self.odb.read(source) {
                    Ok(object) if object.kind() == ObjectType::Tree => others.push(object),
                    _ => self.undecided = true,
                }
            }
            let mut others: Vec<Entries<'_>> = others.iter().map(|other| Entries { rest: other.data(), raw }).collect();
            let mut entries = Entries { rest: object.data(), raw };
            while !entries.rest.is_empty() {
                let entry = entries.next().ok_or_else(|| Walk::damaged(id, "folder"))?;
                let mut same = false;
                let mut before = Vec::new();
                for other in &mut others {
                    if let Some(found) = other.at(&entry) {
                        same |= found.id == entry.id && found.is_folder() == entry.is_folder();
                        if found.is_folder() {
                            before.extend(self.rules.format.id_of(found.id).ok());
                        }
                    }
                }
                if same || entry.is_submodule() {
                    continue;
                }
                let child = self.rules.format.id_of(entry.id).map_err(|_| Walk::damaged(id, "folder"))?;
                if entry.is_folder() {
                    open.push((child, before, depth + 1));
                } else if !self.known_files.contains(&child) && self.seen.insert(child) {
                    self.step()?;
                    let source = self.rules.replaced.get(&child).copied().unwrap_or(child);
                    if !self.odb.exists_ext(source, OdbLookupFlags::NO_REFRESH) && !self.is_promised(source) {
                        self.miss(source)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// In a partial clone: whether what is missing is named by an object from the promisor remote, which then has it.
    fn answer(&self) -> Result<Option<Lost>> {
        if self.missing.is_empty() {
            return Ok(None);
        }
        let mut missing: HashSet<Oid> = self.missing.iter().copied().collect();
        let raw = self.rules.format.raw_len();
        for (count, id) in self.rules.promised.iter().flat_map(|pack| pack.all()).enumerate() {
            if missing.is_empty() {
                break;
            }
            if count.is_multiple_of(256) && self.rules.stop.is_stopped() {
                return Err(Cancelled.into());
            }
            let Ok(id) = self.rules.format.id_of(id) else { continue };
            if !matches!(self.odb.read_header(id), Ok((_, ObjectType::Commit | ObjectType::Tree | ObjectType::Tag))) {
                continue;
            }
            let Ok(object) = self.odb.read(id) else { continue };
            match object.kind() {
                ObjectType::Commit => {
                    if let Some(commit) = self.parse_commit(id, &object) {
                        missing.remove(&commit.tree);
                        missing.retain(|id| !commit.parents.contains(id));
                    }
                }
                ObjectType::Tree => {
                    let mut entries = Entries { rest: object.data(), raw };
                    while let Some(entry) = entries.next() {
                        if let Ok(id) = self.rules.format.id_of(entry.id) {
                            missing.remove(&id);
                        }
                    }
                }
                _ => {
                    let target = object.data().get(7..7 + self.rules.format.hex_len());
                    let target = target.and_then(|text| self.rules.format.parse(std::str::from_utf8(text).ok()?).ok());
                    if let Some(id) = target {
                        missing.remove(&id);
                    }
                }
            }
        }
        let lost = if self.undecided { Lost::Unsure } else { Lost::Missing };
        Ok(self.missing.iter().copied().find(|id| missing.contains(id)).map(lost))
    }
}

/// One line of a folder's object: mode, a space, the name, a zero byte, the raw id.
#[derive(Clone, Copy)]
struct Entry<'a> {
    mode: &'a [u8],
    name: &'a [u8],
    id: &'a [u8],
}

impl Entry<'_> {
    fn is_folder(&self) -> bool {
        matches!(self.mode, b"40000" | b"040000")
    }

    fn is_submodule(&self) -> bool {
        self.mode == b"160000"
    }

    /// The order of the lines: a folder's name counts with a slash at its end.
    fn order(&self, other: &Entry<'_>) -> std::cmp::Ordering {
        let end = |entry: &Entry<'_>| if entry.is_folder() { Some(b'/') } else { None };
        self.name.iter().copied().chain(end(self)).cmp(other.name.iter().copied().chain(end(other)))
    }
}

struct Entries<'a> {
    rest: &'a [u8],
    raw: usize,
}

impl<'a> Entries<'a> {
    fn next(&mut self) -> Option<Entry<'a>> {
        let (entry, rest) = self.peek()?;
        self.rest = rest;
        Some(entry)
    }

    fn peek(&self) -> Option<(Entry<'a>, &'a [u8])> {
        let space = self.rest.iter().position(|byte| *byte == b' ')?;
        let (mode, rest) = (&self.rest[..space], &self.rest[space + 1..]);
        let zero = rest.iter().position(|byte| *byte == 0)?;
        let (id, after) = rest[zero + 1..].split_at_checked(self.raw)?;
        Some((Entry { mode, name: &rest[..zero], id }, after))
    }

    /// The line with this name; what comes before it is passed.
    fn at(&mut self, wanted: &Entry<'_>) -> Option<Entry<'a>> {
        while let Some((entry, rest)) = self.peek() {
            match entry.order(wanted) {
                std::cmp::Ordering::Less => self.rest = rest,
                std::cmp::Ordering::Equal => return Some(entry),
                std::cmp::Ordering::Greater => return None,
            }
        }
        None
    }
}

/// How the index of a pack begins, in the version that is written for long.
const INDEX_2: &[u8] = b"\xfftOc\0\0\0\x02";

/// The names in the index of a pack from the promisor remote.
struct Names {
    index: Vec<u8>,
    raw: usize,
}

impl Names {
    const START: usize = 8 + 256 * 4;

    fn before(&self, first: usize) -> usize {
        let at = 8 + first * 4;
        self.index.get(at..at + 4).map_or(0, |bytes| u32::from_be_bytes(bytes.try_into().unwrap_or_default()) as usize)
    }

    fn all(&self) -> impl Iterator<Item = &[u8]> {
        self.index[Names::START..Names::START + self.before(255) * self.raw].chunks_exact(self.raw)
    }

    fn has(&self, id: &[u8]) -> bool {
        let first = usize::from(id[0]);
        let mut low = if first == 0 { 0 } else { self.before(first - 1) };
        let mut high = self.before(first).min(self.before(255));
        while low < high {
            let middle = low + (high - low) / 2;
            let at = Names::START + middle * self.raw;
            match self.index[at..at + self.raw].cmp(id) {
                std::cmp::Ordering::Equal => return true,
                std::cmp::Ordering::Less => low = middle + 1,
                std::cmp::Ordering::Greater => high = middle,
            }
        }
        false
    }
}

fn promisor_packs(folder: &std::path::Path, format: Format) -> Result<Vec<Names>> {
    let failed = |path: &std::path::Path, error: std::io::Error| {
        git_error(format!("fatal: could not read {}: {error}", path.display()), 128)
    };
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(failed(folder, error)),
    };
    let mut packs = Vec::new();
    for entry in entries {
        let path = entry.map_err(|error| failed(folder, error))?.path();
        if path.extension().is_none_or(|ending| ending != "promisor") {
            continue;
        }
        let path = path.with_extension("idx");
        let index = match std::fs::read(&path) {
            Ok(index) => index,
            // (a mark that is alone)
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(failed(&path, error)),
        };
        let names = Names { index, raw: format.raw_len() };
        // (another version of the index, which nobody has written for long, or a short file: as if there were no mark)
        if names.index.starts_with(INDEX_2)
            && names.index.len() >= Names::START + names.before(255).saturating_mul(names.raw)
        {
            packs.push(names);
        }
    }
    Ok(packs)
}

#[cfg(test)]
#[path = "connectivity_tests.rs"]
mod tests;
