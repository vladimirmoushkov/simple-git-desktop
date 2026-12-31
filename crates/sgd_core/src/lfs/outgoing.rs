//! The Git LFS files of the commits a push sends.
//!
//! Git sends the pointers; the content goes to the server only through a `pre-push` hook that calls git-lfs. Where there is
//! none (a clone has none until git-lfs's filter runs in it), a push publishes pointers to content that nobody else may
//! be able to get. So the push looks itself, and uploads them first ([`super::upload`]).
//!
//! What counts is what git-lfs's hook looks at: every blob of the new commits that is a pointer, whatever the attributes
//! say, also one that a later commit of the same push removes. New are the commits that no remote-tracking branch of the
//! remote has and that the remote's own old value does not have. A pointer that is anywhere in that older history was
//! published before and does not count.

use super::locks;
use super::pointer::{self, Pointer};
use crate::Cancel;
use crate::native::check_tree_depth;
use crate::native_write::worktree_writer::parallel_chunked;
use anyhow::Result;
use git2::{ErrorCode, ObjectType, OdbLookupFlags, Oid, PushObjects, Repository};
use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};

/// A pointer among the new objects, with the first path it was found at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Outgoing {
    pub path: String,
    pub blob: Oid,
    pub pointer: Pointer,
}

fn failed(error: git2::Error) -> anyhow::Error {
    crate::errors::git_error(
        format!("error: the files of the commits to push could not be read ({}); nothing was pushed", error.message()),
        1,
    )
}

/// The pointers among the objects that are new to `remote`. `updates` are the old and the new value of each reference
/// pushed (zero: none). With `sees_paths` the answer has the paths of all files too that the commits add or change. (The quick
/// list of commits may have some that the remote has, so these can be too many; of two equal folders in one commit it is one.)
pub(crate) fn pointers(
    repo: &Repository,
    remote: &str,
    updates: &[(Oid, Oid)],
    sees_paths: bool,
    cancel: &Cancel,
) -> Result<(Vec<Outgoing>, BTreeSet<String>)> {
    let mut found: Vec<Outgoing> = Vec::new();
    let mut changed = BTreeSet::new();
    let known = known_tips(repo, remote).map_err(failed)?;
    let mut tips = Vec::new();
    for (_, new) in updates.iter().filter(|(old, new)| !new.is_zero() && old != new) {
        let object = repo.find_object(*new, None).map_err(failed)?;
        if let Ok(commit) = object.peel_to_commit() {
            tips.push(commit.id());
        } else if let Ok(tree) = object.peel_to_tree() {
            // (a tag of a tree: no history to compare with)
            let mut search = Search::new(repo, cancel);
            search.tree(tree.id(), &[])?;
            found.append(&mut search.found);
        }
    }
    let new = match near(repo, &known, updates, &tips, cancel)? {
        Some(commits) => commits,
        None => all_new(repo, &known, updates, &tips, cancel)?,
    };
    // Each commit is a job of its own and its answer does not depend on the others, so that the message is the same whichever
    // thread is quicker. (The calling thread begins alone; the others come only where there is enough to do.)
    let (stop, folder) = (AtomicBool::new(false), repo.path());
    let answers = parallel_chunked(
        &new,
        &stop,
        || Repository::open(folder),
        |own, id| {
            let answer = match own {
                Ok(own) => of_commit(own, *id, sees_paths, cancel),
                Err(error) => Err(failed(git2::Error::from_str(error.message()))),
            };
            if answer.is_err() {
                stop.store(true, Ordering::Relaxed);
            }
            answer
        },
        &|| {},
        JOBS_AT_ONCE,
    );
    let mut is_whole = true;
    for answer in answers {
        match answer {
            Some(files) => {
                let (mut files, paths) = files?;
                found.append(&mut files);
                changed.extend(paths);
            }
            None => is_whole = false,
        }
    }
    cancel.check()?;
    if !is_whole {
        // (only an error stops the others, and that was returned above)
        return Err(failed(git2::Error::from_str("not every commit was looked at")));
    }
    let mut blobs = HashSet::new();
    found.retain(|file| blobs.insert(file.blob));
    if found.is_empty() {
        return Ok((found, changed));
    }
    // A pointer that only moved to another path, or came back, is in the history the remote has.
    let wanted = found.iter().map(|file| file.blob).collect();
    let mut published = Known { repo, cancel, trees: HashSet::new(), wanted };
    published.history(&known, updates)?;
    found.retain(|file| published.wanted.contains(&file.blob));
    Ok((found, changed))
}

