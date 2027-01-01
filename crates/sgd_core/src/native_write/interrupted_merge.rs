//! A merge that was stopped (the process killed, the computer down) after its index was put in place and before
//! `MERGE_HEAD` was there. Git has the same gap, which is as long as a `pre-merge-commit` hook runs: the merged files are
//! staged, nothing says that a merge is in progress, and the next commit is an ordinary one without the other branch.
//!
//! A merge therefore leaves a note of its own, `sgd-merging` in the worktree's Git folder. It is written and flushed under
//! `index.lock` just before the index is replaced. It goes when the merge is committed, or, where the merge stops, when
//! `MERGE_HEAD`, `MERGE_MODE` and `MERGE_MSG` are on the disk: a merge that is committed at once flushes none of them. The
//! note holds what those three files are made of, the commit HEAD was at, and a digest of the index that the merge saves. A
//! hook does not see `MERGE_HEAD` earlier than with Git, and Git takes no notice of the file.
//!
//! [`interrupted_merge`] reads and writes nothing. [`before_write`] is called by every write that changes the index, the
//! files or HEAD of the checkout: it puts an interrupted merge back in progress and stops, so that nobody commits a merge
//! they have not seen. A file of that name that is not ours (a link, a folder, other content) is never followed,
//! overwritten or deleted.

use super::index_txn::IndexTxn;
use super::stand::Digest;
use super::tree_paths::TreePaths;
use super::{lock_error, lock_owner};
use crate::ancestry::leads_to;
use crate::errors::git_error;
use crate::links::is_link;
use crate::object_id::Format;
use crate::{Cancel, Git, RepositoryLocation, WriteKind};
use anyhow::Result;
use git2::{Index, Oid, Repository, Tree};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub(crate) const NOTE: &str = "sgd-merging";
const FIRST: &str = "sgd-merging 1\n";
const OP: &str = "continue the interrupted merge";

/// A merge of this engine that was interrupted. Its text (`Display`) says what happened and what can be done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterruptedMerge {
    /// The branch that was merged; empty when the note cannot be read.
    pub source: String,
    pub state: InterruptedMergeState,
    /// The computer the merge ran on, when it cannot be told from here whether it has ended. Ask before
    /// [`Git::finish_interrupted_merge`] and [`Git::forget_interrupted_merge`], and name it.
    pub elsewhere: Option<String>,
    /// The note that was looked at.
    note: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InterruptedMergeState {
    /// The index is the merge's: it can be put back in progress as it was.
    Restorable,
    /// The merge's changes are staged, and the index was changed since: the person decides.
    IndexChanged,
    /// The merge's content was committed (`commit`) without joining the branches.
    CommittedAlone { commit: String },
    /// The index was not replaced, or HEAD has moved. `files`: the paths that are as the merge made them, staged or in
    /// the working folder, and not in HEAD.
    NothingToRestore { files: Vec<String> },
    /// The note is empty or cut off.
    Unreadable,
}

impl InterruptedMerge {
    /// Whether something is lost when the checkout goes away or the note is forgotten.
    pub fn at_stake(&self) -> bool {
        !matches!(self.state, InterruptedMergeState::NothingToRestore { .. })
    }
}

impl std::fmt::Display for InterruptedMerge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let source = &self.source;
        match &self.state {
            InterruptedMergeState::Restorable => write!(
                f,
                "A merge of '{source}' was interrupted. Its files are staged, but it is not in progress: a commit made \
                 now would not join the branches. Continue the merge, or forget it."
            ),
            InterruptedMergeState::IndexChanged => write!(
                f,
                "A merge of '{source}' was interrupted, and the staged files were changed since. A commit made now would \
                 not join the branches. Continue the merge with the files as they are staged now, or forget it."
            ),
            InterruptedMergeState::CommittedAlone { commit } => write!(
                f,
                "A merge of '{source}' was interrupted. The files of '{source}' were committed ({}), but the branches \
                 were not joined. Merge '{source}' again.",
                commit.get(..7).unwrap_or(commit)
            ),
            InterruptedMergeState::NothingToRestore { files } if files.is_empty() => {
                write!(f, "A merge of '{source}' was interrupted. None of its changes are left in the files.")
            }
            InterruptedMergeState::NothingToRestore { files } => {
                let more = files.len().saturating_sub(10);
                write!(
                    f,
                    "A merge of '{source}' was interrupted. These files are as the merge made them: {}{}",
                    files[..files.len() - more].join(", "),
                    if more > 0 { format!(" and {more} more.") } else { ".".to_string() }
                )
            }
            InterruptedMergeState::Unreadable => write!(
                f,
                "A merge was interrupted, and its note ({NOTE} in the Git folder) is not complete or cannot be read, so it \
                 cannot be told which merge it was. Look at the changes before you commit."
            ),
        }?;
        match &self.elsewhere {
            Some(computer) => write!(
                f,
                " It ran on a computer named '{computer}' (this one, if its name has changed) and may still be running \
                 there."
            ),
            None => Ok(()),
        }
    }
}

