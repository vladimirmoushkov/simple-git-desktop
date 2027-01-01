//! What two trees have different. Only the folders whose id differs are opened: a commit that touches one file of a tree with
//! a hundred thousand reads the trees on the way to it, not all of them.
//!
//! A commit that changes files all over a large checkout has thousands of small folders to compare. So the bytes of the two
//! trees are walked side by side, line by line, and nothing is kept of a line that both have. That needs lines in Git's order: a
//! pair of folders that is not plainly so is compared by name (`by_name`). When something can't be read, the whole comparison is
//! made again that way: the words of the error are libgit2's then, and one folder is named, whichever pairs came first.
//!
//! Reading the trees is nearly all of the work, and the folders don't depend on each other. So where many wait, a few
//! threads take them (`Helpers`).

use crate::native::{TreeDelta, check_tree_depth};
use crate::object_id::Format;
use git2::{Delta, ObjectType, Odb, OdbObject, Oid, Repository};
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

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
    compared_with(repo, before, after, None, stop)
}

/// The same for a question about many commits, which only shows its answer: see [`Folders::of_one_question`].
pub(crate) fn tree_deltas_from(
    repo: &Repository,
    folders: &Folders<'_>,
    before: Option<Oid>,
    after: Oid,
    stop: &dyn Fn() -> bool,
) -> Result<Vec<TreeDelta>, String> {
    let found = compared(repo, Some(folders), before, after, None, stop);
    found.or_else(|_| compared(repo, None, before, after, None, stop))
}

/// The same with the help of other threads when files changed in many folders. `with_handle` does the work it is given with
/// a handle of its own on the same repository (the reads of one handle come one after the other), or not at all when there
/// is none to be had.
pub(crate) fn tree_deltas_with_helpers(
    repo: &Repository,
    before: Option<Oid>,
    after: Oid,
    with_handle: WithHandle<'_>,
    stop: &dyn Fn() -> bool,
) -> Result<Vec<TreeDelta>, String> {
    // (asked only when they are wanted: on Linux the answer is read from files)
    let threads = || std::thread::available_parallelism().map_or(1, |count| count.get()).min(MOST_THREADS);
    let helpers = Helpers { with_handle, threads, alone: ALONE, worth: WORTH_HELP };
    compared_with(repo, before, after, Some(&helpers), stop)
}

fn compared_with(
    repo: &Repository,
    before: Option<Oid>,
    after: Oid,
    helpers: Option<&Helpers<'_>>,
    stop: &dyn Fn() -> bool,
) -> Result<Vec<TreeDelta>, String> {
    let odb = repo.odb().ok();
    let found = compared(repo, odb.as_ref().map(Folders::as_asked).as_ref(), before, after, helpers, stop);
    found.or_else(|_| compared(repo, None, before, after, None, stop))
}

/// Where the bytes of the folders come from.
pub(crate) struct Folders<'o> {
    odb: &'o Odb<'o>,
    /// None: each is read when it is asked for, and has to be what its name says.
    kept: Option<RefCell<Kept<'o>>>,
}

/// What one question has read so far.
struct Kept<'o> {
    folders: HashMap<Oid, Rc<OdbObject<'o>>>,
    size: usize,
    most: usize,
}

/// The bytes of folders that are kept for one question at most (one that is larger is kept alone).
const MOST_KEPT: usize = 64 << 20;
/// What a folder takes beside its bytes, about.
const BESIDE: usize = 200;

impl<'o> Folders<'o> {
    fn as_asked(odb: &'o Odb<'o>) -> Folders<'o> {
        Folders { odb, kept: None }
    }

    /// For a question about many commits. A folder is asked for by the commit that made it and by the one that changed it
    /// next, and libgit2 keeps none of more than 4 KB: here each is read once. It is taken as it is, as Git takes it, without
    /// the look whether its content is that of its name, which is most of the time a folder takes. So nothing may be written
    /// from the answer, and nobody else gets these folders: whoever writes reads them again, with that look.
    pub(crate) fn of_one_question(odb: &'o Odb<'o>) -> Folders<'o> {
        Folders::keeping(odb, MOST_KEPT)
    }

    fn keeping(odb: &'o Odb<'o>, most: usize) -> Folders<'o> {
        Folders { odb, kept: Some(RefCell::new(Kept { folders: HashMap::new(), size: 0, most })) }
    }

    fn read(&self, id: Oid) -> Result<Rc<OdbObject<'o>>, git2::Error> {
        let Some(kept) = &self.kept else { return self.odb.read(id).map(Rc::new) };
        let mut kept = kept.borrow_mut();
        if let Some(folder) = kept.folders.get(&id) {
            return Ok(Rc::clone(folder));
        }
        let folder = Rc::new(self.odb.read_unchecked(id)?);
        if folder.kind() == ObjectType::Tree {
            let size = folder.len() + BESIDE;
            // (the next commits ask for the folders of the last ones: few of those that go are read again)
            if kept.size + size > kept.most {
                kept.folders.clear();
                kept.size = 0;
            }
            kept.size += size;
            kept.folders.insert(id, Rc::clone(&folder));
        }
        Ok(folder)
    }
}