/// Whether the list of the objects that go out says by itself that [`pointers`] finds none. False: that has to look.
///
/// The list has the size of each object, so only the smallest files are read. It leaves out what the references lead to that the
/// remote has just named, and [`pointers`] what the remote had as far as this repository heard of it. So the list has all that
/// counts only when each of those references is where a tracking branch is, or leads to nothing that is here. An empty remote names
/// none.
pub(crate) fn none_listed(
    repo: &Repository,
    remote: &str,
    updates: &[(Oid, Oid)],
    objects: &PushObjects<'_>,
    cancel: &Cancel,
) -> Result<bool> {
    let named = objects.remote_ids();
    // (each may have to be looked for here: that is worth it only beside more objects)
    if named.len() > objects.len() {
        return Ok(false);
    }
    // (of a tag that leads to a tree, only the folder itself is listed)
    let commit_of =
        |id: Oid| repo.find_object(id, None).and_then(|object| object.peel_to_commit()).map(|commit| commit.id());
    if updates.iter().any(|(old, new)| !new.is_zero() && old != new && commit_of(*new).is_err()) {
        return Ok(false);
    }
    let known: HashSet<Oid> =
        known_tips(repo, remote).map_err(failed)?.into_iter().chain(updates.iter().map(|(old, _)| *old)).collect();
    let odb = repo.odb().map_err(failed)?;
    let is_here = |id: Oid| odb.exists_ext(id, OdbLookupFlags::NO_REFRESH);
    for id in named.filter(|id| !id.is_zero() && !known.contains(id)) {
        cancel.check()?;
        if is_here(id) && !commit_of(id).is_ok_and(|commit| known.contains(&commit)) {
            return Ok(false);
        }
    }
    let mut small = Vec::new();
    let is_told = objects.foreach(|id, kind, size| {
        if kind == Some(ObjectType::Blob) && (pointer::SHORTEST..pointer::LIMIT).contains(&size) {
            small.push(id);
        }
        kind.is_some()
    });
    if !is_told {
        return Ok(false);
    }
    let (stop, folder) = (AtomicBool::new(false), repo.path());
    // (a file that can't be read is no answer)
    let is_none = |own: &Result<Repository, git2::Error>, id: Oid| {
        !cancel.is_cancelled()
            && own
                .as_ref()
                .is_ok_and(|own| own.find_blob(id).is_ok_and(|blob| pointer::decode(blob.content()).is_none()))
    };
    let answers = parallel_chunked(
        &small,
        &stop,
        || Repository::open(folder),
        |own, id| {
            let answer = is_none(own, *id);
            if !answer {
                stop.store(true, Ordering::Relaxed);
            }
            answer
        },
        &|| {},
        JOBS_AT_ONCE,
    );
    cancel.check()?;
    Ok(answers.into_iter().all(|answer| answer == Some(true)))
}

/// Exactly the commits that the remote does not have, as far as it is known here.
fn all_new(
    repo: &Repository,
    known: &[Oid],
    updates: &[(Oid, Oid)],
    tips: &[Oid],
    cancel: &Cancel,
) -> Result<Vec<Oid>> {
    let mut walk = repo.revwalk().map_err(failed)?;
    for tip in tips {
        walk.push(*tip).map_err(failed)?;
    }
    // (one that leads to nothing that is here, or to a tree, leaves out nothing)
    for tip in known.iter().filter(|tip| repo.find_object(**tip, None).is_ok()) {
        let _ = walk.hide(*tip);
    }
    // (the remote's old value may be a commit this repository does not have)
    for (old, _) in updates.iter().filter(|(old, _)| !old.is_zero()) {
        if repo.find_commit(*old).is_ok() {
            walk.hide(*old).map_err(failed)?;
        }
    }
    let mut commits = Vec::new();
    for id in walk {
        cancel.check()?;
        commits.push(id.map_err(failed)?);
    }
    Ok(commits)
}

/// The newest commits of the push.
fn new_tips(repo: &Repository, updates: &[(Oid, Oid)]) -> Vec<Oid> {
    let moved = updates.iter().filter(|(old, new)| !new.is_zero() && old != new);
    let tip = |new: Oid| repo.find_object(new, None).ok()?.peel_to_commit().ok().map(|commit| commit.id());
    moved.filter_map(|(_, new)| tip(*new)).collect()
}

/// The paths that the commits of the push can change. (The quick list may have commits that the remote has: these can be too
/// many.)
pub(crate) fn may_change(
    repo: &Repository,
    remote: &str,
    updates: &[(Oid, Oid)],
    cancel: &Cancel,
) -> Result<HashSet<String>> {
    let known = known_tips(repo, remote).map_err(failed)?;
    let tips = new_tips(repo, updates);
    let commits = match near(repo, &known, updates, &tips, cancel)? {
        Some(commits) => commits,
        None => all_new(repo, &known, updates, &tips, cancel)?,
    };
    let changed = locks::changed_by(repo, &commits, None, cancel).map_err(failed)?;
    cancel.check()?;
    Ok(changed)
}

/// Which of the `locked` files the commits of the push add or change, in the order of their paths.
pub(crate) fn changes_to(
    repo: &Repository,
    remote: &str,
    updates: &[(Oid, Oid)],
    locked: &BTreeMap<String, String>,
    cancel: &Cancel,
) -> Result<Vec<String>> {
    let known = known_tips(repo, remote).map_err(failed)?;
    let commits = all_new(repo, &known, updates, &new_tips(repo, updates), cancel)?;
    let changed = locks::changed_by(repo, &commits, Some(locked), cancel).map_err(failed)?;
    cancel.check()?;
    let mut changed: Vec<String> = changed.into_iter().collect();
    changed.sort();
    Ok(changed)
}