// ------------------------------------------------------------------------------------------------------- the note

/// What a merge is about to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Plan {
    pub source: String,
    pub head: Oid,
    pub theirs: Oid,
    /// The tree of the working folder as the merge leaves it, conflict markers included.
    pub tree: Oid,
    pub conflicted: Vec<String>,
    /// `MERGE_MSG`.
    pub message: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Note {
    host: Option<String>,
    pid: u32,
    start: Option<u64>,
    /// The digest of the index the merge started from; zero says that it held what the tree of `plan.head` does. (An
    /// earlier version knows only digests. It takes zero for an index that was changed since, where a conflict kept the file
    /// of HEAD.)
    before: Oid,
    /// The digest of the index that the merge saves.
    after: Oid,
    plan: Plan,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Option<String> {
    let pairs = text.as_bytes().chunks(2);
    let bytes: Option<Vec<u8>> =
        pairs.map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()).collect();
    String::from_utf8(bytes?).ok()
}

impl Note {
    fn bytes(&self) -> Vec<u8> {
        let Plan { source, head, theirs, tree, conflicted, message } = &self.plan;
        let start = self.start.map_or("-".to_string(), |start| start.to_string());
        let mut text = format!(
            "{FIRST}host {}\npid {}\nstart {start}\nsource {}\nhead {head}\ntheirs {theirs}\ntree {tree}\nbefore {}\n\
             after {}\n",
            self.host.as_deref().unwrap_or("-"),
            self.pid,
            hex(source.as_bytes()),
            self.before,
            self.after
        );
        for path in conflicted {
            text.push_str(&format!("conflict {}\n", hex(path.as_bytes())));
        }
        text.push_str(&format!("message {}\n", message.len()));
        [text.as_bytes(), message, b"\nend\n"].concat()
    }

    /// None for a note that is not whole.
    fn parse(ids: Format, bytes: &[u8]) -> Option<Note> {
        let mut rest = bytes.strip_prefix(FIRST.as_bytes())?;
        let mut conflicted = Vec::new();
        let mut one = std::collections::HashMap::<&str, &str>::new();
        loop {
            let end = rest.iter().position(|byte| *byte == b'\n')?;
            let (key, value) = std::str::from_utf8(&rest[..end]).ok()?.split_once(' ')?;
            rest = &rest[end + 1..];
            match key {
                "conflict" => conflicted.push(unhex(value)?),
                "message" => {
                    let message = rest.get(..value.parse().ok()?)?;
                    if &rest[message.len()..] != b"\nend\n" {
                        return None;
                    }
                    let id = |key: &str| ids.parse(one.get(key)?).ok();
                    let known = |key: &str| one.get(key).copied().filter(|value| *value != "-");
                    return Some(Note {
                        host: known("host").map(|host| host.to_string()),
                        pid: one.get("pid")?.parse().ok()?,
                        start: known("start").and_then(|start| start.parse().ok()),
                        before: id("before")?,
                        after: id("after")?,
                        plan: Plan {
                            source: unhex(one.get("source")?)?,
                            head: id("head")?,
                            theirs: id("theirs")?,
                            tree: id("tree")?,
                            conflicted,
                            message: message.to_vec(),
                        },
                    });
                }
                _ => {
                    one.insert(key, value);
                }
            }
        }
    }
}

