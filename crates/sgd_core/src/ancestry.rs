//! Questions about history: how many commits, how far two branches are apart, which commits one has and others lack, whether
//! one is on another. What the answers have to be is in artifacts/nogit/design/commit-walk-behaviour.md; the twins are
//! tests/native_commit_walks.rs and tests/native_pushed_commits.rs.
//!
//! **How two sides are compared.** The walk starts at both, takes the most recent commit it knows of, and hands the commit's
//! sides on to its parents. A commit that both sides reach is common, and so is everything below it. A commit can turn out common
//! after it was counted (a wrong date let it come first): it then goes through the walk again and is taken out of the count, so
//! the numbers follow from the parents and not from the dates.
//!
//! **When it may stop.** When only common commits are left to look at, and none of them can lead to one that was counted for one
//! side. With a commit-graph that is certain: a parent's generation is below its child's. Without one only dates can tell.
//! A date that is out of order shows beside its neighbours, so a counted commit is taken to be as old as its youngest parent and
//! as the oldest of its descendants on the way to it, a common one as young as its youngest parent, one without a date as young
//! as its child; and some more commits are looked at beyond that point: first the most recent ones (`BEYOND`), then the ways down from
//! every commit still in the line, all in turn (`IN_TURN`). It all starts anew when the dates turn out wrong there: when the count
//! changes, or when the walk comes to a commit as young as a counted one.
//!
//! What this cannot see: a counted commit that common ones lead to, when every way to it is dated before all counted commits and
//! too long. A way is too long when the most recent `BEYOND` commits and the share it has of `IN_TURN` do not reach its end: 500
//! commits for a line by itself, less beside others. The commit is then counted although it is common.
//!
//! **A commit that cannot be read** ends no walk by itself. It is an error when the answer depends on it: when it counts, or when
//! one that was counted could be behind it.
//!
//! **What it costs.** A few commits are read through libgit2. A walk that goes on (`MANY`) reads them out of the packs, many at a
//! time. A commit takes some forty bytes.

use crate::cancel::{Cancelled, Stop};
use crate::commit_graph::CommitGraph;
use crate::config_value;
use crate::object_id::Format;
use crate::pack_commits::{Batch, FOREIGN, Header, Packs, header};
use crate::process::git_error;
use anyhow::Result;
use git2::{ObjectType, Odb, Oid, Repository};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};

/// Commits that were read one by one before the packs are opened.
const MANY: usize = 1_500;
/// Commits read one by one that leave megabytes of cache in the repository's handle.
const HEAVY: usize = 20_000;
/// Common commits that are looked at after the dates say that the walk is over, the most recent first.
const BEYOND: usize = 400;
/// And after those, on the ways down from all commits in the line, in turn: a way with old dates would never be the most recent.
const IN_TURN: usize = 100;
/// A date below this (the first days of 1970) is no date.
const FIRST_DATE: u64 = 1_000_000;
/// The generation of a commit that no commit-graph knows: its descendants are not in the graph either.
const NEW: u32 = u32::MAX;

// A reference to a parent: a position (in the graph, or in the packs), or one of these with an index.
const NONE: u32 = u32::MAX;
/// into `names`
const NAMED: u32 = 0x8000_0000;
/// into `lists`: this parent and the ones after it, up to `NONE`
const LIST: u32 = 0xc000_0000;
const INDEX: u32 = 0x3fff_ffff;

const LEFT: u8 = 1;
const RIGHT: u8 = 2;
const COMMON: u8 = LEFT | RIGHT;
const WAITING: u8 = 4;
const LISTED: u8 = 8;
/// The commit could not be read.
const UNREADABLE: u8 = 16;

enum Places {
    /// Not looked at yet.
    Unopened,
    Graph(CommitGraph),
    Packs(Packs),
    /// Every commit is read by itself.
    None,
}

/// The commits read so far, by number.
#[derive(Default)]
struct Known {
    reference: Vec<u32>,
    date: Vec<u64>,
    generation: Vec<u32>,
    parents: Vec<[u32; 2]>,
    state: Vec<u8>,
    /// The oldest date on the way to a commit; only while it is counted.
    oldest: Vec<u64>,
}

/// The commits of a range.
pub(crate) struct Range {
    /// Newest first, in Git's order, at most as many as were asked for.
    pub(crate) ids: Vec<Oid>,
    pub(crate) total: usize,
    /// As [`Ancestry::is_heavy`].
    pub(crate) heavy: bool,
}

/// Answers questions about one repository. It keeps what it has read, so many questions in a row (every branch and its upstream)
/// read a commit once.
pub(crate) struct Ancestry<'r> {
    odb: Odb<'r>,
    objects: std::path::PathBuf,
    format: Format,
    stop: &'r dyn Stop,
    places: Places,
    /// The number of the commit at each position, plus one.
    numbers: Vec<u32>,
    names: Vec<(Oid, u32)>,
    by_name: HashMap<Oid, u32>,
    lists: Vec<u32>,
    known: Known,
    unreadable: HashMap<u32, String>,
    /// Where the two sides of this walk met: commits that became common without a common child.
    meets: Vec<u32>,
    /// The unreadable commits this walk came to, with their place in the line.
    stopped: Vec<(u32, u64)>,
    /// `git replace` and `info/grafts`: another object, other parents
    replaced: HashMap<Oid, Oid>,
    grafts: HashMap<Oid, Vec<Oid>>,
    touched: Vec<u32>,
    steps: usize,
    single: usize,
}

type Place = (u32, u64, u32);

/// Whether `tip` is `base` or was built on it: `git merge-base --is-ancestor <base> <tip>`. The one place for decisions (is it
/// merged, is it a fast-forward). Where a commit on the way cannot be read there is no answer: the error names it.
pub(crate) fn leads_to(repo: &Repository, tip: Oid, base: Oid, stop: &dyn Stop) -> Result<bool> {
    if tip == base {
        return Ok(true);
    }
    Ancestry::open(repo, stop)?.is_ancestor(base, tip)
}