/// What the branches of `remote` were when they were last seen. `up/stream` can be a remote beside `up` (`git remote add` refuses
/// the second of them, a configuration that has both works): its branches are not `up`'s, though their names begin alike.
/// git-lfs tells them apart too.
fn known_tips(repo: &Repository, remote: &str) -> Result<Vec<Oid>, git2::Error> {
    let own = format!("{remote}/");
    let remotes = repo.remotes()?;
    let others: Vec<String> = remotes
        .iter()
        .flatten()
        .filter(|other| other.starts_with(&own))
        .map(|other| format!("refs/remotes/{other}/"))
        .collect();
    let known = crate::ref_store::as_far_as_readable(repo, &format!("refs/remotes/{own}"))?;
    // (a symbolic one names a branch that is among them, or is passed over: at worst too much is looked at)
    let is_own = |name: &[u8]| !others.iter().any(|other| name.starts_with(other.as_bytes()));
    Ok(known.into_iter().filter(|(name, _)| is_own(name)).filter_map(|(_, id)| id).collect())
}

/// The pointers that a commit has and none of its parents has at the same path.
fn of_commit(repo: &Repository, id: Oid, sees_paths: bool, cancel: &Cancel) -> Result<(Vec<Outgoing>, Vec<String>)> {
    cancel.check()?;
    let commit = repo.find_commit(id).map_err(failed)?;
    // (the parent of a shallow clone's last commit is not there: all its files count then)
    let mut trees = Vec::new();
    for parent in commit.parent_ids() {
        match repo.find_commit(parent) {
            Ok(parent) => trees.push(parent.tree_id()),
            Err(error) if error.code() == ErrorCode::NotFound => {}
            Err(error) => return Err(failed(error)),
        }
    }
    let mut search = Search::new(repo, cancel);
    search.sees_paths = sees_paths;
    search.tree(commit.tree_id(), &trees)?;
    Ok((search.found, search.changed))
}

/// A thread takes so many commits at a time.
const JOBS_AT_ONCE: usize = 16;

/// So many commits are looked at before the walk that knows everything the remote has.
const NEAR: usize = 256;

/// So many commits of the remote's history are read when the way back came to a beginning.
const FAR: usize = 2048;

/// The commits from `tips` back to those that a tracking branch or an old value of the remote names, when that is not far.
/// None: it is, or something could not be read.
///
/// The walk that leaves out all that the remote has reads the history of every tracking branch first, for one new commit too.
/// This one can say too many, where a way leads past those names into the remote's history; never too few. A pointer in a
/// commit too many is in that history, and is taken off with the others of it.
fn near(
    repo: &Repository,
    known: &[Oid],
    updates: &[(Oid, Oid)],
    tips: &[Oid],
    cancel: &Cancel,
) -> Result<Option<Vec<Oid>>> {
    near_within(repo, known, updates, tips, (NEAR, FAR), cancel)
}

fn near_within(
    repo: &Repository,
    known: &[Oid],
    updates: &[(Oid, Oid)],
    tips: &[Oid],
    (most, far): (usize, usize),
    cancel: &Cancel,
) -> Result<Option<Vec<Oid>>> {
    if tips.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let named: Vec<Oid> = updates.iter().map(|(old, _)| *old).chain(known.iter().copied()).collect();
    let ends: HashSet<Oid> = named.iter().copied().collect();
    let mut commits = Vec::new();
    let mut seen: HashSet<Oid> = HashSet::new();
    let mut next: VecDeque<Oid> = tips.iter().copied().collect();
    let mut is_at_a_beginning = false;
    while let Some(id) = next.pop_front() {
        if ends.contains(&id) || !seen.insert(id) {
            continue;
        }
        cancel.check()?;
        if commits.len() == most {
            return Ok(None);
        }
        let Ok(commit) = repo.find_commit(id) else { return Ok(None) };
        is_at_a_beginning |= commit.parent_count() == 0;
        next.extend(commit.parent_ids());
        commits.push(id);
    }
    // Of a commit without parents (the first one of a history, the last one of a shallow repository) every file is looked at,
    // which may be all files of the repository, and the remote often has it. Such a history is mostly short, so that it is
    // read. In a long one the branch may as well have a beginning of its own: what was not met is looked at.
    if is_at_a_beginning {
        let had = history(repo, &named, far, cancel)?;
        commits.retain(|id| !had.contains(id));
    }
    Ok(Some(commits))
}

/// Commits that `tips` lead to, `most` of them at the most. One that is not here, or is none, leads to nothing.
fn history(repo: &Repository, tips: &[Oid], most: usize, cancel: &Cancel) -> Result<HashSet<Oid>> {
    let mut found = HashSet::new();
    let mut next: VecDeque<Oid> = tips.iter().copied().collect();
    while let Some(id) = next.pop_front() {
        cancel.check()?;
        if found.len() == most {
            break;
        }
        if !found.contains(&id)
            && let Ok(commit) = repo.find_commit(id)
        {
            next.extend(commit.parent_ids());
            found.insert(id);
        }
    }
    Ok(found)
}

const TREE: i32 = 0o040000;

fn is_file(mode: i32) -> bool {
    mode & 0o170000 == 0o100000
}

struct Search<'a> {
    repo: &'a Repository,
    cancel: &'a Cancel,
    trees: HashSet<Oid>,
    blobs: HashSet<Oid>,
    found: Vec<Outgoing>,
    sees_paths: bool,
    changed: Vec<String>,
}

/// A folder that is being looked at.
struct Open<'a> {
    tree: git2::Tree<'a>,
    /// The same folder in the parents.
    before: Vec<git2::Tree<'a>>,
    /// The entry to look at.
    next: usize,
    /// How many bytes of the path name it.
    length: usize,
}