/// The digest of what an index holds ([`Digest::add_entries`]).
fn digest(ids: Format, index: &Index) -> Result<Oid> {
    let mut digest = Digest::new(ids);
    digest.add_entries(index).and_then(|()| digest.end()).map_err(|e| super::fatal(&e))
}

/// The notes of merges that run in this process.
static RUNNING: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

fn running() -> std::sync::MutexGuard<'static, BTreeSet<PathBuf>> {
    RUNNING.lock().unwrap_or_else(|e| e.into_inner())
}

/// The note of a merge that runs now. Dropped without [`Pending::done`], the note stays: the merge ended without
/// `MERGE_HEAD`, and is found as interrupted.
pub(crate) struct Pending {
    plan: Plan,
    file: PathBuf,
    written: bool,
}

impl Drop for Pending {
    fn drop(&mut self) {
        if self.written {
            running().remove(&self.file);
        }
    }
}

impl Pending {
    /// Refuses when a note is there that must not be replaced; nothing is changed yet.
    pub(crate) fn new(repo: &Repository, plan: Plan) -> Result<Pending> {
        may_replace(repo, plan.theirs)?;
        Ok(Pending { file: super::resolved_folder(repo.path()).join(NOTE), plan, written: false })
    }

    /// The note is on the disk when this returns; `index` is what the merge is about to save. It started from an index with
    /// nothing staged (`integrate::NothingStaged`, asked again under the lock).
    pub(crate) fn write(&mut self, repo: &Repository, index: &Index) -> Result<()> {
        super::failpoint("merge-note:write").map_err(|e| cannot_write(&e))?;
        let ids = super::format_of(repo)?;
        let after = digest(ids, index)?;
        let pid = std::process::id();
        let note = Note {
            host: lock_owner::host_name(),
            pid,
            start: lock_owner::process_start(pid),
            before: ids.zero(),
            after,
            plan: self.plan.clone(),
        };
        may_replace(repo, self.plan.theirs)?;
        match std::fs::remove_file(&self.file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(cannot_write(&e)),
            _ => {}
        }
        let mut file = super::lock_file::create_exclusive(&self.file).map_err(|e| cannot_write(&e))?;
        running().insert(self.file.clone());
        self.written = true;
        let saved = std::io::Write::write_all(&mut file, &note.bytes())
            .and_then(|()| super::flush::file(&file, super::flush::Own::MergeNote));
        drop(file);
        if let Err(error) = saved {
            self.done();
            return Err(cannot_write(&error));
        }
        flush_folder(repo.path());
        super::failpoint("merge-note:written").map_err(|e| cannot_write(&e))
    }

    /// Called when the merge ends, however it does: the note goes when the files that say so are on the disk.
    pub(crate) fn settle(&mut self, git_dir: &Path) {
        if self.written && flush_state_files(git_dir).is_ok() {
            self.done();
        }
    }

    /// The merge is committed, or was taken back: the note goes.
    pub(crate) fn done(&mut self) {
        if self.written {
            let _ = std::fs::remove_file(&self.file);
            running().remove(&self.file);
            self.written = false;
        }
    }
}

fn cannot_write(error: &std::io::Error) -> anyhow::Error {
    git_error(format!("fatal: cannot write {NOTE}: {error}"), 128)
}

/// An error when one of them is not there. (Windows flushes only a file that is open for writing.)
fn flush_state_files(git_dir: &Path) -> std::io::Result<()> {
    for name in ["MERGE_HEAD", "MERGE_MODE", "MERGE_MSG"] {
        let file = std::fs::OpenOptions::new().write(true).open(git_dir.join(name))?;
        super::flush::file(&file, super::flush::Own::MergeState)?;
    }
    flush_folder(git_dir);
    Ok(())
}

/// The names in the folder are on the disk too (Windows has no such call, and needs none for a flushed new file).
fn flush_folder(folder: &Path) {
    if cfg!(unix)
        && let Ok(folder) = std::fs::File::open(folder)
    {
        let _ = folder.sync_all();
    }
}

// --------------------------------------------------------------------------------------------------- looking at it

enum Owner {
    /// It has ended.
    Gone,
    Running,
    /// Another computer's, or a process that this system tells too little about.
    Unknown(String),
}