/// Two folders in the same place: where they are, the old tree, the new tree, how deep. One of them can be missing.
struct Pair {
    prefix: Vec<u8>,
    old: Option<Oid>,
    new: Option<Oid>,
    depth: usize,
}

/// (the caller knows why it stopped and says so in its own words)
const STOPPED: &str = "the read was stopped";

/// The comparison. `lines`: the pairs are compared line by line where that is possible, from these folders.
fn compared(
    repo: &Repository,
    lines: Option<&Folders<'_>>,
    before: Option<Oid>,
    after: Oid,
    helpers: Option<&Helpers<'_>>,
    stop: &dyn Fn() -> bool,
) -> Result<Vec<TreeDelta>, String> {
    let mut found = Found::default();
    if before != Some(after) {
        found.pending.push(Pair { prefix: Vec::new(), old: before, new: Some(after), depth: 0 });
    }
    let (begun, mut done) = (Instant::now(), 0);
    while let Some(pair) = found.pending.pop() {
        if stop() {
            return Err(STOPPED.to_string());
        }
        found.compare(repo, lines, &pair)?;
        done += 1;
        if let Some(helpers) = helpers
            && helpers.are_worth_it(begun.elapsed(), done, found.pending.len())
        {
            found = helpers.share(found, repo, stop)?;
        }
    }
    found.files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(found.files)
}

/// What is known so far: the pairs of folders still to compare, and the changed files.
#[derive(Default)]
struct Found {
    pending: Vec<Pair>,
    files: Vec<TreeDelta>,
}