impl<'a> Search<'a> {
    fn new(repo: &'a Repository, cancel: &'a Cancel) -> Search<'a> {
        Search {
            repo,
            cancel,
            trees: HashSet::new(),
            blobs: HashSet::new(),
            found: Vec::new(),
            sees_paths: false,
            changed: Vec::new(),
        }
    }

    /// Looks at what `id` has and none of `parents` has at the same path. (The folders are a list and no function that calls
    /// itself: the work is done by threads with a small stack.)
    fn tree(&mut self, id: Oid, parents: &[Oid]) -> Result<()> {
        let mut path = Vec::new();
        let mut open: Vec<Open<'a>> = self.open(id, parents, 0, 0)?.into_iter().collect();
        while let Some(folder) = open.last_mut() {
            let length = folder.length;
            let Some(entry) = folder.tree.get(folder.next) else {
                open.pop();
                continue;
            };
            folder.next += 1;
            path.truncate(length);
            let same_name = || folder.before.iter().filter_map(|tree| tree.get_name_bytes(entry.name_bytes()));
            if entry.filemode() == TREE {
                let folders: Vec<Oid> = same_name().filter(|old| old.filemode() == TREE).map(|old| old.id()).collect();
                path.extend_from_slice(entry.name_bytes());
                path.push(b'/');
                let id = entry.id();
                drop(entry);
                let inner = self.open(id, &folders, path.len(), open.len())?;
                open.extend(inner);
            } else if is_file(entry.filemode()) && !same_name().any(|old| old.id() == entry.id()) {
                let path = || [path.as_slice(), entry.name_bytes()].concat();
                // (the name of a lock is text)
                if self.sees_paths {
                    self.changed.extend(String::from_utf8(path()).ok());
                }
                if self.blobs.insert(entry.id())
                    && let Some(pointer) = self.pointer(entry.id())?
                {
                    let path = String::from_utf8_lossy(&path()).into_owned();
                    self.found.push(Outgoing { path, blob: entry.id(), pointer });
                }
            }
        }
        Ok(())
    }

    /// The folder and the same one in the parents. None: it was looked at, is as in a parent, or is not there.
    fn open(&mut self, id: Oid, parents: &[Oid], length: usize, depth: usize) -> Result<Option<Open<'a>>> {
        if parents.contains(&id) || !self.trees.insert(id) {
            return Ok(None);
        }
        self.cancel.check()?;
        check_tree_depth(depth).map_err(|why| failed(git2::Error::from_str(&why)))?;
        let Some(tree) = self.read(id)? else { return Ok(None) };
        let mut before = Vec::with_capacity(parents.len());
        for parent in parents {
            before.extend(self.read(*parent)?);
        }
        Ok(Some(Open { tree, before, next: 0, length }))
    }

    fn read(&self, id: Oid) -> Result<Option<git2::Tree<'a>>> {
        optional(self.repo.find_tree(id))
    }

    fn pointer(&self, id: Oid) -> Result<Option<Pointer>> {
        // (the size alone settles it for nearly every file)
        let header = optional(self.repo.odb().and_then(|odb| odb.read_header(id)))?;
        if header
            .is_none_or(|(size, kind)| kind != ObjectType::Blob || !(pointer::SHORTEST..pointer::LIMIT).contains(&size))
        {
            return Ok(None);
        }
        Ok(optional(self.repo.find_blob(id))?.and_then(|blob| pointer::decode(blob.content())))
    }
}

/// An object that is not there cannot be sent either (a partial clone's server has it): the push itself decides about it.
fn optional<T>(read: Result<T, git2::Error>) -> Result<Option<T>> {
    match read {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.code() == ErrorCode::NotFound => Ok(None),
        Err(error) => Err(failed(error)),
    }
}

/// Takes the blobs found in what the remote has off `wanted`. What cannot be read (a partial or shallow history) counts
/// as not there: the push is refused then, never let through.
struct Known<'a> {
    repo: &'a Repository,
    cancel: &'a Cancel,
    trees: HashSet<Oid>,
    wanted: HashSet<Oid>,
}