/// (The merges of this process are known: see `RUNNING`.)
fn owner(note: &Note) -> Owner {
    let here = lock_owner::host_name();
    if here.is_none() || note.host != here {
        return Owner::Unknown(note.host.clone().unwrap_or_else(|| "?".to_string()));
    }
    if note.pid == std::process::id() || !super::worktree_writer::process_alive(note.pid) {
        return Owner::Gone;
    }
    match (note.start, lock_owner::process_start(note.pid)) {
        (Some(then), Some(now)) if then == now => Owner::Running,
        (Some(_), Some(_)) => Owner::Gone,
        _ => Owner::Unknown(here.unwrap_or_default()),
    }
}

enum Seen {
    /// Not a file of ours.
    Foreign,
    /// A file that could not be looked at or read, with what a person is told: it can be a note.
    Unread(String),
    Running,
    /// `MERGE_HEAD` names the merge already, or the branches are joined: the note has nothing more to say.
    Over {
        merging: bool,
        elsewhere: bool,
        note: Box<Note>,
        bytes: Vec<u8>,
    },
    Interrupted(InterruptedMerge, Option<Box<Note>>),
}

enum NotANote {
    /// A link, a folder, or another program's file.
    Foreign,
    Unread(std::io::Error),
}

/// The note's bytes; None when there is no file of that name.
fn read_note(file: &Path) -> std::result::Result<Option<Vec<u8>>, NotANote> {
    let meta = match std::fs::symlink_metadata(file) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(NotANote::Unread(e)),
    };
    // (Windows marks links and the files of OneDrive with the same attribute: only what leads somewhere else is a link)
    if !meta.is_file() || is_link(&meta) {
        return Err(NotANote::Foreign);
    }
    // (a virus scanner can hold it for a moment)
    let bytes = crate::held_file::read(file).map_err(NotANote::Unread)?;
    // (a file whose content did not reach the disk before the power went can be empty or all zero)
    let ours = bytes.starts_with(FIRST.as_bytes())
        || FIRST.as_bytes().starts_with(&bytes)
        || bytes.iter().all(|byte| *byte == 0);
    if ours { Ok(Some(bytes)) } else { Err(NotANote::Foreign) }
}

/// The note is there and nobody can tell what it says: which file, and the way out.
fn unread(file: &Path, why: &str) -> String {
    format!(
        "A merge may have been interrupted here, and its note cannot be read: {} ({why}). Make that file readable: close the \
         program that holds it, give yourself the right to read it, or let your sync program download it. Then the merge can \
         be continued or forgotten here. If the file cannot be read any more, move it out of that folder and look at the \
         changes before you commit.",
        file.display()
    )
}

/// What is shown of a note of which nothing can be told.
fn unreadable(note: Vec<u8>) -> InterruptedMerge {
    InterruptedMerge { source: String::new(), state: InterruptedMergeState::Unreadable, elsewhere: None, note }
}

/// The bytes of a state file; none when it is not there or its content did not reach the disk before the power went.
fn held(file: &Path) -> Vec<u8> {
    let bytes = std::fs::read(file).unwrap_or_default();
    if bytes.iter().all(|byte| *byte == 0) { Vec::new() } else { bytes }
}

