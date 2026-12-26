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

use super::hook::Missing;
use super::pointer::{self, Pointer};
use crate::Cancel;
use crate::native::check_tree_depth;
use crate::native_write::worktree_writer::parallel_chunked;
use anyhow::Result;
use git2::{ErrorCode, ObjectType, Oid, Repository};
use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};

/// Files named in a message.
const NAMED: usize = 3;

/// A pointer among the new objects, with the first path it was found at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Outgoing {
    pub path: String,
    pub blob: Oid,
    pub pointer: Pointer,
}

/// The refusal of a push to a folder, where nothing uploads the content of these pointers, or None: there are none. `target`
/// is the remote and the branch. The folder may have the content already, so the text does not say that it is missing.
pub(crate) fn refusal(found: &[Outgoing], why: Missing, target: &str) -> Option<anyhow::Error> {
    let mut paths: Vec<&str> = found.iter().map(|file| file.path.as_str()).collect();
    paths.sort_unstable();
    paths.dedup();
    if paths.is_empty() {
        return None;
    }
    let more = paths.len().saturating_sub(NAMED);
    let named = paths.iter().take(NAMED).copied().collect::<Vec<_>>().join(", ");
    let named = if more > 0 { format!("{named} and {more} more") } else { named };
    let files = if paths.len() == 1 { "1 file" } else { &format!("{} files", paths.len()) };
    let why = match why {
        Missing::NoHook => "This repository has no pre-push hook, which is what uploads LFS files",
        Missing::NotExecutable => {
            "Your pre-push hook is not executable, so Git ignores it and LFS files are not uploaded"
        }
        Missing::OtherHook => "Your pre-push hook doesn't seem to upload LFS files",
        Missing::Lefthook => "Your pre-push hook leaves LFS files to lefthook, which may not say when an upload fails",
        Missing::NoProgram => "Your pre-push hook uploads no LFS files, because git-lfs was not found",
    };
    Some(crate::network_error::refused(
        "Git LFS",
        format!(
            "The commits to push hold Git LFS pointers for {files} ({named}). {why}, and Simple Git Desktop can't put \
             them into a remote that is a folder yet. So nothing was pushed. To go on, run “git lfs push {target}” \
             and then “git push {target}” in a terminal."
        ),
    ))
}

fn failed(error: git2::Error) -> anyhow::Error {
    crate::process::git_error(
        format!("error: the files of the commits to push could not be read ({}); nothing was pushed", error.message()),
        1,
    )
}

/// The pointers among the objects that are new to `remote`. `updates` are the old and the new value of each reference
/// pushed (zero: none).
pub(crate) fn pointers(
    repo: &Repository,
    remote: &str,
    updates: &[(Oid, Oid)],
    cancel: &Cancel,
) -> Result<Vec<Outgoing>> {
    let mut found: Vec<Outgoing> = Vec::new();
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
        None => {
            let mut walk = repo.revwalk().map_err(failed)?;
            for tip in &tips {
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
            commits
        }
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
                Ok(own) => of_commit(own, *id, cancel),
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
            Some(files) => found.append(&mut files?),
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
        return Ok(found);
    }
    // A pointer that only moved to another path, or came back, is in the history the remote has.
    let wanted = found.iter().map(|file| file.blob).collect();
    let mut published = Known { repo, cancel, trees: HashSet::new(), wanted };
    published.history(&known, updates)?;
    found.retain(|file| published.wanted.contains(&file.blob));
    Ok(found)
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
    let references = repo.references_glob(&format!("refs/remotes/{own}*"))?;
    // (a symbolic one names a branch that is among them, or is passed over: at worst too much is looked at)
    let is_own = |reference: &git2::Reference<'_>| {
        !others.iter().any(|other| reference.name_bytes().starts_with(other.as_bytes()))
    };
    Ok(references.flatten().filter(is_own).filter_map(|reference| reference.target()).collect())
}

/// The pointers that a commit has and none of its parents has at the same path.
fn of_commit(repo: &Repository, id: Oid, cancel: &Cancel) -> Result<Vec<Outgoing>> {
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
    search.tree(commit.tree_id(), &trees)?;
    Ok(search.found)
}

/// A thread takes so many commits at a time.
const JOBS_AT_ONCE: usize = 16;

/// So many commits are looked at before the walk that knows everything the remote has.
const NEAR: usize = 256;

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
    if tips.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let mut ends: HashSet<Oid> = known.iter().copied().collect();
    ends.extend(updates.iter().map(|(old, _)| *old));
    let mut commits = Vec::new();
    let mut seen: HashSet<Oid> = HashSet::new();
    let mut next: VecDeque<Oid> = tips.iter().copied().collect();
    while let Some(id) = next.pop_front() {
        if ends.contains(&id) || !seen.insert(id) {
            continue;
        }
        cancel.check()?;
        if commits.len() == NEAR {
            return Ok(None);
        }
        let Ok(commit) = repo.find_commit(id) else { return Ok(None) };
        next.extend(commit.parent_ids());
        commits.push(id);
    }
    Ok(Some(commits))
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
        Search { repo, cancel, trees: HashSet::new(), blobs: HashSet::new(), found: Vec::new() }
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
            } else if is_file(entry.filemode())
                && !same_name().any(|old| old.id() == entry.id())
                && self.blobs.insert(entry.id())
                && let Some(pointer) = self.pointer(entry.id())?
            {
                let path = [path.as_slice(), entry.name_bytes()].concat();
                let path = String::from_utf8_lossy(&path).into_owned();
                self.found.push(Outgoing { path, blob: entry.id(), pointer });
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
        let whole = pointers(&repo, "origin", &updates, &Cancel::new()).unwrap();
        let took = begun.elapsed();
        assert_eq!(whole.len(), 1);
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
                    pointers(&repo, "origin", &updates, &cancel)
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