/// Whether references move forward: one walk for all of them, opened for the first that needs it.
pub(crate) struct Forward<'r> {
    repo: &'r Repository,
    stop: &'r dyn Stop,
    walk: Option<Ancestry<'r>>,
}

impl<'r> Forward<'r> {
    pub(crate) fn new(repo: &'r Repository, stop: &'r dyn Stop) -> Forward<'r> {
        Forward { repo, stop, walk: None }
    }

    /// Whether there is an object with this name that can be read.
    pub(crate) fn is_here(&self, id: Oid) -> bool {
        self.repo.odb().and_then(|odb| odb.read_header(id)).is_ok()
    }

    /// Whether `new` was built on `old`. No where one of the two is no commit, or is not here: then nothing is known to move
    /// forward. A commit between them that cannot be read is an error that names it.
    pub(crate) fn is_forward(&mut self, old: Oid, new: Oid) -> Result<bool> {
        let odb = self.repo.odb().map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
        if [old, new].iter().any(|id| !matches!(odb.read_header(*id), Ok((_, ObjectType::Commit)))) {
            return Ok(false);
        }
        if self.walk.is_none() {
            self.walk = Some(Ancestry::open(self.repo, self.stop)?);
        }
        self.walk.as_mut().map_or(Ok(false), |walk| walk.is_ancestor(old, new))
    }
}