fn look(repo: &Repository) -> Result<Option<Seen>> {
    let file = super::resolved_folder(repo.path()).join(NOTE);
    let bytes = match read_note(&file) {
        Ok(None) => return Ok(None),
        Err(NotANote::Foreign) => return Ok(Some(Seen::Foreign)),
        Err(NotANote::Unread(why)) => return Ok(Some(Seen::Unread(unread(&file, &why.to_string())))),
        Ok(Some(bytes)) => bytes,
    };
    if running().contains(&file) {
        return Ok(Some(Seen::Running));
    }
    let ids = super::format_of(repo)?;
    let Some(note) = Note::parse(ids, &bytes) else {
        return Ok(Some(Seen::Interrupted(unreadable(bytes), None)));
    };
    let elsewhere = match owner(&note) {
        Owner::Running => return Ok(Some(Seen::Running)),
        Owner::Gone => None,
        Owner::Unknown(computer) => Some(computer),
    };
    let over = |merging: bool, note: Note, bytes: Vec<u8>| {
        Ok(Some(Seen::Over { merging, elsewhere: elsewhere.is_some(), note: Box::new(note), bytes }))
    };
    let merging = held(&repo.path().join("MERGE_HEAD"));
    let names_it =
        merging.split(|byte| *byte == b'\n').any(|line| line.trim_ascii() == note.plan.theirs.to_string().as_bytes());
    if names_it {
        return over(true, note, bytes);
    }
    let head = repo.head().ok().and_then(|head| head.target());
    // (Where a commit on the way cannot be read the merge is taken not to be over. HEAD has moved, so nothing can be continued;
    // the note is shown and can be forgotten. An error here would stop every write, and forgetting the note, too.)
    if let Some(head) = head
        && head != note.plan.head
        && leads_to(repo, head, note.plan.theirs, &Cancel::new()).unwrap_or(false)
    {
        return over(false, note, bytes);
    }
    let state = state_of(repo, ids, &note, head, !merging.is_empty())?;
    let seen = InterruptedMerge { source: note.plan.source.clone(), state, elsewhere, note: bytes };
    Ok(Some(Seen::Interrupted(seen, Some(Box::new(note)))))
}

/// Whether `index`, whose digest is `now`, holds what the one did that the merge started from.
fn was_there_before(repo: &Repository, note: &Note, index: &Index, now: Oid) -> Result<bool> {
    if !note.before.is_zero() {
        return Ok(now == note.before);
    }
    let head = repo.find_commit(note.plan.head).map_err(|e| super::fatal(&e))?;
    Ok(super::integrate::staged_in(repo, index, head.tree_id())?.is_empty())
}

fn state_of(
    repo: &Repository,
    ids: Format,
    note: &Note,
    head: Option<Oid>,
    other_merge: bool,
) -> Result<InterruptedMergeState> {
    // (one of its own: the repository's is shared, and a merge that asks here has its changes in it)
    let index = ids.open_index(&repo.path().join("index")).map_err(|e| super::fatal(&e))?;
    let now = digest(ids, &index)?;
    if head == Some(note.plan.head) && !other_merge && now == note.after {
        return Ok(InterruptedMergeState::Restorable);
    }
    let made = Made::of(repo, note)?;
    if let Some(head) = head
        && head != note.plan.head
        && let Some(commit) = made.committed_alone(repo, head)
    {
        return Ok(InterruptedMergeState::CommittedAlone { commit: commit.to_string() });
    }
    let staged = made.staged(&index);
    if head == Some(note.plan.head)
        && !other_merge
        && !was_there_before(repo, note, &index, now)?
        && (made.changed.is_empty() || !staged.is_empty())
    {
        return Ok(InterruptedMergeState::IndexChanged);
    }
    let mut files = staged;
    files.extend(made.in_the_folder(repo)?);
    let in_head = head.and_then(|head| repo.find_commit(head).ok());
    let mut in_head = in_head.and_then(|commit| TreePaths::of(repo, commit.tree_id()).ok());
    files.retain(|path| in_head.as_mut().is_none_or(|tree| !made.is_made(tree, path)));
    Ok(InterruptedMergeState::NothingToRestore { files: files.into_iter().collect() })
}

/// What the merge changed.
struct Made<'r> {
    note: &'r Note,
    tree: Tree<'r>,
    /// The same tree and the one before the merge, to be asked for paths.
    made: RefCell<TreePaths<'r>>,
    from: RefCell<TreePaths<'r>>,
    changed: BTreeSet<String>,
}

fn entry_of(tree: &mut TreePaths<'_>, path: &str) -> Option<(Oid, u32)> {
    tree.get(path).ok().flatten()
}