impl Found {
    fn compare(&mut self, repo: &Repository, lines: Option<&Folders<'_>>, pair: &Pair) -> Result<(), String> {
        check_tree_depth(pair.depth).map_err(|error| format!("fatal: {error}"))?;
        let is_done = match lines {
            Some(folders) => self.by_line(folders, pair).map_err(|error| error.message().to_string())?,
            None => false,
        };
        if is_done { Ok(()) } else { self.by_name(repo, pair) }
    }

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
    fn by_line(&mut self, folders: &Folders<'_>, pair: &Pair) -> Result<bool, git2::Error> {
        let read = |id: Option<Oid>| id.map(|id| folders.read(id)).transpose();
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

    fn side_by_side<'t>(&mut self, pair: &Pair, mut olds: Lines<'t>, mut news: Lines<'t>) -> Option<()> {
        let (mut old, mut new) = Lines::next_that_differ(&mut olds, &mut news)?;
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
            match order {
                Ordering::Equal => (old, new) = Lines::next_that_differ(&mut olds, &mut news)?,
                Ordering::Less => old = olds.next()?,
                Ordering::Greater => new = news.next()?,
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

/// Does the work with a handle of its own on the repository, or not at all.
pub(crate) type WithHandle<'h> = &'h (dyn Fn(&mut dyn FnMut(&Repository)) + Sync);

/// With the calling one. All handles read the same pack, and some of its locks are for all of them.
const MOST_THREADS: usize = 4;
/// The calling thread compares alone for so long: most commits are done by then.
const ALONE: Duration = Duration::from_millis(2);
/// The others come when the folders that wait would take the calling thread so long, at its pace so far. (That is less than
/// what is left: nobody knows yet how many are below them.) Trees that the handle still has in memory are compared so fast
/// that opening another handle would take longer.
const WORTH_HELP: Duration = Duration::from_micros(500);
/// A thread takes at most so many folders at once.
const TAKEN_AT_ONCE: usize = 8;
/// While other threads work and there is nothing to take, `stop` is asked so often.
const ASKED_AGAIN: Duration = Duration::from_millis(20);

/// Threads that help the calling one.
struct Helpers<'h> {
    with_handle: WithHandle<'h>,
    /// how many, with the calling one
    threads: fn() -> usize,
    /// `ALONE` and `WORTH_HELP`
    alone: Duration,
    worth: Duration,
}

/// What the threads share.
struct Shared {
    state: Mutex<State>,
    /// Folders came, or the last thread is done.
    changed: Condvar,
    /// There was an error, or the caller wants no more.
    is_over: AtomicBool,
}

struct State {
    found: Found,
    /// The threads that compare now: more folders can come from each.
    busy: usize,
    error: Option<String>,
}

impl Helpers<'_> {
    /// Whether other threads should come, when `done` folders took so long and so many wait.
    fn are_worth_it(&self, took: Duration, done: u32, waiting: usize) -> bool {
        let left = (took / done.max(1)).saturating_mul(waiting as u32);
        waiting > 0 && took >= self.alone && left >= self.worth
    }

    /// Compares the pairs that wait, and all below them. No thread is left when this returns.
    fn share(&self, found: Found, repo: &Repository, stop: &dyn Fn() -> bool) -> Result<Found, String> {
        let threads = (self.threads)();
        let shared = Shared {
            state: Mutex::new(State { found, busy: 0, error: None }),
            changed: Condvar::new(),
            is_over: AtomicBool::new(false),
        };
        std::thread::scope(|scope| {
            for _ in 1..threads {
                let help = || {
                    // (all can be done before a thread begins)
                    if !shared.lock().found.pending.is_empty() {
                        let work = || (self.with_handle)(&mut |repo| shared.work(repo, threads, None));
                        // (the others do what this one does not)
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
                    }
                };
                // (a thread that can't be had is not needed)
                let _ = std::thread::Builder::new().name("changed folders".into()).spawn_scoped(scope, help);
            }
            shared.work(repo, threads, Some(stop));
        });
        let state = shared.state.into_inner().unwrap_or_else(PoisonError::into_inner);
        state.error.map_or(Ok(state.found), Err)
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes pairs until none is left and no thread is busy. Only the calling thread can ask `stop`; it tells the others.
    fn work(&self, repo: &Repository, threads: usize, stop: Option<&dyn Fn() -> bool>) {
        let odb = repo.odb().ok();
        let folders = odb.as_ref().map(Folders::as_asked);
        let is_stopped = || stop.is_some_and(|stop| stop());
        let mut own = Found::default();
        let mut state = self.lock();
        while !self.is_over.load(Relaxed) {
            let waiting = state.found.pending.len();
            if waiting == 0 {
                if state.busy == 0 {
                    break;
                }
                let waited = self.changed.wait_timeout(state, ASKED_AGAIN).unwrap_or_else(PoisonError::into_inner);
                state = waited.0;
                if is_stopped() {
                    self.end(&mut state, STOPPED.to_string());
                }
                continue;
            }
            let taken = state.found.pending.split_off(waiting - (waiting / (2 * threads)).clamp(1, TAKEN_AT_ONCE));
            state.busy += 1;
            drop(state);
            // A panic must not leave `busy` raised: the other threads would wait for ever. (All is compared again then.)
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                for pair in &taken {
                    if is_stopped() {
                        return Err(STOPPED.to_string());
                    }
                    if self.is_over.load(Relaxed) {
                        break;
                    }
                    own.compare(repo, folders.as_ref(), pair)?;
                }
                Ok(())
            }));
            state = self.lock();
            state.busy -= 1;
            state.found.pending.append(&mut own.pending);
            match outcome {
                Ok(Ok(())) => {}
                Ok(Err(error)) => self.end(&mut state, error),
                Err(_) => self.end(&mut state, "a folder could not be compared (an internal error)".to_string()),
            }
            self.changed.notify_all();
        }
        state.found.files.append(&mut own.files);
    }

    fn end(&self, state: &mut State, error: String) {
        state.error.get_or_insert(error);
        self.is_over.store(true, Relaxed);
        self.changed.notify_all();
    }
}