impl<'r> Ancestry<'r> {
    pub(crate) fn open(repo: &'r Repository, stop: &'r dyn Stop) -> Result<Ancestry<'r>> {
        let config = config_value::as_they_are(repo)
            .map_err(|error| git_error(format!("fatal: {}", config_value::said(&error)), 128))?;
        Ancestry::open_with(repo, &config, stop)
    }

    /// [`Ancestry::open`] for a caller that has a snapshot of the settings.
    pub(crate) fn open_with(repo: &'r Repository, config: &git2::Config, stop: &'r dyn Stop) -> Result<Ancestry<'r>> {
        let fatal = |error: git2::Error| git_error(format!("fatal: {}", error.message()), 128);
        let common = repo.commondir();
        let mut walk = Ancestry {
            odb: repo.odb().map_err(fatal)?,
            objects: common.join("objects"),
            format: Format::of(repo).map_err(|error| git_error(format!("fatal: {error}"), 128))?,
            stop,
            places: Places::Unopened,
            numbers: Vec::new(),
            names: Vec::new(),
            by_name: HashMap::new(),
            lists: Vec::new(),
            known: Known::default(),
            unreadable: HashMap::new(),
            meets: Vec::new(),
            stopped: Vec::new(),
            replaced: HashMap::new(),
            grafts: HashMap::new(),
            touched: Vec::new(),
            steps: 0,
            single: 0,
        };
        // (with a value that says neither yes nor no the replacements count, and the graph is not used)
        if !matches!(config_value::flag(config, "core.usereplacerefs"), Ok(Some(false))) {
            let replacements = crate::ref_store::branches_below(repo, &["refs/replace/"])
                .ok_or_else(|| git_error("fatal: the replaced objects (refs/replace) could not be read", 128))?;
            for (name, target) in replacements {
                if let (Some(of), Some(by)) = (name.strip_prefix("refs/replace/"), target)
                    && let Ok(of) = walk.format.parse(of)
                {
                    walk.replaced.insert(of, by);
                }
            }
        }
        walk.read_grafts(&common.join("info").join("grafts"), false)?;
        walk.read_grafts(&common.join("shallow"), true)?;
        if walk.replaced.is_empty() && walk.grafts.is_empty() {
            // (Git, too, does not use the graph where a commit has other parents than it was written with)
            if matches!(config_value::flag(config, "core.commitgraph"), Ok(None | Some(true)))
                && let Some(graph) =
                    CommitGraph::open(&walk.objects).filter(|graph| graph.hash_len() == walk.format.raw_len())
            {
                walk.numbers = vec![0; graph.len() as usize];
                walk.places = Places::Graph(graph);
            }
        } else {
            // these are known before anything else can bring them in as they were written
            let ids: Vec<Oid> = walk.replaced.keys().chain(walk.grafts.keys()).copied().collect();
            for id in ids {
                if walk.odb.exists(id) {
                    let reference = walk.refer(id);
                    walk.number(reference);
                }
            }
        }
        Ok(walk)
    }

    /// The replaced objects, and the commits that have other parents than they were written with.
    pub(crate) fn into_changed(self) -> (HashMap<Oid, Oid>, HashMap<Oid, Vec<Oid>>) {
        (self.replaced, self.grafts)
    }

    /// `info/grafts` (a commit and its parents in each line) or `shallow` (commits without any). As Git takes them: in `grafts`
    /// one blank or tab stands between two ids, the first of two lines for a commit counts, and a bad line does not; in
    /// `shallow` what follows the id does not matter, and a line that begins with none, also an empty one, ends every read.
    fn read_grafts(&mut self, path: &std::path::Path, shallow: bool) -> Result<()> {
        let text = match std::fs::read(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(git_error(format!("fatal: could not read {}: {error}", path.display()), 128)),
        };
        let parse = |id: &[u8]| std::str::from_utf8(id).ok().and_then(|id| self.format.parse(id).ok());
        let lines = text.split_inclusive(|byte| *byte == b'\n').map(|line| line.strip_suffix(b"\n").unwrap_or(line));
        for (at, line) in lines.enumerate() {
            if shallow {
                let Some(id) = line.get(..self.format.hex_len()).and_then(parse) else {
                    return Err(git_error(
                        format!("fatal: line {} of {} does not begin with the id of a commit", at + 1, path.display()),
                        128,
                    ));
                };
                // (a commit in both files has no parents)
                self.grafts.insert(id, Vec::new());
                continue;
            }
            let line = line.trim_ascii_end();
            if line.is_empty() || line.starts_with(b"#") {
                continue;
            }
            let ids: Option<Vec<Oid>> = line.split(|byte| byte.is_ascii_whitespace()).map(parse).collect();
            if let Some(ids) = ids {
                self.grafts.entry(ids[0]).or_insert_with(|| ids[1..].to_vec());
            }
        }
        Ok(())
    }

    // ---- reading ----

    /// The reference for a name: its position where there is one.
    fn refer(&mut self, id: Oid) -> u32 {
        let position = match &self.places {
            Places::Graph(graph) => graph.find(id.as_bytes()),
            Places::Packs(packs) => packs.find(&id),
            Places::Unopened | Places::None => None,
        };
        if let Some(position) = position {
            return position;
        }
        let names = &mut self.names;
        NAMED
            | *self.by_name.entry(id).or_insert_with(|| {
                names.push((id, 0));
                names.len() as u32 - 1
            })
    }

    /// The number of the commit a reference means; it is read when it is not known yet.
    fn number(&mut self, reference: u32) -> u32 {
        if reference & NAMED == 0 {
            let number = self.numbers[reference as usize];
            return if number > 0 { number - 1 } else { self.read_position(reference) };
        }
        let index = (reference & INDEX) as usize;
        let (id, number) = self.names[index];
        if number > 0 {
            return number - 1;
        }
        if matches!(self.places, Places::Unopened) && self.known.date.len() >= MANY {
            self.open_packs();
        }
        let position = match &self.places {
            Places::Packs(packs) => packs.find(&id),
            _ => None,
        };
        let number = match position {
            Some(position) if self.numbers[position as usize] > 0 => self.numbers[position as usize] - 1,
            Some(position) => self.read_position(position),
            None => self.read_one(id, reference),
        };
        self.names[index].1 = number + 1;
        number
    }

    fn open_packs(&mut self) {
        self.places = Places::None;
        if let Some(packs) = Packs::open(&self.objects, self.format) {
            self.numbers = vec![0; packs.len()];
            for (id, number) in &self.names {
                if *number > 0
                    && let Some(position) = packs.find(id)
                {
                    self.numbers[position as usize] = *number;
                }
            }
            self.places = Places::Packs(packs);
        }
    }

    fn read_position(&mut self, position: u32) -> u32 {
        let id = match &mut self.places {
            Places::Graph(graph) => {
                let mut parents = Vec::new();
                if graph.parents(position, &mut parents).is_some()
                    && let Some((generation, date)) = graph.generation(position)
                {
                    let generation = if generation == 0 { NEW } else { generation };
                    let number = self.add(position, date, generation, &parents);
                    self.numbers[position as usize] = number + 1;
                    return number;
                }
                graph.name(position)
            }
            Places::Packs(packs) => {
                let batches = packs.around(position);
                let id = packs.name(position);
                for batch in batches {
                    self.take(&batch);
                }
                let number = self.numbers[position as usize];
                if number > 0 {
                    return number - 1;
                }
                id
            }
            Places::Unopened | Places::None => None,
        };
        let number = self.read_one(id.unwrap_or_else(|| self.format.zero()), position);
        self.numbers[position as usize] = number + 1;
        number
    }

    /// Takes what was read out of a pack. A commit that is known already stays as it is.
    fn take(&mut self, batch: &Batch) {
        for (position, stated, long) in &batch.damaged {
            if self.numbers[*position as usize] == 0 {
                let id = self.id_at(*position);
                let reason =
                    format!("fatal: commit {id} is damaged: the pack says it has {stated} bytes, and it has {long}");
                self.numbers[*position as usize] = self.add_unreadable(*position, reason) + 1;
            }
        }
        let mut parents = Vec::new();
        for found in &batch.commits {
            if self.numbers[found.position as usize] > 0 {
                continue;
            }
            parents.clear();
            for parent in &batch.parents[found.first as usize..(found.first + found.count) as usize] {
                let reference = if parent & FOREIGN == 0 {
                    *parent
                } else {
                    self.refer(batch.foreign[(parent & !FOREIGN) as usize])
                };
                parents.push(reference);
            }
            let number = self.add(found.position, found.date, NEW, &parents);
            self.numbers[found.position as usize] = number + 1;
        }
    }

    /// Reads one commit through libgit2, which finds it wherever it is. One that cannot be read is known as such: only a question
    /// that needs it fails.
    fn read_one(&mut self, id: Oid, reference: u32) -> u32 {
        self.single += 1;
        let source = self.replaced.get(&id).copied().unwrap_or(id);
        let read = match self.odb.read(source) {
            Ok(object) if object.kind() == ObjectType::Commit => {
                header(object.data(), self.format).ok_or_else(|| format!("fatal: bad tree or parent in commit {id}"))
            }
            Ok(_) => Err(format!("fatal: object {id} is not a commit")),
            Err(error) => Err(format!("fatal: could not read commit {id}: {}", error.message())),
        };
        match read {
            Ok(Header { date, mut parents }) => {
                if let Some(others) = self.grafts.get(&id) {
                    parents.clone_from(others);
                }
                let references: Vec<u32> = parents.into_iter().map(|parent| self.refer(parent)).collect();
                self.add(reference, date, NEW, &references)
            }
            Err(reason) => self.add_unreadable(reference, reason),
        }
    }

    fn add_unreadable(&mut self, reference: u32, reason: String) -> u32 {
        let number = self.add(reference, 0, NEW, &[]);
        self.known.state[number as usize] = UNREADABLE;
        self.unreadable.insert(number, reason);
        number
    }

    fn add(&mut self, reference: u32, date: u64, generation: u32, parents: &[u32]) -> u32 {
        let known = &mut self.known;
        known.reference.push(reference);
        known.date.push(date);
        if matches!(self.places, Places::Graph(_)) {
            known.generation.push(generation);
        }
        known.parents.push(match parents {
            [] => [NONE, NONE],
            [one] => [*one, NONE],
            [one, two] => [*one, *two],
            [one, rest @ ..] => {
                let list = LIST | self.lists.len() as u32;
                self.lists.extend_from_slice(rest);
                self.lists.push(NONE);
                [*one, list]
            }
        });
        known.state.push(0);
        known.oldest.push(u64::MAX);
        known.date.len() as u32 - 1
    }

    /// The numbers of a commit's parents, in order.
    fn parents(&mut self, number: u32, into: &mut Vec<u32>) {
        into.clear();
        let [one, two] = self.known.parents[number as usize];
        for reference in [one, two] {
            if reference == NONE {
                return;
            }
            if reference & LIST == LIST {
                let mut at = (reference & INDEX) as usize;
                while self.lists[at] != NONE {
                    let parent = self.number(self.lists[at]);
                    into.push(parent);
                    at += 1;
                }
            } else {
                let parent = self.number(reference);
                into.push(parent);
            }
        }
    }

    fn id(&self, number: u32) -> Oid {
        self.id_at(self.known.reference[number as usize])
    }

    fn id_at(&self, reference: u32) -> Oid {
        let found = if reference & NAMED != 0 {
            Some(self.names[(reference & INDEX) as usize].0)
        } else {
            match &self.places {
                Places::Graph(graph) => graph.name(reference),
                Places::Packs(packs) => packs.name(reference),
                Places::Unopened | Places::None => None,
            }
        };
        found.unwrap_or_else(|| self.format.zero())
    }

    // ---- walking ----

    /// The number of a commit a question names; it has to be readable.
    fn start(&mut self, id: Oid) -> Result<u32> {
        let reference = self.refer(id);
        let number = self.number(reference);
        if self.unreadable.contains_key(&number) { Err(self.unreadable(number)) } else { Ok(number) }
    }

    fn step(&mut self) -> Result<()> {
        self.steps += 1;
        if self.steps.is_multiple_of(256) && self.stop.is_stopped() {
            return Err(Cancelled.into());
        }
        Ok(())
    }

    fn forget_marks(&mut self) {
        self.meets.clear();
        self.stopped.clear();
        for number in self.touched.drain(..) {
            self.known.state[number as usize] &= UNREADABLE;
            self.known.oldest[number as usize] = u64::MAX;
        }
    }

    fn generation(&self, number: u32) -> u32 {
        self.known.generation.get(number as usize).copied().unwrap_or(NEW)
    }

    fn unreadable(&self, number: u32) -> anyhow::Error {
        git_error(self.unreadable.get(&number).cloned().unwrap_or_default(), 128)
    }

    /// Fails when the walk came to an unreadable commit that counts, or one that `lowest` (the counted commit that is lowest in
    /// history) could be behind.
    fn whole(&self, counted: impl Fn(u8) -> bool, lowest: Option<(u32, u64)>) -> Result<()> {
        for (number, key) in &self.stopped {
            let hides = lowest.is_some_and(|(generation, oldest)| generation != NEW || *key >= oldest);
            if hides || counted(self.known.state[*number as usize]) {
                return Err(self.unreadable(*number));
            }
        }
        Ok(())
    }

    /// Whether libgit2 read so many commits that its handle is better closed than kept.
    pub(crate) fn is_heavy(&self) -> bool {
        self.single >= HEAVY
    }

    fn count_use_of_the_graph(&self) {
        if matches!(self.places, Places::Graph(_)) {
            crate::commit_graph::USES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// `git rev-list --count <tip>`.
    pub(crate) fn count(&mut self, tip: Oid) -> Result<usize> {
        self.count_use_of_the_graph();
        self.forget_marks();
        let tip = self.start(tip)?;
        self.reach(vec![tip], usize::MAX)
    }

    /// How many commits can be reached from these; the walk ends when there are more than `limit`. No commit has a mark yet.
    fn reach(&mut self, tips: Vec<u32>, limit: usize) -> Result<usize> {
        let (mut open, mut parents) = (Vec::new(), tips);
        loop {
            for number in &parents {
                let state = &mut self.known.state[*number as usize];
                if *state & LEFT == 0 {
                    *state |= LEFT;
                    self.touched.push(*number);
                    open.push(*number);
                }
            }
            if self.touched.len() > limit {
                break;
            }
            let Some(number) = open.pop() else { break };
            self.step()?;
            if self.known.state[number as usize] & UNREADABLE != 0 {
                return Err(self.unreadable(number));
            }
            self.parents(number, &mut parents);
        }
        Ok(self.touched.len())
    }

    /// `git rev-list --left-right --count <one>...<two>`: the commits only `one` has, and the ones only `two` has.
    pub(crate) fn apart(&mut self, one: Oid, two: Oid) -> Result<(usize, usize)> {
        let (one, two) = (self.start(one)?, self.start(two)?);
        self.compare(&[one], &[two], true, None)
    }

    /// The commits where the two sides of the last [`Ancestry::apart`] met. The merge bases of the two are among them; a
    /// commit that another one of them leads to can be among them too. Empty when the two have no common commit.
    pub(crate) fn meeting(&self) -> Vec<Oid> {
        self.meets.iter().map(|number| self.id(*number)).collect()
    }

    /// `git rev-list <tip> --not <others>`: how many, and the first `limit` of them.
    pub(crate) fn range(&mut self, tip: Oid, others: &[Oid], limit: usize) -> Result<Range> {
        let tip = self.start(tip)?;
        let others = others.iter().map(|other| self.start(*other)).collect::<Result<Vec<u32>>>()?;
        let total = self.compare(&[tip], &others, false, None)?.0;
        let mut ids = Vec::with_capacity(limit.min(total));
        // The newest of the commits whose child is listed; among equal dates the one found first.
        let (mut open, mut parents, mut found) = (BinaryHeap::new(), Vec::new(), 0u32);
        let state = self.known.state[tip as usize];
        if state & COMMON == LEFT {
            open.push((self.known.date[tip as usize], Reverse(found), tip));
        }
        while ids.len() < limit
            && let Some((_, _, number)) = open.pop()
        {
            self.step()?;
            ids.push(self.id(number));
            self.parents(number, &mut parents);
            for parent in &parents {
                let state = &mut self.known.state[*parent as usize];
                if *state & (COMMON | LISTED) == LEFT {
                    *state |= LISTED;
                    found += 1;
                    open.push((self.known.date[*parent as usize], Reverse(found), *parent));
                }
            }
        }
        Ok(Range { ids, total, heavy: self.is_heavy() })
    }

    /// How many commits `tips` reach that `others` do not; a number above `limit` only says that there are more than that. Without
    /// others the walk ends there; with them it goes on, since a counted commit can still turn out to be one of theirs.
    pub(crate) fn count_up_to(&mut self, tips: &[Oid], others: &[Oid], limit: usize) -> Result<usize> {
        let tips = tips.iter().map(|tip| self.start(*tip)).collect::<Result<Vec<u32>>>()?;
        let others = others.iter().map(|other| self.start(*other)).collect::<Result<Vec<u32>>>()?;
        if tips.is_empty() {
            return Ok(0);
        }
        if !others.is_empty() {
            return Ok(self.compare(&tips, &others, false, None)?.0);
        }
        self.count_use_of_the_graph();
        self.forget_marks();
        self.reach(tips, limit)
    }

    /// `git merge-base --is-ancestor <old> <new>`.
    pub(crate) fn is_ancestor(&mut self, old: Oid, new: Oid) -> Result<bool> {
        let (old, new) = (self.start(old)?, self.start(new)?);
        let walked = self.compare(&[old], &[new], true, Some(old));
        let state = &self.known.state;
        if state[old as usize] & RIGHT != 0 {
            return Ok(true);
        }
        // `old` was built on `new`, so it is no ancestor of it, whatever could not be read further down
        if state[new as usize] & LEFT != 0 {
            return Ok(false);
        }
        walked.map(|_| false)
    }

    /// Whether the walk may end before a common commit at this place, the highest in history of those in the line. `beyond`:
    /// how many commits were looked at although the dates spoke for an end, since the last sign that they are wrong here.
    fn is_over(&self, generation: u32, key: u64, lowest: (u32, u64), beyond: &mut usize) -> bool {
        let (lowest_generation, oldest) = lowest;
        if (generation, lowest_generation) != (NEW, NEW) {
            // a commit leads only to lower generations, and one the graph knows only to others it knows
            return generation <= lowest_generation;
        }
        // (a common commit as young as a counted one, after older ones: it may well lead there, whatever the dates said before)
        *beyond = if key < oldest { *beyond + 1 } else { 0 };
        *beyond > BEYOND
    }

    /// Follows the ways down from the common commits in the line, one step on each in turn, the oldest first. When one leads to a
    /// counted commit, or to one as young as `oldest`: the commits seen, all common. Else none.
    fn look_in_turn(
        &mut self,
        open: &BinaryHeap<Place>,
        oldest: u64,
        counted: &impl Fn(u8) -> bool,
    ) -> Result<Vec<u32>> {
        let mut line: Vec<Place> = open.iter().copied().collect();
        line.sort_unstable_by_key(|(_, key, number)| (*key, *number));
        let mut ways: VecDeque<u32> = line.into_iter().map(|(_, _, number)| number).collect();
        let mut seen: HashSet<u32> = ways.iter().copied().collect();
        let mut parents = Vec::new();
        for _ in 0..IN_TURN {
            let Some(number) = ways.pop_front() else { break };
            self.step()?;
            self.parents(number, &mut parents);
            for parent in &parents {
                let state = self.known.state[*parent as usize];
                if state & COMMON == COMMON || !seen.insert(*parent) {
                    // (what is common already has been passed, or waits in the line)
                    continue;
                }
                if counted(state) || self.known.date[*parent as usize] >= oldest {
                    return Ok(seen.into_iter().collect());
                }
                ways.push_back(*parent);
            }
        }
        Ok(Vec::new())
    }

    /// How old and how young a commit may be taken to be, from its own date and its parents'. With a generation nobody asks.
    fn dates(&mut self, number: u32) -> (u64, u64) {
        let date = self.known.date[number as usize];
        if self.generation(number) != NEW {
            return (date, date);
        }
        let mut parents = Vec::new();
        self.parents(number, &mut parents);
        let youngest = parents.iter().map(|parent| self.known.date[*parent as usize]).max();
        let youngest = youngest.unwrap_or(date);
        (if date < FIRST_DATE { youngest } else { date.min(youngest) }, date.max(youngest))
    }

    /// Marks what each side reaches, as far as it is needed to know the commits that only the left tips reach, and with `both`
    /// those that only the right ones reach. Their numbers; they mean nothing when the right side has reached `wanted`, which
    /// ends the walk.
    fn compare(&mut self, left: &[u32], right: &[u32], both: bool, wanted: Option<u32>) -> Result<(usize, usize)> {
        self.count_use_of_the_graph();
        self.forget_marks();
        let counted = |state: u8| state & COMMON == LEFT || (both && state & COMMON == RIGHT);
        let (mut counts, mut waiting) = ([0usize; 4], 0usize);
        let mut open: BinaryHeap<Place> = BinaryHeap::new();
        // the counted commits the walk has passed, the one that is lowest in history first
        let mut passed: BinaryHeap<Reverse<Place>> = BinaryHeap::new();
        let mut parents = Vec::new();
        for (tips, side) in [(left, LEFT), (right, RIGHT)] {
            for tip in tips {
                self.hand_on(*tip, side, (u64::MAX, 0), &mut counts, &mut waiting, &counted, &mut open);
            }
        }
        let (mut beyond, mut settled) = (0, 1);
        let (mut lowest, mut unknown) = (None, None);
        while let Some((generation, date, _)) = open.peek().copied() {
            if wanted.is_some_and(|wanted| self.known.state[wanted as usize] & RIGHT != 0) {
                break;
            }
            // (with a commit-graph the generations tell it, and an ancestor is found without this)
            if waiting == 0 && self.meets.len() > settled && generation == NEW && wanted.is_none() {
                settled = self.meets.len() * 2;
                for number in self.settle()? {
                    self.hand_on(number, COMMON, (u64::MAX, 0), &mut counts, &mut waiting, &counted, &mut open);
                }
                continue;
            }
            if waiting == 0 {
                lowest = self.lowest(&mut passed, &counted);
                let Some(lowest) = lowest else { break };
                if self.is_over(generation, date, lowest, &mut beyond) {
                    let found =
                        if generation == NEW { self.look_in_turn(&open, lowest.1, &counted)? } else { Vec::new() };
                    if found.is_empty() {
                        break;
                    }
                    beyond = 0;
                    for number in found {
                        self.hand_on(number, COMMON, (u64::MAX, 0), &mut counts, &mut waiting, &counted, &mut open);
                    }
                    continue;
                }
            }
            let Some((_, key, number)) = open.pop() else { break };
            self.step()?;
            let state = &mut self.known.state[number as usize];
            *state &= !WAITING;
            let state = *state;
            if state & UNREADABLE != 0 {
                self.stopped.push((number, key));
            }
            let undecided = waiting > 0;
            let oldest = self.known.oldest[number as usize];
            if counted(state) {
                waiting -= 1;
                passed.push(Reverse((self.generation(number), oldest, number)));
            }
            self.parents(number, &mut parents);
            let in_the_count =
                |counts: &[usize; 4]| counts[usize::from(LEFT)] + usize::from(both) * counts[usize::from(RIGHT)];
            let before = in_the_count(&counts);
            for parent in &parents {
                // (whether a commit was pushed is not told by dates: what lies behind this one is not known)
                if wanted.is_some() && undecided && self.known.state[*parent as usize] & UNREADABLE != 0 {
                    unknown = unknown.or(Some(*parent));
                }
                self.hand_on(*parent, state & COMMON, (oldest, key), &mut counts, &mut waiting, &counted, &mut open);
            }
            // A counted commit behind common ones, or one that leaves the count: the dates are wrong hereabouts, and what was
            // looked at beyond them says nothing about the commits still to come.
            if counted(state) || in_the_count(&counts) < before {
                beyond = 0;
            }
        }
        if open.is_empty() {
            lowest = self.lowest(&mut passed, &counted);
        }
        if wanted.is_some_and(|wanted| self.known.state[wanted as usize] & RIGHT != 0) {
            return Ok((0, 0));
        }
        if let Some(number) = unknown {
            return Err(self.unreadable(number));
        }
        self.whole(counted, lowest)?;
        #[cfg(test)]
        self.recount(&counts, waiting, counted);
        Ok((counts[usize::from(LEFT)], counts[usize::from(RIGHT)]))
    }

    /// The totals of a walk are what the marks of its commits say.
    #[cfg(test)]
    fn recount(&self, counts: &[usize; 4], waiting: usize, counted: impl Fn(u8) -> bool) {
        let states: Vec<u8> = self.touched.iter().map(|number| self.known.state[*number as usize]).collect();
        for sides in [LEFT, RIGHT, COMMON] {
            let marked = states.iter().filter(|state| **state & COMMON == sides).count();
            assert_eq!(counts[usize::from(sides)], marked, "sides {sides}");
        }
        assert_eq!(waiting, states.iter().filter(|state| **state & WAITING != 0 && counted(**state)).count());
    }

    /// Whether one of the places where the sides met leads to another. The ways down from them are followed until
    /// they have joined, whatever the dates say; the commits on them, all common, are returned. A counted commit on
    /// such a way was none. (Two sides nearly always meet in one place, and then nobody asks.)
    fn settle(&mut self) -> Result<Vec<u32>> {
        let meets: Vec<u32> = self.meets.iter().take(64).copied().collect();
        let all = u64::MAX >> (64 - meets.len());
        // which of the places lead to a commit, and whether it is in the line
        let mut seen: HashMap<u32, (u64, bool)> = HashMap::new();
        let (mut open, mut parents, mut apart) = (BinaryHeap::new(), Vec::new(), meets.len());
        for (bit, number) in meets.into_iter().enumerate() {
            seen.insert(number, (1 << bit, true));
            open.push((self.dates(number).1, number));
        }
        while apart > 0
            && let Some((_, number)) = open.pop()
        {
            self.step()?;
            let Some(entry) = seen.get_mut(&number) else { continue };
            entry.1 = false;
            let from = entry.0;
            apart -= usize::from(from != all);
            self.parents(number, &mut parents);
            for parent in &parents {
                let entry = seen.entry(*parent).or_default();
                let (before, waits) = *entry;
                let now = before | from;
                if now == before {
                    continue;
                }
                *entry = (now, true);
                if waits {
                    apart -= usize::from(before != all && now == all);
                } else {
                    apart += usize::from(now != all);
                    open.push((self.dates(*parent).1, *parent));
                }
            }
        }
        Ok(seen.into_keys().collect())
    }

    /// The generation and the date of the counted commit that is lowest in history.
    fn lowest(&self, passed: &mut BinaryHeap<Reverse<Place>>, counted: &impl Fn(u8) -> bool) -> Option<(u32, u64)> {
        while passed.peek().is_some_and(|Reverse(place)| !counted(self.known.state[place.2 as usize])) {
            passed.pop();
        }
        passed.peek().map(|Reverse((generation, oldest, _))| (*generation, *oldest))
    }

    /// Gives a commit the sides of its child, and puts it into the line when that is news. `from`: the oldest date on the way to
    /// the child, and the child's place in the line.
    ///
    /// The counts are kept as a ledger: what the commit weighed before is taken out, what it weighs now is put in. So one that
    /// was counted for a side and turns out common needs no rule of its own.
    #[allow(clippy::too_many_arguments)]
    fn hand_on(
        &mut self,
        number: u32,
        side: u8,
        from: (u64, u64),
        counts: &mut [usize; 4],
        waiting: &mut usize,
        counted: &impl Fn(u8) -> bool,
        open: &mut BinaryHeap<Place>,
    ) {
        let at = number as usize;
        let before = self.known.state[at];
        let is_news = before | side != before;
        if !is_news && before & WAITING == 0 {
            return;
        }
        let is_in_the_line = before & WAITING != 0;
        let (old, young) = if is_in_the_line { (u64::MAX, 0) } else { self.dates(number) };
        let oldest = &mut self.known.oldest[at];
        *oldest = (*oldest).min(old).min(from.0);
        if !is_news {
            return;
        }
        let after = before | side | WAITING;
        self.known.state[at] = after;
        let sides = |state: u8| usize::from(state & COMMON);
        let waits = |state: u8| usize::from(state & WAITING != 0 && counted(state));
        if sides(before) == 0 {
            self.touched.push(number);
        } else {
            counts[sides(before)] -= 1;
        }
        counts[sides(after)] += 1;
        *waiting = *waiting + waits(after) - waits(before);
        if side != COMMON && after & COMMON == COMMON {
            // (the child had one side only: the two meet here)
            self.meets.push(number);
        }
        if !is_in_the_line {
            let place = if self.known.date[at] < FIRST_DATE { young.max(from.1) } else { young };
            open.push((self.generation(number), place, number));
        }
    }
}

#[cfg(test)]
mod tests_of_the_counts {
    use super::*;
    use crate::Cancel;
    use std::collections::HashSet;

    /// A repository whose commits are these: the date and the parents (earlier numbers) of each.
    fn repository(name: &str, commits: &[(u64, Vec<usize>)]) -> (std::path::PathBuf, Repository, Vec<Oid>) {
        let folder = std::env::temp_dir().join(format!("sgd-ancestry-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let repo = Repository::init_bare(&folder).unwrap();
        let mut ids: Vec<Oid> = Vec::new();
        {
            let odb = repo.odb().unwrap();
            let tree = odb.write(ObjectType::Tree, b"").unwrap();
            for (number, (date, parents)) in commits.iter().enumerate() {
                let parents: String = parents.iter().map(|parent| format!("parent {}\n", ids[*parent])).collect();
                let who = format!("P <p@example.com> {date} +0000");
                let text = format!("tree {tree}\n{parents}author {who}\ncommitter {who}\n\n{number}\n");
                ids.push(odb.write(ObjectType::Commit, text.as_bytes()).unwrap());
            }
        }
        (folder, repo, ids)
    }

    fn reached(commits: &[(u64, Vec<usize>)], tip: usize) -> HashSet<usize> {
        let (mut seen, mut open) = (HashSet::from([tip]), vec![tip]);
        while let Some(number) = open.pop() {
            open.extend(commits[number].1.iter().copied().filter(|parent| seen.insert(*parent)));
        }
        seen
    }

    /// Many pairs in histories with one date in ten wrong, some with one parent named twice, one with a commit-graph, one so long
    /// that the dates end most walks: the numbers are those the parents give, and `compare` counts its marks again at its end
    /// (`recount`).
    #[test]
    fn the_counts_are_those_of_the_marks() {
        let mut seed = 88_172_645_463_325_252u64;
        let mut below = |end: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % end as u64) as usize
        };
        let (mut twice, mut ended_early) = (0, 0);
        for history in 0..14 {
            let (graph, long) = (history == 12, history == 13);
            let length = if long { 4_000 } else { 150 };
            let mut commits: Vec<(u64, Vec<usize>)> = Vec::new();
            for number in 0..length {
                let mut parents = Vec::new();
                for _ in 0..if number == 0 { 0 } else { 1 + below(5) / 3 } {
                    let parent = number - 1 - below(number.min(12));
                    twice += usize::from(parents.contains(&parent));
                    parents.push(parent);
                }
                let wrong = if below(10) == 0 { below(20_000) as u64 } else { 10_000 };
                commits.push((1_000_000_000 + number as u64 * 60 + wrong, parents));
            }
            let (folder, repo, ids) = repository(&format!("marks{history}"), &commits);
            if graph {
                for (number, id) in ids.iter().enumerate() {
                    repo.reference(&format!("refs/heads/b{number}"), *id, false, "").unwrap();
                }
                crate::index_tests::common::run(&folder, &["commit-graph", "write", "--reachable"]);
            }
            let cancel = Cancel::new();
            let mut walk = Ancestry::open(&repo, &cancel).unwrap();
            assert_eq!(matches!(walk.places, Places::Graph(_)), graph);
            for _ in 0..if long { 40 } else { 80 } {
                // (in the long one two of the newest, so that most of it is common)
                let mut pick = || if long { length - 1 - below(200) } else { below(length) };
                let (one, two) = (pick(), pick());
                let (left, right) = (reached(&commits, one), reached(&commits, two));
                let truth = (left.difference(&right).count(), right.difference(&left).count());
                let steps = walk.steps;
                assert_eq!(walk.apart(ids[one], ids[two]).unwrap(), truth, "history {history}: {one}...{two}");
                ended_early += usize::from(long && walk.steps - steps < length / 2);
                assert_eq!(
                    walk.range(ids[one], &[ids[two]], 3).unwrap().total,
                    truth.0,
                    "history {history}: {two}..{one}"
                );
                assert_eq!(walk.is_ancestor(ids[one], ids[two]).unwrap(), right.contains(&one));
            }
            drop(walk);
            drop(repo);
            let _ = std::fs::remove_dir_all(folder);
        }
        assert!(twice > 20 && ended_early > 20, "{twice} parents named twice, {ended_early} walks ended by dates");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index_tests::common::{Sandbox, command, native, run};

    /// Odd lines in `info/grafts` and `shallow`, beside Git's `rev-list --count` and `log --format=%H`: the walk itself, and the
    /// whole engine, which opens the repository where Git does. It reads no history with grafts yet, and says so.
    #[test]
    fn odd_lines_of_grafts_and_shallow_mean_what_they_mean_to_git() {
        let name = "ancestry::tests::odd_lines_of_grafts_and_shallow_mean_what_they_mean_to_git";
        crate::network_stage::in_own_process(name, odd_lines);
    }

    fn odd_lines() {
        let sandbox = Sandbox::new("ancestry_grafts");
        let folder = sandbox.path(&["repo"]);
        run(&sandbox.root, &["init", "--quiet", "--initial-branch=main", folder.to_str().unwrap()]);
        let mut ids = vec![String::new()];
        for number in 1..=8 {
            run(&folder, &["commit", "--quiet", "--allow-empty", "-m", &format!("number {number}")]);
            ids.push(run(&folder, &["rev-parse", "HEAD"]).trim().to_string());
        }
        let (two, four, five, seven) = (&ids[2], &ids[4], &ids[5], &ids[7]);
        let graft = format!("{seven} {two}\n");
        let grafts = [
            ("a parent", graft.clone(), Some(4)),
            ("two lines, the first counts", format!("{graft}{seven} {four}\n"), Some(4)),
            ("a line with no parent after it", format!("{graft}{seven}\n"), Some(4)),
            ("a bad line, then a good one", format!("{seven} x\n{graft}"), Some(4)),
            ("a tab", format!("{seven}\t{two}\n"), Some(4)),
            ("two blanks", format!("{seven}  {two}\n"), Some(8)),
            ("a blank at the end", format!("{seven} {two} \n"), Some(4)),
            ("a blank first", format!(" {seven} {two}\n"), Some(8)),
            ("capitals", graft.to_uppercase(), Some(4)),
            ("CRLF", format!("{seven} {two}\r\n"), Some(4)),
            ("more text", format!("{seven} {two} more\n"), Some(8)),
            ("comment and empty line", format!("# text\n\n{graft}"), Some(4)),
        ];
        let shallow = [
            ("a list", format!("{five}\n"), Some(4)),
            ("no line end", five.clone(), Some(4)),
            ("an empty file", String::new(), Some(8)),
            ("an empty line first", format!("\n{five}\n"), None),
            ("an empty line last", format!("{five}\n\n"), None),
            ("more text behind it", format!("{five} more\n"), Some(4)),
            ("glued to it", format!("{five}abc\n"), Some(4)),
            ("CRLF", format!("{five}\r\n"), Some(4)),
            ("a blank first", format!(" {five}\n"), None),
            ("no id", "zz\n".to_string(), None),
        ];
        let cases = grafts.map(|(what, text, count)| (what, Some(text), None, count)).into_iter();
        let cases = cases.chain(shallow.map(|(what, text, count)| (what, None, Some(text), count)));
        let both = ("a commit in both", Some(format!("{five} {two}\n")), Some(format!("{five}\n")), Some(4));
        std::fs::create_dir_all(folder.join(".git/info")).unwrap();
        let mut wrong = Vec::new();
        for (what, grafts, shallow, right) in cases.chain([both]) {
            // (opened before: libgit2 reads the two files itself then)
            let repo = Repository::open(&folder).unwrap();
            for (name, text) in [(".git/info/grafts", &grafts), (".git/shallow", &shallow)] {
                if let Some(text) = text {
                    std::fs::write(folder.join(name), text).unwrap();
                }
            }
            let ask = |arguments: &[&str]| {
                let output = command().current_dir(&folder).args(arguments).output().unwrap();
                output.status.success().then(|| String::from_utf8(output.stdout).unwrap())
            };
            let count = ask(&["rev-list", "--count", "main"]).map(|text| text.trim().parse::<usize>().unwrap());
            let log = ask(&["log", "--format=%H", "main"]);
            assert_eq!(count, right, "{what}, Git");
            assert_eq!(log.as_ref().map(|log| log.lines().count()), right, "{what}, Git's log");
            let cancel = crate::Cancel::new();
            let tip = Oid::from_str(&ids[8]).unwrap();
            let walk = Ancestry::open(&repo, &cancel).and_then(|mut walk| walk.count(tip));
            if walk.as_ref().ok().copied() != right {
                wrong.push(format!("{what}: Git {right:?}, the walk {walk:?}"));
            }
            let git = native(Vec::new());
            let opened = git.open(&folder);
            match &opened {
                Ok(_) if right.is_none() => wrong.push(format!("{what}: Git does not open it, the engine does")),
                Err(error) if right.is_some() || !error.to_string().contains("shallow does not begin with") => {
                    wrong.push(format!("{what}: Git {right:?}, opened {error}"));
                }
                _ => {}
            }
            let engine = opened.as_ref().map(|location| {
                let page = git.history_page(location, &ids[8], 0, 100);
                (git.count_commits(location, &ids[8]), page.map(|page| page.items))
            });
            if let Ok((counted, page)) = engine {
                let page = page.map(|page| page.into_iter().map(|commit| commit.id + "\n").collect::<String>());
                let shown = (counted.as_ref().ok().map(|count| *count as usize), page.as_ref().ok());
                println!("EVIDENCE|{what}: count {counted:?}, page {}", page.is_ok());
                let answered = grafts.is_some() || (shown.0.is_some() && shown.1.is_some());
                if !answered
                    || shown.0.is_some_and(|count| Some(count) != right)
                    || shown.1.is_some_and(|page| Some(page) != log.as_ref())
                {
                    wrong.push(format!("{what}: Git {right:?}, the engine {counted:?} and {page:?}"));
                }
            } else {
                println!("EVIDENCE|{what}: not opened");
            }
            for name in [".git/info/grafts", ".git/shallow"] {
                let _ = std::fs::remove_file(folder.join(name));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }
}