impl<'r> Made<'r> {
    fn of(repo: &'r Repository, note: &'r Note) -> Result<Made<'r>> {
        let tree = repo.find_tree(note.plan.tree).map_err(|e| super::fatal(&e))?;
        let from = repo.find_commit(note.plan.head).and_then(|c| c.tree()).map_err(|e| super::fatal(&e))?;
        let diff = repo.diff_tree_to_tree(Some(&from), Some(&tree), None).map_err(|e| super::fatal(&e))?;
        let mut changed: BTreeSet<String> = note.plan.conflicted.iter().cloned().collect();
        for delta in diff.deltas() {
            // (the engine moves no file whose name is not text)
            changed.extend(delta.new_file().path().and_then(Path::to_str).map(str::to_string));
        }
        drop(diff);
        let paths = |tree: &Tree<'_>| TreePaths::of(repo, tree.id()).map(RefCell::new).map_err(|e| super::fatal(&e));
        Ok(Made { note, made: paths(&tree)?, from: paths(&from)?, tree, changed })
    }

    fn is_made(&self, tree: &mut TreePaths<'_>, path: &str) -> bool {
        entry_of(tree, path) == entry_of(&mut self.made.borrow_mut(), path)
    }

    /// Whether `tree` holds what the merge made. A conflict is resolved to anything: it counts when it was changed.
    fn is_in(&self, tree: &mut TreePaths<'_>) -> bool {
        let (open, settled): (Vec<_>, Vec<_>) =
            self.changed.iter().partition(|path| self.note.plan.conflicted.contains(path));
        match settled.is_empty() {
            true => open.iter().any(|path| entry_of(tree, path) != entry_of(&mut self.from.borrow_mut(), path)),
            false => settled.iter().all(|path| self.is_made(tree, path)),
        }
    }

    /// The first commit made on the merge's HEAD, or HEAD itself, when it holds the merge's content.
    fn committed_alone(&self, repo: &Repository, head: Oid) -> Option<Oid> {
        const LIMIT: usize = 10_000;
        let mut walk = repo.revwalk().ok()?;
        walk.push(head).ok()?;
        walk.hide(self.note.plan.head).ok()?;
        let on_it = walk
            .take(LIMIT)
            .flatten()
            .find(|id| repo.find_commit(*id).is_ok_and(|c| c.parent_ids().eq([self.note.plan.head])));
        on_it.into_iter().chain([head]).find(|id| {
            let tree = repo.find_commit(*id).and_then(|commit| TreePaths::of(repo, commit.tree_id()));
            tree.is_ok_and(|mut tree| self.is_in(&mut tree))
        })
    }

    /// The paths that the index has as the merge made them (or as conflicts).
    fn staged(&self, index: &Index) -> BTreeSet<String> {
        let as_made = |path: &&String| {
            let at = Path::new(path.as_str());
            let entry = index.get_path(at, 0);
            if entry.is_none() && (1..4).any(|stage| index.get_path(at, stage).is_some()) {
                return true;
            }
            entry.map(|entry| (entry.id, entry.mode)) == entry_of(&mut self.made.borrow_mut(), path)
        };
        self.changed.iter().filter(as_made).cloned().collect()
    }

    /// The paths that the working folder has as the merge made them.
    fn in_the_folder(&self, repo: &Repository) -> Result<BTreeSet<String>> {
        if self.changed.is_empty() {
            return Ok(BTreeSet::new());
        }
        let mut options = git2::DiffOptions::new();
        options.disable_pathspec_match(true).include_untracked(true).include_ignored(true).recurse_untracked_dirs(true);
        for path in &self.changed {
            options.pathspec(path).map_err(|e| super::fatal(&e))?;
        }
        let diff = repo.diff_tree_to_workdir(Some(&self.tree), Some(&mut options)).map_err(|e| super::fatal(&e))?;
        let other: BTreeSet<String> = diff
            .deltas()
            .filter_map(|delta| delta.new_file().path().and_then(Path::to_str).map(str::to_string))
            .collect();
        Ok(self.changed.difference(&other).cloned().collect())
    }
}

/// Whether a merge of `theirs` may put its note in the place of the one that is there.
fn may_replace(repo: &Repository, theirs: Oid) -> Result<()> {
    let refused = |why: String| Err(git_error(format!("{why} Nothing was changed."), 128));
    match look(repo)? {
        None | Some(Seen::Over { elsewhere: false, .. }) => Ok(()),
        Some(Seen::Running) => Err(lock_error("merge", NOTE)),
        Some(Seen::Foreign) => refused(format!(
            "There is something named {NOTE} in the Git folder that this application did not make. It keeps the note of a \
             merge under that name, so move it away before you merge."
        )),
        Some(Seen::Unread(why)) => refused(why),
        Some(Seen::Interrupted(seen, note)) => {
            let same = note.is_some_and(|note| note.plan.theirs == theirs);
            match &seen.state {
                _ if seen.elsewhere.is_some() => {}
                InterruptedMergeState::NothingToRestore { .. } => return Ok(()),
                InterruptedMergeState::CommittedAlone { .. } if same => return Ok(()),
                _ => {}
            }
            refused(format!("{seen} Settle that merge (continue or forget it) before you merge again."))
        }
        Some(Seen::Over { .. }) => {
            refused("A merge that ran on another computer has left a note. Forget it first.".into())
        }
    }
}