impl Known<'_> {
    /// Looks through the commits of the remote-tracking branches and of the remote's old values, until all are found.
    fn history(&mut self, known: &[Oid], updates: &[(Oid, Oid)]) -> Result<()> {
        let Ok(mut walk) = self.repo.revwalk() else { return Ok(()) };
        for tip in known {
            let _ = walk.push(*tip);
        }
        for (old, _) in updates.iter().filter(|(old, _)| !old.is_zero()) {
            let _ = walk.push(*old);
        }
        for id in walk {
            self.cancel.check()?;
            let Ok(id) = id else { return Ok(()) };
            if let Ok(commit) = self.repo.find_commit(id) {
                self.tree(commit.tree_id())?;
            }
            if self.wanted.is_empty() {
                return Ok(());
            }
        }
        Ok(())
    }

    /// (In any order: all of it is known. One that is deeper than Git reads counts as not there, as above.)
    fn tree(&mut self, id: Oid) -> Result<()> {
        let mut open = vec![(id, 0)];
        while let Some((id, depth)) = open.pop() {
            if self.wanted.is_empty() {
                return Ok(());
            }
            if check_tree_depth(depth).is_err() || !self.trees.insert(id) {
                continue;
            }
            self.cancel.check()?;
            let Ok(tree) = self.repo.find_tree(id) else { continue };
            for entry in &tree {
                if entry.filemode() == TREE {
                    open.push((entry.id(), depth + 1));
                } else {
                    self.wanted.remove(&entry.id());
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index_tests::common::{Sandbox, run, run_input};
    use crate::native_write::worktree_writer::set_workers;

    /// What a commit is made of: its number, the ones it comes from, its time, and the files that it writes.
    type Made = (usize, Vec<usize>, i64, Vec<(String, String)>);

    /// Makes the commits with these numbers and gives their ids by number.
    fn import(folder: &std::path::Path, commits: &[Made]) -> std::collections::HashMap<usize, Oid> {
        let mut input = String::new();
        for (number, parents, time, files) in commits {
            input += &format!("reset refs/heads/c{number}\n");
            input +=
                &format!("commit refs/heads/c{number}\nmark :{number}\ncommitter T <t@example.invalid> {time} +0000\n");
            input += "data 1\nx\n";
            for (at, parent) in parents.iter().enumerate() {
                input += &format!("{} :{parent}\n", if at == 0 { "from" } else { "merge" });
            }
            for (path, content) in files {
                input += &format!("M 100644 inline {path}\ndata {}\n{content}\n", content.len());
            }
            input += "\n";
        }
        let marks = folder.join(".git").join("made");
        run_input(folder, &input, &["fast-import", "--quiet", &format!("--export-marks={}", marks.display())]);
        let line = |line: &str| {
            let (number, id) = line.split_once(' ')?;
            Some((number[1..].parse().unwrap(), Oid::from_str(id).unwrap()))
        };
        std::fs::read_to_string(marks).unwrap().lines().filter_map(line).collect()
    }

    fn pointer_text(digit: usize) -> String {
        format!("version https://git-lfs.github.com/spec/v1\noid sha256:{}\nsize 5000\n", digit.to_string().repeat(64))
    }

    /// How many folders are opened to look at `commits`, the folders of their parents left out.
    fn folders_opened(repo: &Repository, commits: &[Oid]) -> usize {
        let opened = |id: &Oid| {
            let commit = repo.find_commit(*id).unwrap();
            let parents: Vec<Oid> = commit.parents().map(|parent| parent.tree_id()).collect();
            let cancel = Cancel::new();
            let mut search = Search::new(repo, &cancel);
            search.tree(commit.tree_id(), &parents).unwrap();
            search.trees.len()
        };
        commits.iter().map(opened).sum()
    }

    /// A branch from the first commit, which has 40 folders, while the remote's branch has changed each of them since. Only what
    /// the branch adds is looked at, whether the remote's branch is known by its name here or as the old value.
    #[test]
    fn the_files_of_the_first_commit_are_not_looked_at_when_the_remote_has_it() {
        let sandbox = Sandbox::new("outgoing_first");
        let folder = sandbox.init("repo");
        let all = |what: &str| (0..40).map(|at| (format!("d{at}/f"), format!("{what} {at}\n"))).collect::<Vec<_>>();
        let one = |name: &str| vec![(name.to_string(), format!("{name}\n"))];
        let time = 1_700_000_000;
        let ids = import(
            &folder,
            &[
                (1, vec![], time, all("first")),
                (2, vec![1], time + 1, all("second")),
                (3, vec![1], time + 2, one("d1/side")),
                (4, vec![2, 3], time + 3, one("d1/side")),
                (5, vec![], time + 4, all("another beginning")),
            ],
        );
        let repo = Repository::open(&folder).unwrap();
        let zero = crate::object_id::Format::Sha1.zero();
        let look = |known: &[Oid], old: Oid, new: Oid| {
            let commits = near(&repo, known, &[(old, new)], &[new], &Cancel::new()).unwrap().unwrap();
            (folders_opened(&repo, &commits), commits.into_iter().collect::<HashSet<Oid>>())
        };
        // (the side and the merge each have two folders of their own: the uppermost one and d1)
        assert_eq!(look(&[], ids[&2], ids[&4]), (4, HashSet::from([ids[&3], ids[&4]])));
        assert_eq!(look(&[ids[&2]], zero, ids[&4]), (4, HashSet::from([ids[&3], ids[&4]])));
        assert_eq!(look(&[ids[&2]], zero, ids[&3]), (2, HashSet::from([ids[&3]])));
        // a remote that has nothing, or something else, gets all
        assert_eq!(look(&[], zero, ids[&3]), (43, HashSet::from([ids[&1], ids[&3]])));
        assert_eq!(look(&[ids[&5]], zero, ids[&3]), (43, HashSet::from([ids[&1], ids[&3]])));
        assert_eq!(look(&[ids[&2]], zero, ids[&5]), (41, HashSet::from([ids[&5]])));
    }

    /// A branch with a beginning of its own beside a long history, which is older or newer than it: so much of the history is
    /// read and no more, and the branch is looked at.
    #[test]
    fn a_branch_with_a_beginning_of_its_own_does_not_read_a_long_history() {
        let sandbox = Sandbox::new("outgoing_own_beginning");
        let folder = sandbox.init("repo");
        let time = 1_700_000_000;
        let length = 2 * FAR;
        let mut commits: Vec<Made> = (1..=length)
            .map(|at| (at, if at == 1 { vec![] } else { vec![at - 1] }, time + at as i64, vec![]))
            .collect();
        for (number, begun) in [(length + 1, time - 1000), (length + 3, time + 1_000_000)] {
            commits.push((number, vec![], begun, vec![("big.bin".into(), pointer_text(number % 10))]));
            commits.push((number + 1, vec![number], begun + 1, vec![("big.bin".into(), "none\n".into())]));
        }
        let ids = import(&folder, &commits);
        let repo = Repository::open(&folder).unwrap();
        let cancel = Cancel::new();
        let known = [ids[&length]];
        assert_eq!(history(&repo, &known, FAR, &cancel).unwrap().len(), FAR);
        let zero = crate::object_id::Format::Sha1.zero();
        for first in [length + 1, length + 3] {
            let new = ids[&(first + 1)];
            let commits = near(&repo, &known, &[(zero, new)], &[new], &cancel).unwrap().unwrap();
            assert_eq!(commits, [new, ids[&first]]);
            run(&folder, &["update-ref", "refs/remotes/origin/main", &known[0].to_string()]);
            let (found, _) = pointers(&repo, "origin", &[(zero, new)], false, &cancel).unwrap();
            assert_eq!(found.iter().map(|file| file.path.as_str()).collect::<Vec<_>>(), ["big.bin"], "{first}");
        }
    }

    /// Histories by chance, with several beginnings, merges, times that go backwards, tracking branches of any of the commits
    /// and one that names nothing. What is found is what a plain comparison of all files finds, and the quick list never lacks a
    /// commit that the remote does not have, however soon it gives up.
    #[test]
    fn no_pointer_is_left_out_in_histories_by_chance() {
        let sandbox = Sandbox::new("outgoing_by_chance");
        let folder = sandbox.init("repo");
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut chance = |below: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % below as u64) as usize
        };
        let (rounds, length) = (150, 18);
        let mut commits: Vec<Made> = Vec::new();
        for round in 0..rounds {
            for at in 0..length {
                let number = round * length + at + 1;
                let mut parents: Vec<usize> = match (at, chance(8)) {
                    (0, _) | (_, 0) => vec![],
                    (_, 1..=5) => vec![1 + chance(at.min(3))],
                    _ => vec![1 + chance(at), 1 + chance(at)],
                };
                parents.dedup();
                let parents = parents.into_iter().map(|back| number - back).collect();
                let path = ["a", "b", "d/a", "d/e/b"][chance(4)].to_string();
                let content = if chance(2) == 0 { pointer_text(chance(10)) } else { format!("{}\n", chance(5)) };
                commits.push((number, parents, 1_700_000_000 + chance(50) as i64, vec![(path, content)]));
            }
        }
        let ids = import(&folder, &commits);
        let repo = Repository::open(&folder).unwrap();
        let (cancel, zero) = (Cancel::new(), crate::object_id::Format::Sha1.zero());
        let reached = |tips: &[Oid]| history(&repo, tips, usize::MAX, &cancel).unwrap();
        let blobs = |commits: &HashSet<Oid>| {
            let mut blobs = HashSet::new();
            for commit in commits {
                let tree = repo.find_commit(*commit).unwrap().tree().unwrap();
                tree.walk(git2::TreeWalkMode::PreOrder, |_, entry| {
                    let is_pointer = || pointer::decode(repo.find_blob(entry.id()).unwrap().content()).is_some();
                    if entry.kind() == Some(ObjectType::Blob) && is_pointer() {
                        blobs.insert(entry.id());
                    }
                    git2::TreeWalkResult::Ok
                })
                .unwrap();
            }
            blobs
        };
        let (mut some, mut quick, mut too_many) = (0, 0, 0);
        for round in 0..rounds {
            let one = |at: usize| ids[&(round * length + at + 1)];
            let new = one(length - 1 - chance(4));
            let old = if chance(2) == 0 { zero } else { one(chance(length)) };
            let known: Vec<Oid> = (0..chance(3)).map(|_| one(chance(length))).collect();
            let remotes = folder.join(".git/refs/remotes").join(format!("r{round}"));
            std::fs::create_dir_all(&remotes).unwrap();
            for (at, id) in known.iter().enumerate() {
                std::fs::write(remotes.join(format!("k{at}")), format!("{id}\n")).unwrap();
            }
            if chance(4) == 0 {
                std::fs::write(remotes.join("gone"), format!("{}\n", "12".repeat(20))).unwrap();
            }
            let updates = [(old, new)];
            if old == new {
                continue;
            }
            let theirs = reached(&[known.as_slice(), &[old]].concat());
            let lacks: HashSet<Oid> = reached(&[new]).difference(&theirs).copied().collect();
            let wanted: HashSet<Oid> = blobs(&lacks).difference(&blobs(&theirs)).copied().collect();
            let (found, _) = pointers(&repo, &format!("r{round}"), &updates, false, &cancel).unwrap();
            assert_eq!(found.iter().map(|file| file.blob).collect::<HashSet<_>>(), wanted, "{round}");
            some += usize::from(!wanted.is_empty());
            for limits in [(NEAR, FAR), (NEAR, 0), (NEAR, 3), (4, FAR), (8, 2)] {
                let Some(list) = near_within(&repo, &known, &updates, &[new], limits, &cancel).unwrap() else {
                    continue;
                };
                let list: HashSet<Oid> = list.into_iter().collect();
                assert!(list.is_superset(&lacks), "{round}, {limits:?}");
                quick += 1;
                too_many += usize::from(list != lacks);
            }
        }
        // (the premise: there was something to find, and both kinds of answers were seen)
        assert!(some > rounds / 4 && quick > rounds && too_many > 0, "{some} {quick} {too_many}");
    }

    /// Pushes by chance to remotes that have any of the commits at their references, with tracking branches of any of them. When
    /// the list of what goes out says that there is no pointer, the look through the commits finds none, either. Without a
    /// reference on the remote it says so each time that there is none.
    #[test]
    fn the_list_of_a_push_says_only_what_the_commits_say() {
        let sandbox = Sandbox::new("outgoing_listed");
        let folder = sandbox.init("repo");
        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        let mut chance = |below: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % below as u64) as usize
        };
        let (rounds, length) = (240, 12);
        let mut commits: Vec<Made> = Vec::new();
        for round in 0..rounds {
            for at in 0..length {
                let number = round * length + at + 1;
                let parents = match (at, chance(8)) {
                    (0, _) | (_, 0) => vec![],
                    (_, 1..=5) => vec![number - 1],
                    _ if at == 1 => vec![number - 1],
                    _ => vec![number - 1, number - 2],
                };
                let path = ["a", "b", "d/a", "d/e/b"][chance(4)].to_string();
                let content = if chance(8) == 0 {
                    pointer_text(chance(10))
                } else {
                    format!("{}\n", "a line that is no pointer\n".repeat(3 + chance(5)))
                };
                commits.push((number, parents, 1_700_000_000 + number as i64, vec![(path, content)]));
            }
        }
        let ids = import(&folder, &commits);
        let repo = Repository::open(&folder).unwrap();
        run(&folder, &["tag", "-a", "-m", "x", "of-a-tree", "c1^{tree}"]);
        let (mut by_the_list, mut by_the_commits, mut with_references) = (0, 0, 0);
        for round in 0..rounds {
            let mut one = || round * length + chance(length) + 1;
            let bare = sandbox.path(&[&format!("bare-{round}")]);
            run(&folder, &["init", "--quiet", "--bare", bare.to_str().unwrap()]);
            std::fs::write(
                bare.join("objects/info/alternates"),
                format!("{}\n", folder.join(".git/objects").display()),
            )
            .unwrap();
            let (tracking, new) = (folder.join(".git/refs/remotes").join(format!("r{round}")), one());
            std::fs::create_dir_all(&tracking).unwrap();
            let (known, has) = (one(), one());
            let kind = round % 6;
            // (nothing there; the same as here is known; another one; a tag of what is known; a tag of another one; not here)
            if kind > 0 {
                std::fs::write(tracking.join("k"), format!("{}\n", ids[&known])).unwrap();
            }
            match kind {
                0 => {}
                1 => drop(run(&bare, &["update-ref", "refs/heads/k", &ids[&known].to_string()])),
                2 => drop(run(&bare, &["update-ref", "refs/heads/other", &ids[&has].to_string()])),
                3 | 4 => {
                    let of = if kind == 3 { known } else { has };
                    run(&folder, &["tag", "-a", "-m", "x", &format!("t{round}"), &ids[&of].to_string()]);
                    let tag = run(&folder, &["rev-parse", &format!("refs/tags/t{round}")]);
                    run(&bare, &["update-ref", &format!("refs/tags/t{round}"), tag.trim()]);
                }
                _ => {
                    let tree = run_input(&bare, "", &["mktree"]);
                    let parent = ids[&has].to_string();
                    let theirs =
                        run(&bare, &["commit-tree", "-m", &format!("not here {round}"), "-p", &parent, tree.trim()]);
                    run(&bare, &["update-ref", "refs/heads/not-here", theirs.trim()]);
                }
            }
            let source = if round % 40 == 6 { "refs/tags/of-a-tree".into() } else { format!("refs/heads/c{new}") };
            let mut asked = false;
            let mut callbacks = git2::RemoteCallbacks::new();
            callbacks.push_listed(|updates, objects| {
                asked = true;
                let cancel = Cancel::new();
                let updates: Vec<(Oid, Oid)> = updates.iter().map(|update| (update.src(), update.dst())).collect();
                let remote = format!("r{round}");
                let none = none_listed(&repo, &remote, &updates, objects, &cancel).unwrap();
                let (found, _) = pointers(&repo, &remote, &updates, false, &cancel).unwrap();
                assert!(!none || found.is_empty(), "{round}: {found:?}");
                if kind == 0 && round % 40 != 6 {
                    assert_eq!(none, found.is_empty(), "{round}");
                }
                let all = none_listed(&repo, &remote, &updates, objects, &stopped());
                assert!(all.is_err() || !all.unwrap(), "{round}: a cancel is no answer");
                *(if none { &mut by_the_list } else { &mut by_the_commits }) += 1;
                with_references += usize::from(none && kind > 0);
                // (the remote stays as it is)
                Err(git2::Error::from_str("seen"))
            });
            let mut options = git2::PushOptions::new();
            options.remote_callbacks(callbacks);
            let mut remote = repo.remote_anonymous(bare.to_str().unwrap()).unwrap();
            let ended = remote.push(&[format!("+{source}:refs/heads/new")], Some(&mut options));
            drop(options);
            assert!(asked, "{round}: {ended:?}");
        }
        println!(
            "EVIDENCE|listed: {by_the_list} by the list ({with_references} beside references), {by_the_commits} by the commits"
        );
        assert!(by_the_list > rounds / 8 && by_the_commits > rounds / 4 && with_references > 10);
    }

    /// A file as small as a pointer that can't be read, and one whose bytes are another file's: the list is no answer.
    #[test]
    fn a_small_file_that_cannot_be_read_is_no_answer() {
        let sandbox = Sandbox::new("outgoing_unreadable");
        let folder = sandbox.init("repo");
        let texts = ["no pointer, and as long as one\n".repeat(5), "no pointer, but another one....\n".repeat(5)];
        assert_eq!(texts[0].len(), texts[1].len() - 5);
        std::fs::write(folder.join("a.txt"), &texts[0]).unwrap();
        run(&folder, &["add", "a.txt"]);
        run(&folder, &["commit", "--quiet", "-m", "one"]);
        let blob = run(&folder, &["rev-parse", "HEAD:a.txt"]).trim().to_string();
        let other = run_input(&folder, &texts[1][5..], &["hash-object", "-w", "--stdin"]).trim().to_string();
        let file = |id: &str| folder.join(".git/objects").join(&id[..2]).join(&id[2..]);
        let whole = std::fs::read(file(&blob)).unwrap();
        let foreign = std::fs::read(file(&other)).unwrap();
        for (what, bytes, expected) in [
            ("whole", &whole[..], true),
            ("cut", &whole[..whole.len() - 12], false),
            ("another's", &foreign[..], false),
        ] {
            std::fs::remove_file(file(&blob)).unwrap();
            std::fs::write(file(&blob), bytes).unwrap();
            let repo = Repository::open(&folder).unwrap();
            let bare = sandbox.path(&[&format!("bare-{}", bytes.len())]);
            run(&folder, &["init", "--quiet", "--bare", bare.to_str().unwrap()]);
            let mut seen = None;
            let mut callbacks = git2::RemoteCallbacks::new();
            callbacks.push_listed(|updates, objects| {
                let updates: Vec<(Oid, Oid)> = updates.iter().map(|update| (update.src(), update.dst())).collect();
                seen = Some(none_listed(&repo, "origin", &updates, objects, &Cancel::new()).unwrap());
                Err(git2::Error::from_str("seen"))
            });
            let mut options = git2::PushOptions::new();
            options.remote_callbacks(callbacks);
            let mut remote = repo.remote_anonymous(bare.to_str().unwrap()).unwrap();
            let ended = remote.push(&["HEAD:refs/heads/new"], Some(&mut options));
            drop(options);
            assert_eq!(seen, Some(expected), "{what}: {ended:?}");
        }
    }

    /// A cancel that has come already.
    fn stopped() -> Cancel {
        let cancel = Cancel::new();
        cancel.cancel();
        cancel
    }

    /// 3,000 commits, of which one brings a pointer; the thread that looks at them is told to stop at many moments. What it
    /// says is then that, or the whole answer; never that there is no pointer.
    #[test]
    fn a_cancelled_search_never_says_that_there_is_nothing() {
        let sandbox = Sandbox::new("outgoing_cancel");
        let folder = sandbox.init("repo");
        let large = format!("version https://git-lfs.github.com/spec/v1\noid sha256:{}\nsize 5000\n", "a".repeat(64));
        let mut input = String::new();
        for at in 0..3000 {
            let content = if at == 1500 { large.clone() } else { format!("{at}\n") };
            let time = 1_700_000_000 + at;
            input += &format!(
                "commit refs/heads/long\ncommitter T <t@example.invalid> {time} +0000\ndata 1\nx\nM 100644 inline f{}\n\
                 data {}\n{content}\n",
                at % 40,
                content.len()
            );
        }
        run_input(&folder, &input, &["fast-import", "--quiet"]);
        let repo = Repository::open(&folder).unwrap();
        let new = Oid::from_str(run(&folder, &["rev-parse", "long"]).trim()).unwrap();
        let updates = [(crate::object_id::Format::Sha1.zero(), new)];
        let begun = std::time::Instant::now();
        let whole = pointers(&repo, "origin", &updates, false, &Cancel::new()).unwrap();
        let took = begun.elapsed();
        assert_eq!(whole.0.len(), 1);
        for workers in [1, 4] {
            set_workers(Some(workers));
            let mut stopped = 0;
            for part in 0..20 {
                let cancel = Cancel::new();
                let answer = std::thread::scope(|scope| {
                    let theirs = cancel.clone();
                    scope.spawn(move || {
                        std::thread::sleep(took * part / 20);
                        theirs.cancel();
                    });
                    pointers(&repo, "origin", &updates, false, &cancel)
                });
                match answer {
                    Ok(found) => assert_eq!(found, whole),
                    Err(error) => {
                        assert!(crate::is_cancelled(&error), "{error:#}");
                        stopped += 1;
                    }
                }
            }
            set_workers(None);
            assert!(stopped > 0, "{workers}");
        }
    }
}