/// No object: the lines of an empty tree.
fn data<'o>(object: &'o Option<Rc<OdbObject<'_>>>) -> &'o [u8] {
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

    /// The next lines of both, without those that both have: nearly all are, so one of the two is taken apart and the bytes of
    /// the other are compared with it. To be called where both are behind lines of one name, or at their beginning: a line that
    /// is in its place on the one side is so on the other then.
    fn next_that_differ(olds: &mut Lines<'t>, news: &mut Lines<'t>) -> Option<(Option<Line<'t>>, Option<Line<'t>>)> {
        loop {
            let old = olds.next()?;
            match old.as_ref().and_then(|line| news.rest.strip_prefix(line.whole)) {
                Some(rest) => (news.rest, news.last) = (rest, olds.last),
                None => return Some((old, news.next()?)),
            }
        }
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
    use std::sync::atomic::AtomicUsize;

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

    /// Threads that come as soon as a folder waits.
    fn at_once(with_handle: WithHandle<'_>, threads: fn() -> usize) -> Helpers<'_> {
        Helpers { with_handle, threads, alone: Duration::ZERO, worth: Duration::ZERO }
    }

    fn with_handle(folder: &std::path::Path) -> impl Fn(&mut dyn FnMut(&Repository)) + Sync {
        let folder = folder.to_path_buf();
        move |work| work(&Repository::open(&folder).unwrap())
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
            let with_handle = with_handle(&folder);
            let helpers = at_once(&with_handle, || 3);
            // (room for some of the folders of a few rounds)
            let (folders, as_asked) = (Folders::keeping(&odb, 9_000), Folders::as_asked(&odb));
            let mut forgotten = 0;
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
                if below.len() < 6 && compared(&repo, None, None, one, None, &|| false).is_ok() {
                    below.push(one);
                }
                let answer = |way: Result<Vec<TreeDelta>, String>| {
                    way.map(|all| all.into_iter().map(|d| (d.status, d.path, d.old, d.new)).collect::<Vec<_>>())
                };
                for before in [Some(other), None] {
                    let by_name = answer(compared(&repo, None, before, one, None, &|| false));
                    assert_eq!(answer(tree_deltas(&repo, before, one, &|| false)), by_name, "round {round}");
                    let size = || folders.kept.as_ref().unwrap().borrow().size;
                    let size_before = size();
                    let of_many = tree_deltas_from(&repo, &folders, before, one, &|| false);
                    assert_eq!(answer(of_many), by_name, "round {round}");
                    assert!(size() <= 9_000, "round {round}");
                    forgotten += usize::from(size() < size_before);
                    // (threads for each folder that waits: the answer is the same, and the error, too)
                    let with_helpers = compared_with(&repo, before, one, Some(&helpers), &|| false);
                    assert_eq!(answer(with_helpers), by_name, "round {round}");
                    let mut found = Found { pending: Vec::new(), files: Vec::new() };
                    let pair = Pair { prefix: b"x".to_vec(), old: before, new: Some(one), depth: 0 };
                    let is_by_line = found.by_line(&as_asked, &pair).unwrap();
                    assert!(is_by_line || (found.pending.is_empty() && found.files.is_empty()), "round {round}");
                    ways[if by_name.is_err() { 2 } else { usize::from(!is_by_line) }] += 1;
                }
            }
            assert!(ways.iter().all(|times| *times > 200), "each of them happened: {ways:?}");
            assert!(forgotten > 20, "there was no room for all: {forgotten}");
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
            assert_eq!(
                found.by_line(&Folders::as_asked(&odb), &pair).unwrap(),
                is_by_line,
                "{}",
                String::from_utf8_lossy(&old)
            );
        }
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// A folder is read once for one question, a small one and one that libgit2 keeps nowhere. It is taken as it is, and nobody
    /// else gets it: who reads it with the look at its content is told what is wrong.
    #[test]
    fn what_was_read_for_one_question_is_for_nobody_else() {
        for count in [1, 300] {
            let folder = std::env::temp_dir().join(format!("sgd-tree-question-{}-{count}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            let repo = Repository::init_bare(&folder).unwrap();
            let odb = repo.odb().unwrap();
            let tree = |text: &[u8]| {
                let blob = odb.write(ObjectType::Blob, text).unwrap();
                let names: Vec<String> = (0..count).map(|number| format!("file{number:04}")).collect();
                let line = |name: &String| [format!("100644 {name}\0").as_bytes(), blob.as_bytes()].concat();
                (odb.write(ObjectType::Tree, &names.iter().flat_map(line).collect::<Vec<u8>>()).unwrap(), blob)
            };
            let ((old, _), (new, _), (other, blob)) = (tree(b"old"), tree(b"new"), tree(b"other"));
            let file = |id: Oid| folder.join("objects").join(&id.to_string()[..2]).join(&id.to_string()[2..]);
            std::fs::remove_file(file(new)).unwrap();
            std::fs::rename(file(other), file(new)).unwrap();

            let repo = Repository::open_bare(&folder).unwrap();
            let odb = repo.odb().unwrap();
            let folders = Folders::of_one_question(&odb);
            let found = |folders: &Folders<'_>| {
                let found = tree_deltas_from(&repo, folders, Some(old), new, &|| false)?;
                assert!(found.len() == count && found.iter().all(|file| file.new == Some((blob, 0o100644))));
                Ok::<_, String>(())
            };
            found(&folders).unwrap();
            assert!(odb.read(new).is_err() && repo.find_tree(new).is_err(), "{count}");
            assert!(tree_deltas(&repo, Some(old), new, &|| false).is_err(), "{count}");
            std::fs::remove_file(file(new)).unwrap();
            found(&folders).unwrap();
            assert!(found(&Folders::of_one_question(&odb)).unwrap_err().contains(&new.to_string()), "{count}");
            let _ = std::fs::remove_dir_all(&folder);
        }
    }

    /// Two trees of `folders` folders with ten folders each, in which each file differs; and the number of the files.
    fn many_folders(repo: &Repository, folders: usize) -> (Oid, Oid, usize) {
        let odb = repo.odb().unwrap();
        let tree = |mark: &str| {
            let outer: Vec<Oid> = (0..folders)
                .map(|number| {
                    let inner: Vec<Oid> = (0..10)
                        .map(|below| {
                            let blob =
                                odb.write(ObjectType::Blob, format!("{mark} {number} {below}").as_bytes()).unwrap();
                            odb.write(ObjectType::Tree, &bytes(&vec![("100644", b"file", blob)])).unwrap()
                        })
                        .collect();
                    folder_of(&odb, &inner)
                })
                .collect();
            folder_of(&odb, &outer)
        };
        (tree("old"), tree("new"), folders * 10)
    }

    fn folder_of(odb: &Odb<'_>, folders: &[Oid]) -> Oid {
        let line = |(number, id): (usize, &Oid)| [format!("40000 d{number:04}\0").as_bytes(), id.as_bytes()].concat();
        odb.write(ObjectType::Tree, &folders.iter().enumerate().flat_map(line).collect::<Vec<u8>>()).unwrap()
    }

    /// Other threads come when it is worth it; each gives its handle back before the answer is there.
    #[test]
    fn helpers_come_when_it_is_worth_it() {
        let folder = std::env::temp_dir().join(format!("sgd-tree-helpers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let repo = Repository::init_bare(&folder).unwrap();
        let (taken, held) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let own = with_handle(&folder);
        let with_handle = |work: &mut dyn FnMut(&Repository)| {
            taken.fetch_add(1, Relaxed);
            held.fetch_add(1, Relaxed);
            own(work);
            held.fetch_sub(1, Relaxed);
        };
        let (old, new, files) = many_folders(&repo, 300);
        let one = tree_deltas(&repo, Some(old), new, &|| false).unwrap();
        assert_eq!(one.len(), files);
        let paths = |all: &[TreeDelta]| all.iter().map(|delta| delta.path.clone()).collect::<Vec<_>>();
        let long = Duration::from_secs(3_600);
        for (threads, alone, worth, most) in [
            ((|| 4) as fn() -> usize, Duration::ZERO, Duration::ZERO, 3),
            (|| 2, Duration::ZERO, Duration::ZERO, 1),
            (|| 1, Duration::ZERO, Duration::ZERO, 0),
            (|| 4, long, Duration::ZERO, 0),
            (|| 4, Duration::ZERO, long, 0),
        ] {
            taken.store(0, Relaxed);
            let helpers = Helpers { with_handle: &with_handle, threads, alone, worth };
            for turn in 1..=20 {
                // (the caller is asked before each pair: from the second on it waits until another thread is there)
                let (before, asked, begun) = (taken.load(Relaxed), std::cell::Cell::new(0), Instant::now());
                let stop = || {
                    asked.set(asked.get() + 1);
                    while most > 0 && asked.get() > 1 && taken.load(Relaxed) == before {
                        assert!(begun.elapsed() < Duration::from_secs(60), "nobody came");
                        std::thread::yield_now();
                    }
                    false
                };
                let found = compared_with(&repo, Some(old), new, Some(&helpers), &stop).unwrap();
                assert_eq!(held.load(Relaxed), 0, "at most {most}");
                assert!(paths(&found) == paths(&one), "at most {most}");
                // (one that begins when all is done takes no handle)
                let taken = taken.load(Relaxed);
                assert!(taken <= turn * most, "at most {most}: {taken}");
            }
        }
        // no handle to be had, for one of the threads or for all
        for some in [true, false] {
            let turn = AtomicUsize::new(0);
            let seldom = |work: &mut dyn FnMut(&Repository)| {
                if some && turn.fetch_add(1, Relaxed).is_multiple_of(2) {
                    with_handle(work);
                }
            };
            let helpers = at_once(&seldom, || 4);
            let found = compared_with(&repo, Some(old), new, Some(&helpers), &|| false).unwrap();
            assert!(paths(&found) == paths(&one), "{some}");
        }
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// A cancel is heard at once at any place, a folder that is not there is named as by one thread, and after a panic
    /// nobody waits for ever.
    #[test]
    fn helpers_end_with_the_caller() {
        let folder = std::env::temp_dir().join(format!("sgd-tree-ends-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let repo = Repository::init_bare(&folder).unwrap();
        let (old, new, files) = many_folders(&repo, 300);
        let own = with_handle(&folder);
        let held = AtomicUsize::new(0);
        let counted = |work: &mut dyn FnMut(&Repository)| {
            held.fetch_add(1, Relaxed);
            own(work);
            held.fetch_sub(1, Relaxed);
        };
        let helpers = at_once(&counted, || 4);
        for after in [0, 1, 2, 5, 30, 100, 400] {
            let asked = std::cell::Cell::new(0);
            let stop = || {
                asked.set(asked.get() + 1);
                asked.get() > after
            };
            let ended = compared_with(&repo, Some(old), new, Some(&helpers), &stop).map(|found| found.len());
            assert_eq!(held.load(Relaxed), 0, "after {after}");
            match ended {
                Err(error) => assert_eq!(error, STOPPED, "after {after}"),
                // (the caller asks for the folders it compares itself: where the helpers took most of them, it was done before)
                Ok(count) => assert!(after >= 100 && asked.get() <= after && count == files, "after {after}: {count}"),
            }
            // (and once more by the way that would name a fault)
            assert!(asked.get() <= after + 4, "asked {} times, stopped after {after}", asked.get());
        }
        // a folder is missing in the middle
        let odb = repo.odb().unwrap();
        let missing = Format::Sha1.hash(ObjectType::Tree, b"nowhere").unwrap();
        let mut outer: Vec<Oid> = repo.find_tree(new).unwrap().iter().map(|entry| entry.id()).collect();
        outer[170] = missing;
        let gap = folder_of(&odb, &outer);
        let error =
            compared_with(&repo, Some(old), gap, Some(&helpers), &|| false).map(|found| found.len()).unwrap_err();
        assert_eq!(error, tree_deltas(&repo, Some(old), gap, &|| false).map(|found| found.len()).unwrap_err());
        assert!(error.contains(&missing.to_string()), "{error}");
        // a panic while the others work, and one of a helper before it has a handle: nobody waits for ever
        let panics = std::panic::AssertUnwindSafe(|| {
            let asked = std::cell::Cell::new(0);
            let stop = || {
                asked.set(asked.get() + 1);
                assert!(asked.get() < 40, "a panic for the test");
                false
            };
            compared_with(&repo, Some(old), new, Some(&helpers), &stop).map(|found| found.len())
        });
        assert!(std::panic::catch_unwind(panics).is_err());
        assert_eq!(held.load(Relaxed), 0);
        let helpers = at_once(&|_| panic!("a panic for the test"), || 4);
        assert_eq!(compared_with(&repo, Some(old), new, Some(&helpers), &|| false).unwrap().len(), files);
        let _ = std::fs::remove_dir_all(&folder);
    }
}