// ------------------------------------------------------------------------------------------------- acting on it

/// `MERGE_MSG` and `MERGE_MODE` before `MERGE_HEAD`: stopped in between, the note is still there and this is done again.
/// With `whole` false only what is missing is written.
fn put_back(git_dir: &Path, note: &Note, whole: bool) -> Result<()> {
    if whole {
        // (of a stop that Git made since)
        super::state_files::forget_labels(git_dir);
    }
    let no_mode = !git_dir.join("MERGE_MODE").exists();
    // (the merge writes MERGE_HEAD, MERGE_MODE, MERGE_MSG: without the second, the third is an older one)
    if whole || no_mode || held(&git_dir.join("MERGE_MSG")).is_empty() {
        super::integrate::write_merge_message(git_dir, &note.plan.message)?;
    }
    if whole || no_mode {
        super::integrate::write_state_file(git_dir, "MERGE_MODE", b"")?;
    }
    super::failpoint("merge-note:put-back")
        .map_err(|e| git_error(format!("fatal: cannot write MERGE_HEAD: {e}"), 128))?;
    if whole {
        super::integrate::write_state_file(git_dir, "MERGE_HEAD", format!("{}\n", note.plan.theirs).as_bytes())?;
    }
    // (the note goes next)
    flush_state_files(git_dir).map_err(|e| git_error(format!("fatal: cannot write the state of the merge: {e}"), 128))
}

/// Removes the note when it is still the one that was looked at.
fn remove(git_dir: &Path, bytes: &[u8]) -> Result<bool> {
    let file = super::resolved_folder(git_dir).join(NOTE);
    match read_note(&file) {
        Ok(Some(now)) if now == bytes => std::fs::remove_file(&file)
            .map(|()| true)
            .map_err(|e| git_error(format!("fatal: cannot remove {NOTE}: {e}"), 128)),
        _ => Ok(false),
    }
}

/// Whether there is a note of a merge: [`before_write`] may change this checkout then.
pub(crate) fn is_noted(git_dir: &Path) -> bool {
    std::fs::symlink_metadata(super::resolved_folder(git_dir).join(NOTE)).is_ok()
}

/// Called by every write that changes the index, the files or HEAD of this checkout, before its first change. An error
/// when an interrupted merge is there: it is in progress again then, or the person has to decide.
pub(crate) fn before_write(repo: &Repository, operation: &str) -> Result<()> {
    match look(repo)? {
        None | Some(Seen::Foreign) => Ok(()),
        Some(Seen::Unread(why)) => Err(git_error(format!("{why} Nothing was changed."), 1)),
        Some(Seen::Running) => Err(lock_error(operation, NOTE)),
        Some(Seen::Over { elsewhere: true, .. }) => Ok(()),
        Some(Seen::Over { merging, note, bytes, .. }) => {
            if merging {
                put_back(repo.path(), &note, false)?;
            }
            remove(repo.path(), &bytes).map(|_| ())
        }
        Some(Seen::Interrupted(seen, note)) => match (&seen.state, note) {
            (InterruptedMergeState::Restorable, Some(_)) if seen.elsewhere.is_none() => {
                restore(repo, operation, &seen)?;
                Err(git_error(
                    format!(
                        "A merge of '{}' was interrupted. It is in progress again: look at it, then commit or abort it. \
                         Nothing else was changed.",
                        seen.source
                    ),
                    1,
                ))
            }
            (InterruptedMergeState::Restorable | InterruptedMergeState::IndexChanged, _) => {
                Err(git_error(format!("{seen} Nothing was changed."), 1))
            }
            _ => Ok(()),
        },
    }
}

/// The merge that was `seen` is in progress again. Under `index.lock`, and only when it is still as it was seen.
fn restore(repo: &Repository, operation: &str, seen: &InterruptedMerge) -> Result<()> {
    let txn = IndexTxn::begin(&super::resolved_folder(repo.path()), operation)?;
    let Some(Seen::Interrupted(now, Some(note))) = look(&txn.repo)? else { return Err(changed_since()) };
    if now != *seen || !matches!(now.state, InterruptedMergeState::Restorable | InterruptedMergeState::IndexChanged) {
        return Err(changed_since());
    }
    // (`MERGE_HEAD` may be there and empty, which is this merge cut off)
    if !matches!(repo.state(), git2::RepositoryState::Clean | git2::RepositoryState::Merge) {
        return Err(git_error(
            format!("{seen} Another operation is in progress now; finish or abort that first. Nothing was changed."),
            1,
        ));
    }
    put_back(txn.repo.path(), &note, true)?;
    remove(txn.repo.path(), &now.note)?;
    drop(txn);
    Ok(())
}

/// The interrupted merge is no longer the one that was looked at; nothing was changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InterruptedMergeChanged;

impl std::fmt::Display for InterruptedMergeChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "The interrupted merge has changed since it was shown. Refresh and look again. Nothing was changed.",
        )
    }
}

impl std::error::Error for InterruptedMergeChanged {}

/// Whether `error` is, or wraps, [`InterruptedMergeChanged`].
pub fn interrupted_merge_changed(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| cause.is::<InterruptedMergeChanged>())
}

fn changed_since() -> anyhow::Error {
    anyhow::Error::new(InterruptedMergeChanged)
}

/// What removing the worktree with the folder `folder` would lose of an interrupted merge. What cannot be told counts.
pub(crate) fn at_stake_in(folder: &Path) -> Option<InterruptedMerge> {
    let repo = super::open_resolved(folder).ok()?;
    match look(&repo) {
        Ok(Some(Seen::Interrupted(seen, _))) if seen.at_stake() => Some(seen),
        Ok(Some(Seen::Unread(_))) | Err(_) => Some(unreadable(Vec::new())),
        _ => None,
    }
}

impl Git {
    /// The merge of this checkout that was interrupted before it was recorded as in progress, or None. Reads only; without
    /// a note it costs one look for a file.
    pub fn interrupted_merge(&self, location: &RepositoryLocation) -> Result<Option<InterruptedMerge>> {
        if std::fs::symlink_metadata(location.git_directory.join(NOTE)).is_err() {
            return Ok(None);
        }
        crate::held_file::one_read(
            || Some(location.clone()),
            || {
                let repo = Repository::open(&location.git_directory).map_err(|e| super::fatal(&e))?;
                Ok(match look(&repo)? {
                    Some(Seen::Interrupted(seen, _)) => Some(seen),
                    Some(Seen::Unread(_)) => Some(unreadable(Vec::new())),
                    _ => None,
                })
            },
        )
    }

    /// Continue: the interrupted merge that was `seen` is in progress again, with the files as they are staged now. Nothing
    /// is committed. For `Restorable` and `IndexChanged`.
    pub fn finish_interrupted_merge(&self, location: &RepositoryLocation, seen: &InterruptedMerge) -> Result<()> {
        self.in_write_lock(location, WriteKind::Merge, &Cancel::new(), None, || {
            let repo = super::open_for_write(self, location, OP)?;
            restore(&repo, OP, seen)
        })
    }

    /// Forget: the note goes, and nothing else changes.
    pub fn forget_interrupted_merge(&self, location: &RepositoryLocation, seen: &InterruptedMerge) -> Result<()> {
        self.in_write_lock(location, WriteKind::Merge, &Cancel::new(), None, || {
            let repo = super::open_for_write(self, location, "forget the interrupted merge")?;
            match look(&repo)? {
                Some(Seen::Interrupted(now, _)) if now == *seen && remove(repo.path(), &now.note)? => Ok(()),
                Some(Seen::Unread(why)) => Err(git_error(format!("{why} Nothing was changed."), 1)),
                _ => Err(changed_since()),
            }
        })
    }
}
