//! "Delete file…" and "Discard changes…" of the lists of changes. A file of the Unstaged list goes back to what the
//! index has, one of the Staged list to what HEAD has, and a new file is deleted. Before the first file is touched, a
//! copy of exactly these files is put into the stash list, as an ordinary stash that Git can apply, and Undo takes the
//! answer of the discard back. Git's own commands for the same changes are `git restore` and `git clean`; the twin tests
//! are in `tests/native_discard.rs`.
//!
//! It throws work away on purpose, so in doubt it refuses by name and changes nothing:
//!
//! - **What the person saw.** [`Git::discard_preview`] is read when the question opens: the codes of the list, the entry
//!   of the index, what the file on the disk is, and HEAD. Anything else by the time of the discard is a refusal.
//! - **The copy first.** It is written and flushed, and `refs/stash` moved with its reflog, before a file is written or
//!   deleted. If that fails, or the `reference-transaction` hook says no, nothing is discarded. A file that changes
//!   between the reading for the copy and its write or deletion stays as it is and is named; the copy stays, also after
//!   an Undo of the other files.
//! - **Nothing else.** Where a file or folder that was not chosen is in the way (untracked, staged or ignored), it
//!   refuses. Git's `restore` removes such a file.
//! - **The copy is enough by itself.** Its first parent is what the discard leaves: HEAD, or, where something stays
//!   staged, a commit of HEAD with those staged versions ("Staged when … was discarded"). So `git stash apply` over that
//!   state gives the files back without a conflict, also when the staged and the further change are on the same lines.
//! - **Undo asks what is there, not what was seen last.** A file goes only when it is what a checkout writes for the entry the
//!   discard left, so its content is in the repository. Whatever was saved after the discard wrote the file, a moment later
//!   too, is something else, and Undo stops.

use crate::Git;
use crate::cancel::Cancel;
use crate::errors::{git_error, unsupported_error};
use crate::model::{Change as Listed, RepositoryLocation};
use crate::native::{BytesOf, bytes_of_content, with_crs};
use crate::native_lfs::{RACY_MARGIN, change_is_settled};
use crate::native_patch::attributes::ReadOrder;
use crate::native_patch::convert::{Converter, Plan};
use crate::native_stash_push::{entry_of, stash_ident, subject_of};
use crate::native_write::Objects;
use crate::native_write::checkout_guards::{self, Change};
use crate::native_write::hooks::{HookSet, Strength};
use crate::native_write::identity::{self, Role};
use crate::native_write::index_txn::{IndexTxn, Settings};
use crate::native_write::large_file::move_to_free_name;
use crate::native_write::many_looks::look_at_many;
use crate::native_write::merge_compute::LOOK_FOR_DAMAGE;
use crate::native_write::refs::HeadState;
use crate::native_write::staging::{StashRules, Storing};
use crate::native_write::tree_paths::TreePaths;
use crate::native_write::worktree_guard::{
    AsWritten, MoveRequest, Wording, disk_holds, expected_bytes, prove_move_across,
};
use crate::native_write::worktree_writer::{
    self, Kind, Replace, Seen, WrittenAs, delete_seen, digest, second_look, see_with_change_time,
};
use crate::native_write::{self, failpoint, partial_error};
use crate::object_id::Format;
use crate::progress::Progress;
use crate::ref_store::{log_identity, stash_log};
use crate::write_guard::WriteKind;
use anyhow::Result;
use git2::{Index, IndexEntry, IndexTime, Oid, Repository};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

const OP: &str = "discard changes";
const UNDO: &str = "undo a discard";
/// What leads to the end after a discard that stopped halfway. To apply the copy first would not: while the index still has
/// what was staged, that ends in a conflict or is refused. (The list also shows files that were not chosen.)
const NEXT_STEP: &str = "Fix that, then discard again those of the chosen files that the list still shows.";
/// The same where the repository has lost what one of the files goes back to: the others need not wait for it.
const WITHOUT_IT: &str =
    "Leave out the file that cannot be read, and discard again those of the chosen files that the list still shows.";
const GITLINK: u32 = 0o160000;
const SYMLINK: u32 = 0o120000;
const FOLDER: u32 = 0o040000;
const ASSUME_UNCHANGED: u16 = 0x8000;
const INTENT_TO_ADD: u16 = 0x2000;
const SKIP_WORKTREE: u16 = 0x4000;

/// New files that would be deleted and are larger than this together get no copy: the question says so.
pub const COPY_LIMIT: u64 = 100 * 1024 * 1024;

const WORDING: Wording = Wording {
    verb: "discard",
    keep_advice: "Nothing was changed.",
    move_advice: "Choose them as well, or move them away, and try again.",
    spelling_advice: "Rename it on the disk to the repository's name, and try again",
    during: "the changes were being discarded",
    ..Wording::SWITCH
};

const UNDO_WORDING: Wording = Wording {
    verb: "undo",
    move_advice: "Move them away and try again.",
    during: "the discard was being undone",
    ..WORDING
};

/// Which of the two lists of changes the files were chosen in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscardList {
    /// The files go back to what the index has; new files are deleted.
    Unstaged,
    /// The files go back to what HEAD has, in the index and on the disk.
    Staged,
}

/// What becomes of the files that are thrown away.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Keep {
    /// A copy in the stash list, with this message ("Discarded: notes.txt").
    AsStash(String),
    /// No copy. Only when [`DiscardPreview::cannot_keep`] says that none can be kept, and the person was told.
    Nothing,
}

/// Why no copy can be kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CannotKeep {
    /// The repository has no commit yet, and a stash needs one.
    NoCommit,
    /// The new files that would be deleted are larger than [`COPY_LIMIT`] together.
    TooLarge,
}

/// The files of a discard as they were when the question opened ([`Git::discard_preview`]).
#[derive(Debug, Clone)]
pub struct DiscardPreview {
    pub list: DiscardList,
    /// The new files that the discard deletes.
    pub deletes: Vec<String>,
    /// The files that go back to what the index or HEAD has.
    pub restores: Vec<String>,
    pub cannot_keep: Option<CannotKeep>,
    head: Option<Oid>,
    items: Vec<Item>,
}

/// What a finished discard did, and what [`Git::undo_discard`] needs to take it back.
#[derive(Debug)]
pub struct Discarded {
    /// The stash commit of the copy.
    pub copy: Option<String>,
    pub restored: Vec<String>,
    pub deleted: Vec<String>,
    /// The files whose discard was not carried out, each named by a notice too.
    pub left: Vec<String>,
    /// Files that were left as they are, and a hook that failed.
    pub notices: Vec<String>,
    undo: Vec<Undo>,
    /// The files that were left as they are, each as the copy has it: Undo drops the copy only while they are still that.
    alone: Vec<(String, Look)>,
    head: Option<Oid>,
}

impl Discarded {
    /// The files that [`Git::undo_discard`] brings back: none where no copy was kept.
    pub fn comes_back(&self) -> HashSet<&str> {
        let kept = if self.copy.is_some() { self.undo.as_slice() } else { &[] };
        kept.iter().filter(|record| record.on_disk).map(|record| record.path.as_str()).collect()
    }
}

/// An entry of the index as a value of its own.
#[derive(Debug, Clone)]
struct Entry {
    ctime: (i32, u32),
    mtime: (i32, u32),
    dev: u32,
    ino: u32,
    mode: u32,
    uid: u32,
    gid: u32,
    file_size: u32,
    id: Oid,
    flags: u16,
    flags_extended: u16,
    path: Vec<u8>,
}

impl Entry {
    fn of(entry: &IndexEntry) -> Entry {
        Entry {
            ctime: (entry.ctime.seconds(), entry.ctime.nanoseconds()),
            mtime: (entry.mtime.seconds(), entry.mtime.nanoseconds()),
            dev: entry.dev,
            ino: entry.ino,
            mode: entry.mode,
            uid: entry.uid,
            gid: entry.gid,
            file_size: entry.file_size,
            id: entry.id,
            flags: entry.flags,
            flags_extended: entry.flags_extended,
            path: entry.path.clone(),
        }
    }

    fn entry(&self) -> IndexEntry {
        IndexEntry {
            ctime: IndexTime::new(self.ctime.0, self.ctime.1),
            mtime: IndexTime::new(self.mtime.0, self.mtime.1),
            dev: self.dev,
            ino: self.ino,
            mode: self.mode,
            uid: self.uid,
            gid: self.gid,
            file_size: self.file_size,
            id: self.id,
            flags: self.flags,
            flags_extended: self.flags_extended,
            path: self.path.clone(),
        }
    }

    fn at(index: &Index, path: &str) -> Option<Entry> {
        checkout_guards::exact_entry(index, path).map(|entry| Entry::of(&entry))
    }

    fn content(&self) -> (Oid, u32) {
        (self.id, self.mode)
    }

    /// The marks by which Git, and so staging, treats the file in its own way.
    fn marks(&self) -> (u16, u16) {
        (self.flags & ASSUME_UNCHANGED, self.flags_extended & (INTENT_TO_ADD | SKIP_WORKTREE))
    }
}

/// What one path was on the disk.
#[derive(Debug, Clone, Copy)]
struct Look {
    seen: Seen,
    /// The permission bits of a file (0 elsewhere), which Undo puts back.
    permissions: u32,
    /// The content of a file or link that was written so shortly before that its times cannot tell the next write.
    digest: Option<u64>,
}

impl Look {
    const NOTHING: Look = Look { seen: worktree_writer::MISSING, permissions: 0, digest: None };

    /// What is at `path` below `workdir`. A link or a file above it means that nothing is there: what is behind it is
    /// not the checkout's.
    fn at(workdir: &Path, path: &str) -> Look {
        let mut end = 0;
        while let Some(found) = path[end..].find('/') {
            end += found;
            match std::fs::symlink_metadata(workdir.join(&path[..end])) {
                Ok(meta) if meta.is_dir() && !crate::links::is_link(&meta) => end += 1,
                Ok(_) => return Look::NOTHING,
                Err(error) if crate::not_there::is_absent(&error) => return Look::NOTHING,
                Err(_) => {
                    return Look { seen: Seen { kind: Kind::Unreadable, ..worktree_writer::MISSING }, ..Look::NOTHING };
                }
            }
        }
        let full = workdir.join(path);
        let (seen, meta) = see_with_change_time(&full);
        let permissions = meta.as_ref().filter(|_| seen.kind == Kind::File).map_or(0, permissions_of);
        Look { seen, permissions, digest: None }
    }

    fn is_file_or_link(&self) -> bool {
        matches!(self.seen.kind, Kind::File | Kind::Link)
    }

    /// `look` with the content, where the times alone would not show a write that comes after it.
    fn with_digest_when_young(mut self, workdir: &Path, path: &str, begun: SystemTime) -> Result<Look> {
        if !self.is_file_or_link() {
            return Ok(self);
        }
        let young = self.seen.modified.is_none_or(|time| time.checked_add(RACY_MARGIN).is_none_or(|end| end > begun))
            // (a change time of 0 is no answer: some file systems keep none)
            || self.seen.stamp.is_none_or(|(changed, _)| changed == 0 || !change_is_settled(i128::from(changed), begun));
        if young {
            self.digest = Some(digest(&workdir.join(path), self.seen.kind).map_err(|error| unreadable(path, &error))?);
        }
        Ok(self)
    }

    /// Whether the path is still what `self` saw.
    fn holds(&self, workdir: &Path, path: &str) -> bool {
        let now = Look::at(workdir, path);
        if self.seen.kind == Kind::Dir || now.seen.kind == Kind::Dir {
            return self.seen.kind == now.seen.kind;
        }
        now.seen == self.seen
            && now.seen.stamp == self.seen.stamp
            && now.permissions == self.permissions
            && self.digest.is_none_or(|then| digest(&workdir.join(path), now.seen.kind).is_ok_and(|now| now == then))
    }
}

#[cfg(unix)]
fn permissions_of(meta: &std::fs::Metadata) -> u32 {
    std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o7777
}

#[cfg(not(unix))]
fn permissions_of(_meta: &std::fs::Metadata) -> u32 {
    0
}

fn unreadable(path: &str, error: &std::io::Error) -> anyhow::Error {
    git_error(format!("fatal: {path} cannot be read ({error}); nothing was changed"), 128)
}

/// One path of a discard.
#[derive(Debug, Clone)]
struct Item {
    path: String,
    /// False for the old name of a rename seen from the Unstaged list: the copy and the trees have it, the disk there is
    /// not touched.
    on_disk: bool,
    head: Option<(Oid, u32)>,
    index: Option<Entry>,
    look: Look,
}

impl Item {
    fn staged(&self) -> Option<(Oid, u32)> {
        self.index.as_ref().map(Entry::content)
    }

    /// What the index holds after the discard.
    fn target(&self, list: DiscardList) -> Option<(Oid, u32)> {
        match list {
            DiscardList::Unstaged => self.staged(),
            DiscardList::Staged => self.head,
        }
    }

    /// Whether the discard deletes the file as a new one.
    fn is_deleted(&self, list: DiscardList) -> bool {
        self.on_disk && self.target(list).is_none() && self.look.is_file_or_link()
    }
}

/// The bytes a file had, as Undo gives them back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Raw {
    /// The bytes of this object.
    Object(Oid),
    /// The copy's blob with a CR before every LF: no object of their own, and no rule is asked to make them again.
    WithCrs,
    /// The copy has the pointer, and the store of Git LFS the content.
    Lfs,
}

/// What one path was before a discard and is after it.
#[derive(Debug, Clone)]
struct Undo {
    path: String,
    on_disk: bool,
    before: Option<Entry>,
    after: Option<(Oid, u32)>,
    /// What a checkout writes for this is what the discard left on the disk. None: no file, also where the old one went and
    /// the new one could not be written.
    left: Option<(Oid, u32)>,
    /// The file as it was, in the form of the object store, and its bytes as they were.
    work: Option<(Oid, u32)>,
    raw: Option<Raw>,
    permissions: u32,
}

fn nothing_changed(cause: impl std::fmt::Display) -> anyhow::Error {
    git_error(format!("fatal: {cause}; nothing was changed"), 128)
}

fn refused(operation: &str, reason: String) -> anyhow::Error {
    unsupported_error(operation, format!("{reason}; nothing was changed"))
}

/// How many of the files that are refused are named.
const NAMED_REFUSALS: usize = 10;

/// Why single files can't be discarded. Nothing is discarded then, and all of them are named, so that the person can
/// take them out of the selection.
#[derive(Default)]
struct Refused {
    /// Each with the name of its file.
    said: Vec<String>,
    known: HashSet<String>,
    /// One of them is something that is not done here, not only a file that is not what was seen.
    cannot: bool,
}

impl Refused {
    fn add(&mut self, reason: String) {
        if self.known.insert(reason.clone()) {
            self.said.push(reason);
        }
    }

    fn cannot(&mut self, reason: String) {
        self.cannot = true;
        self.add(reason);
    }

    fn changed(&mut self, path: &str) {
        self.add(format!("{path} changed since it was read"));
    }

    fn check(&self, operation: &str) -> Result<()> {
        if self.said.is_empty() {
            return Ok(());
        }
        let mut said = self.said.iter().take(NAMED_REFUSALS).map(String::as_str).collect::<Vec<_>>().join("; ");
        if self.said.len() > NAMED_REFUSALS {
            said = format!("{said}; and {} more", self.said.len() - NAMED_REFUSALS);
        }
        Err(if self.cannot { refused(operation, said) } else { nothing_changed(said) })
    }
}

/// A named step: an injected failure (or death) before anything changed is a failure that changed nothing.
fn step(name: &str) -> Result<()> {
    failpoint(name).map_err(nothing_changed)
}

/// The repository, opened where no operation is in the way. Nothing is changed by it (the preview reads this way).
fn open_to_read(
    git: &Git,
    location: &RepositoryLocation,
    operation: &str,
    cancel: &Cancel,
) -> Result<std::rc::Rc<Repository>> {
    if let Some(doing) = crate::parse::operation(&location.git_directory)? {
        return Err(git_error(format!("{doing}. Finish it before discarding changes."), 1));
    }
    let repo = native_write::open_for_write(git, location, operation)?;
    native_write::stopped_switch::refuse(git, &repo, cancel)?;
    Ok(repo)
}

/// The same under the write lock.
fn open(git: &Git, location: &RepositoryLocation, operation: &str, cancel: &Cancel) -> Result<std::rc::Rc<Repository>> {
    let repo = open_to_read(git, location, operation, cancel)?;
    native_write::interrupted_merge::before_write(&repo, operation)?;
    Ok(repo)
}

fn workdir_of(location: &RepositoryLocation) -> PathBuf {
    native_write::resolved_folder(location.worktree_path.as_deref().expect("checked by open_for_write"))
}

fn head_of(repo: &Repository) -> Result<(Option<Oid>, HeadState)> {
    let state = HeadState::read_to_write(repo)?;
    Ok((state.commit(), state))
}

fn head_tree(repo: &Repository, head: Option<Oid>) -> Result<Option<Oid>> {
    head.map(|id| repo.find_commit(id).map(|commit| commit.tree_id()))
        .transpose()
        .map_err(|error| native_write::fatal(&error))
}

/// The path of a folder below which `path` is, one by one from the top.
fn folders_above(path: &str) -> impl Iterator<Item = &str> {
    path.match_indices('/').map(|(at, _)| &path[..at])
}

/// Refuses when writing `writes` would remove a file that is not among `removed`: a file where a folder has to be, or a
/// folder that holds one. Such a file is untracked, staged, ignored or simply not chosen, and `git restore` removes it.
/// `advice` ends the sentence.
fn refuse_in_the_way(
    workdir: &Path,
    writes: &[&str],
    removed: &HashSet<&str>,
    advice: &str,
    refused: &mut Refused,
) -> Result<()> {
    for path in writes {
        if let Some(there) = in_the_way(workdir, path, removed)? {
            refused.cannot(format!("{there} is where {path} has to be{advice}"));
        }
    }
    Ok(())
}

/// What is where `path` has to be written and would not go with the files of `removed`.
fn in_the_way(workdir: &Path, path: &str, removed: &HashSet<&str>) -> Result<Option<String>> {
    for above in folders_above(path) {
        match std::fs::symlink_metadata(workdir.join(above)) {
            Ok(meta) if meta.is_dir() && !crate::links::is_link(&meta) => continue,
            Ok(_) if removed.contains(above) => return Ok(None),
            Ok(_) => return Ok(Some(above.to_string())),
            Err(error) if crate::not_there::is_absent(&error) => return Ok(None),
            Err(error) => return Err(unreadable(above, &error)),
        }
    }
    match std::fs::symlink_metadata(workdir.join(path)) {
        Ok(meta) if meta.is_dir() && !crate::links::is_link(&meta) => {}
        _ => return Ok(None),
    }
    // every file below the folder has to be one that goes
    let mut left = vec![path.to_string()];
    while let Some(folder) = left.pop() {
        let entries = std::fs::read_dir(workdir.join(&folder)).map_err(|error| unreadable(&folder, &error))?;
        for entry in entries {
            let entry = entry.map_err(|error| unreadable(&folder, &error))?;
            let Some(name) = entry.file_name().to_str().map(|name| format!("{folder}/{name}")) else {
                return Ok(Some(folder));
            };
            let kind = entry.file_type().map_err(|error| unreadable(&name, &error))?;
            if kind.is_dir() {
                left.push(name);
            } else if !removed.contains(name.as_str()) {
                return Ok(Some(name));
            }
        }
    }
    Ok(None)
}

/// Refuses when putting `back` into the index would push a file out of it that is not among `chosen`: one with the name of a
/// folder of theirs, or one in a folder with one of their names. The disk need not show it. `is` and `advice` make the sentence.
fn refuse_in_the_index(
    index: &Index,
    back: &[&str],
    chosen: &HashSet<&str>,
    is: &str,
    advice: &str,
    refused: &mut Refused,
) {
    let files: BTreeSet<&str> = back.iter().copied().collect();
    for entry in pushed_out(index, back) {
        if std::str::from_utf8(&entry.path).is_ok_and(|path| chosen.contains(path)) {
            continue;
        }
        let there = String::from_utf8_lossy(&entry.path);
        let below = format!("{there}/");
        let path = folders_above(&there)
            .find(|above| files.contains(above))
            .or_else(|| files.range(below.as_str()..).next().copied())
            .expect("one of them pushes it out");
        refused.cannot(format!("{there} {is} where {path} has to be{advice}"));
    }
}

/// Refuses what [`refuse_in_the_way`] says of a discard of `items`, and a staged file that was not chosen where one of them
/// comes back to the index: only one of the two has room there, and the disk need not show the other.
fn refuse_what_is_in_the_way(
    workdir: &Path,
    index: &Index,
    items: &[Item],
    list: DiscardList,
    refused: &mut Refused,
) -> Result<()> {
    let removed: HashSet<&str> =
        items.iter().filter(|item| item.is_deleted(list)).map(|item| item.path.as_str()).collect();
    let writes: Vec<&str> = items
        .iter()
        .filter(|item| item.on_disk && item.target(list).is_some())
        .map(|item| item.path.as_str())
        .collect();
    if list == DiscardList::Staged {
        let chosen: HashSet<&str> = items.iter().map(|item| item.path.as_str()).collect();
        let advice = ", and it was not chosen. Choose it as well, or unstage it";
        refuse_in_the_index(index, &writes, &chosen, "is staged", advice, refused);
    }
    let advice = ", and it was not chosen. Choose it as well, or move it away";
    refuse_in_the_way(workdir, &writes, &removed, advice, refused)
}

/// The files of `items` that a discard without a copy deletes and that share no name with a file it writes, as a folder or as
/// a file. They are deleted as they were seen: to store a content first that nobody keeps would take the time and the room of
/// the largest files, and one that Git converts may be too large for it.
fn only_deleted(items: &[Item], list: DiscardList) -> HashSet<&str> {
    let writes: HashSet<&str> = items
        .iter()
        .filter(|item| item.on_disk && item.target(list).is_some())
        .map(|item| item.path.as_str())
        .collect();
    let folders: HashSet<&str> = writes.iter().flat_map(|path| folders_above(path)).collect();
    items
        .iter()
        .filter(|item| item.is_deleted(list))
        .map(|item| item.path.as_str())
        .filter(|path| !folders.contains(path) && !folders_above(path).any(|above| writes.contains(above)))
        .collect()
}

/// The paths of the chosen rows, as the status has them now. A row that says something else than the person saw is a
/// refusal, one that has become the old name of a rename among them. A rename takes both names.
fn chosen(
    git: &Git,
    location: &RepositoryLocation,
    files: &[Listed],
    list: DiscardList,
    refused_files: &mut Refused,
) -> Result<Vec<(String, bool)>> {
    if files.is_empty() {
        return Err(nothing_changed("no file was chosen"));
    }
    let status = git.status(location)?;
    if let Some(reason) = &status.refused {
        return Err(refused(OP, format!("the status could not be read ({reason})")));
    }
    let by_path: HashMap<(&str, bool), &Listed> =
        status.changes.iter().map(|change| ((change.path.as_str(), change.is_untracked), change)).collect();
    let unread: HashMap<&str, &str> =
        status.unread.iter().map(|unread| (unread.path.as_str(), unread.reason.as_str())).collect();
    let unchanged = |code: char| code == '.' || code == ' ';
    let mut paths: Vec<(String, bool)> = Vec::new();
    let mut taken: HashSet<String> = HashSet::new();
    let mut take = |paths: &mut Vec<(String, bool)>, path: &str, on_disk: bool| {
        if taken.insert(path.to_string()) {
            paths.push((path.to_string(), on_disk));
        } else if on_disk && let Some(known) = paths.iter_mut().find(|known| known.0 == path) {
            known.1 = true;
        }
    };
    for file in files {
        let path = file.path.as_str();
        if let Some(reason) = unread.get(path) {
            refused_files.cannot(format!("{path} could not be read ({reason})"));
            continue;
        }
        let Some(now) = by_path.get(&(path, file.is_untracked)).copied() else {
            refused_files.changed(path);
            continue;
        };
        let is_listed_there = match list {
            DiscardList::Unstaged => now.is_untracked || !unchanged(now.worktree_code),
            DiscardList::Staged => !now.is_untracked && !unchanged(now.index_code),
        };
        let is_other_now =
            (now.index_code, now.worktree_code, &now.old_path) != (file.index_code, file.worktree_code, &file.old_path);
        if now.is_unmerged {
            refused_files.add(format!("{path} is in conflict. Resolve the conflict first"));
        } else if now.is_submodule {
            refused_files.cannot(format!("{path} is a submodule"));
        } else if now.path.ends_with('/') {
            refused_files.cannot(format!("{path} is a folder with a repository of its own"));
        } else if is_other_now || !is_listed_there {
            refused_files.changed(path);
        }
        if now.is_unmerged || now.is_submodule || now.path.ends_with('/') || is_other_now || !is_listed_there {
            continue;
        }
        take(&mut paths, &now.path, true);
        // (a copy of a file leaves the file it was copied from alone)
        if now.index_code == 'R'
            && let Some(old) = now.old_path.as_deref()
        {
            take(&mut paths, old, list == DiscardList::Staged);
        }
    }
    Ok(paths)
}

/// The preview's items for `paths`, each with what HEAD, the index and the disk have, and the refusals that need them.
fn items_of(
    repo: &Repository,
    workdir: &Path,
    index: &Index,
    head: Option<Oid>,
    paths: &[(String, bool)],
    list: DiscardList,
    refused_files: &mut Refused,
) -> Result<Vec<Item>> {
    let begun = SystemTime::now();
    let mut tree = head_tree(repo, head)?
        .map(|tree| TreePaths::of(repo, tree))
        .transpose()
        .map_err(|error| native_write::fatal(&error))?;
    let sparse = crate::native_write::sparse::Rules::read(repo, OP)?;
    let mut sorted: Vec<&(String, bool)> = paths.iter().collect();
    sorted.sort_unstable();
    let mut items = Vec::with_capacity(sorted.len());
    for (path, on_disk) in sorted {
        let head = match &mut tree {
            Some(tree) => tree.get(path).map_err(|error| native_write::fatal(&error))?,
            None => None,
        }
        // (a folder of HEAD with the name of a file is not that file)
        .filter(|(_, mode)| *mode != FOLDER);
        let entry = Entry::at(index, path);
        let flags = entry.as_ref().map_or((0, 0), |entry| (entry.flags, entry.flags_extended));
        let submodule =
            head.is_some_and(|(_, mode)| mode == GITLINK) || entry.as_ref().is_some_and(|entry| entry.mode == GITLINK);
        if flags.1 & INTENT_TO_ADD != 0 {
            refused_files
                .cannot(format!("{path} was added with intent to add, and its content is in no commit and no index"));
        } else if flags.0 & ASSUME_UNCHANGED != 0 || flags.1 & SKIP_WORKTREE != 0 {
            refused_files
                .cannot(format!("{path} is marked assume-unchanged or skip-worktree, which Git treats in its own way"));
        } else if submodule {
            refused_files.cannot(format!("{path} is a submodule"));
        } else if !sparse.contains(path.as_bytes()) {
            refused_files.cannot(format!("{path} is outside the sparse checkout"));
        }
        let look = if *on_disk {
            Look::at(workdir, path).with_digest_when_young(workdir, path, begun)?
        } else {
            Look::NOTHING
        };
        if look.seen.kind == Kind::Unreadable {
            refused_files.add(format!("{path} cannot be looked at"));
        }
        if let (Kind::File, Ok(meta)) = (look.seen.kind, std::fs::symlink_metadata(workdir.join(path)))
            && !meta.is_file()
        {
            refused_files.cannot(format!("{path} is not a regular file or a link"));
        }
        items.push(Item { path: path.clone(), on_disk: *on_disk, head, index: entry, look });
    }
    refuse_other_spellings(repo, workdir, index, &items, list, refused_files);
    Ok(items)
}

/// A new file that is a tracked file under another spelling is not a new one, and to delete it would delete that.
fn refuse_other_spellings(
    repo: &Repository,
    workdir: &Path,
    index: &Index,
    items: &[Item],
    list: DiscardList,
    refused_files: &mut Refused,
) {
    let new: Vec<&str> = items
        .iter()
        .filter(|item| item.is_deleted(list) && item.index.is_none() && item.head.is_none())
        .map(|item| item.path.as_str())
        .collect();
    match crate::same_names::tracked_otherwise(repo, workdir, &new, index) {
        Ok(spelled) => {
            for (new, known) in spelled {
                refused_files.cannot(format!(
                    "'{new}' is listed as a new file, and on this disk it is the tracked file '{known}' under another \
                     spelling"
                ));
            }
        }
        Err(path) => refused_files
            .cannot(format!("the disk does not say whether '{path}' is a tracked file under another spelling")),
    }
}

/// Whether a copy can be kept of what a discard of `items` throws away.
fn cannot_keep(head: Option<Oid>, items: &[Item], list: DiscardList) -> Option<CannotKeep> {
    if head.is_none() {
        return Some(CannotKeep::NoCommit);
    }
    let new: u64 =
        items.iter().filter(|item| item.head.is_none() && item.is_deleted(list)).map(|item| item.look.seen.len).sum();
    (new > COPY_LIMIT).then_some(CannotKeep::TooLarge)
}

fn index_of(repo: &Repository) -> Result<Index> {
    let index = native_write::index_on_disk(repo)?;
    if index.has_conflicts() {
        return Err(git_error("fatal: there are conflicts. Resolve them first; nothing was changed", 1));
    }
    Ok(index)
}

/// The tree `base` with each of `updates`: a file as given, or gone. What `base` has in the place of one of them goes, and in
/// that of a file of `places`: a file where it needs a folder, a folder where it is a file.
fn tree_with(
    repo: &Repository,
    base: Option<Oid>,
    places: &[&str],
    updates: &[(&str, Option<(Oid, u32)>)],
) -> Result<Oid> {
    let fatal = |error: git2::Error| native_write::fatal(&error);
    let mut tree = match base {
        Some(id) => id,
        None => repo.treebuilder(None).and_then(|builder| builder.write()).map_err(fatal)?,
    };
    // (what goes first: a file can take the place of a folder, and the reverse)
    for removing in [true, false] {
        let found = repo.find_tree(tree).map_err(fatal)?;
        let mut update = git2::build::TreeUpdateBuilder::new();
        let mut paths = TreePaths::of(repo, tree).map_err(fatal)?;
        let mut any = false;
        let is = |there: Option<(Oid, u32)>, folder: bool| there.is_some_and(|(_, mode)| (mode == FOLDER) == folder);
        if removing {
            let mut going: BTreeSet<&str> = BTreeSet::new();
            let places = places.iter().map(|path| (*path, true));
            for (path, stands) in places.chain(updates.iter().map(|(path, content)| (*path, content.is_some()))) {
                let is_there = is(paths.get(path).map_err(fatal)?, stands);
                if is_there {
                    going.insert(path);
                }
                for above in folders_above(path).filter(|_| stands) {
                    if is(paths.get(above).map_err(fatal)?, false) {
                        going.insert(above);
                    }
                }
            }
            // (what is below a folder that goes is gone with it)
            for path in going.iter().filter(|path| !folders_above(path).any(|above| going.contains(above))) {
                update.remove(*path).map_err(fatal)?;
                any = true;
            }
        } else {
            for (path, content) in updates {
                if let Some((id, mode)) = content
                    && paths.get(path).map_err(fatal)? != Some((*id, *mode))
                {
                    update.upsert(*path, *id, file_mode(*mode)).map_err(fatal)?;
                    any = true;
                }
            }
        }
        if any {
            tree = update.create_updated(repo, &found).map_err(fatal)?;
        }
    }
    Ok(tree)
}

fn file_mode(mode: u32) -> git2::FileMode {
    match mode {
        0o100755 => git2::FileMode::BlobExecutable,
        SYMLINK => git2::FileMode::Link,
        GITLINK => git2::FileMode::Commit,
        _ => git2::FileMode::Blob,
    }
}

/// The files of `seen` that are no longer what was seen there, in their order. Several threads ask.
fn changed_since(workdir: &Path, seen: Vec<(String, Look)>, cancel: &Cancel) -> Result<Vec<String>> {
    let (folder, asking) = (workdir.to_path_buf(), cancel.clone());
    let changed = move |(): &mut (), (path, look): &(String, Look)| -> Result<Option<String>> {
        asking.check()?;
        Ok((!look.holds(&folder, path)).then(|| path.clone()))
    };
    look_at_many(MANY_READS, &Arc::new(seen), 16, || (), changed).filter_map(Result::transpose).collect()
}

/// What the disk has of `items`, to be asked again.
fn seen_on_disk<'a>(items: impl IntoIterator<Item = &'a Item>) -> Vec<(String, Look)> {
    items.into_iter().filter(|item| item.on_disk).map(|item| (item.path.clone(), item.look)).collect()
}

/// The digests of the files that were written so shortly before that their times cannot tell the next write.
fn digests(items: &[Item]) -> HashMap<String, u64> {
    items.iter().filter_map(|item| Some((item.path.clone(), item.look.digest?))).collect()
}

/// From so many files on, their bytes are read with helpers from the start ([`look_at_many`]).
const MANY_READS: usize = 32;

/// What the file at `path` is to the content `work`. A file that is larger than what is read whole is only asked whether
/// it is the content itself.
fn form_of(path: &Path, name: &str, work: Oid) -> Result<BytesOf> {
    let fatal = |error: git2::Error| native_write::fatal(&error);
    let file = crate::plain_file::open(path).map_err(|error| unreadable(name, &error))?;
    let length = file.metadata().map_err(|error| unreadable(name, &error))?.len();
    if length <= crate::plain_file::HELD {
        let bytes = crate::plain_file::content(file, length).map_err(|error| unreadable(name, &error))?;
        return bytes_of_content(&bytes, work).map_err(fatal);
    }
    let id = Format::of_id(work).hash_open(git2::ObjectType::Blob, file, path).map_err(fatal)?;
    Ok(if id == work { BytesOf::Content } else { BytesOf::Other })
}

/// The bytes of each file that has a content in `work`, as Undo gives them back. They are read and compared by several
/// threads; what has to be stored is stored by this one, in the order of the files.
fn bytes_of(
    repo: &Repository,
    workdir: &Path,
    items: &[Item],
    work: &[Option<(Oid, u32)>],
    stored_large: bool,
    cancel: &Cancel,
) -> Result<Vec<Option<Raw>>> {
    let asked: Vec<(usize, String, Oid)> = items
        .iter()
        .zip(work)
        .enumerate()
        .filter(|(_, (item, _))| item.on_disk && item.look.seen.kind == Kind::File)
        .filter_map(|(at, (item, work))| work.map(|work| (at, item.path.clone(), work.0)))
        .collect();
    let asked = Arc::new(asked);
    let (folder, asking) = (workdir.to_path_buf(), cancel.clone());
    let forms = look_at_many(
        MANY_READS,
        &asked,
        16,
        || (),
        move |(), (_, name, work)| {
            asking.check()?;
            form_of(&folder.join(name), name, *work)
        },
    );
    let fatal = |error: git2::Error| native_write::fatal(&error);
    let mut raw = vec![None; items.len()];
    for ((at, name, work), form) in asked.iter().zip(forms) {
        raw[*at] = Some(match form? {
            BytesOf::Content => Raw::Object(*work),
            BytesOf::ContentWithCrs => Raw::WithCrs,
            BytesOf::Other => {
                let path = workdir.join(name);
                let odb = repo.odb().map_err(fatal)?;
                let is_large = stored_large && {
                    let blob = native_write::find_blob(&odb, *work).map_err(fatal)?;
                    let length = std::fs::symlink_metadata(&path).map_err(|error| unreadable(name, &error))?.len();
                    crate::lfs::pointer::decode(blob.data()).is_some_and(|pointer| pointer.size == length)
                };
                if is_large { Raw::Lfs } else { Raw::Object(raw_blob(repo, &path, name)?) }
            }
        });
    }
    Ok(raw)
}

/// The bytes of the file as they are, as an object: no filter, no line ends.
fn raw_blob(repo: &Repository, path: &Path, name: &str) -> Result<Oid> {
    let mut file = crate::plain_file::open(path).map_err(|error| unreadable(name, &error))?;
    let mut writer = repo.blob_writer(None).map_err(|error| native_write::fatal(&error))?;
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer).map_err(|error| unreadable(name, &error))?;
        if count == 0 {
            break;
        }
        writer.write_all(&buffer[..count]).map_err(|error| unreadable(name, &error))?;
    }
    writer.commit().map_err(|error| native_write::fatal(&error))
}

/// The abbreviation of HEAD for the messages of the copy's commits.
fn short_of(git: &Git, location: &RepositoryLocation, head: Oid) -> String {
    let (found, _) = git.engine().abbreviations.cached_with_doubling(&location.common_directory, Format::of_id(head));
    found
        .ok()
        .and_then(|found| crate::patchformat::abbreviate(&location.common_directory, &found.1, head, found.0))
        .unwrap_or_else(|| head.to_string().chars().take(7).collect())
}

/// "notes.txt was discarded", "main.rs and 2 more were discarded".
fn were_discarded(items: &[Item]) -> String {
    let mut chosen = items.iter().filter(|item| item.on_disk);
    let first = chosen.next().map_or("", |item| item.path.as_str());
    match chosen.count() {
        0 => format!("{first} was discarded"),
        more => format!("{first} and {more} more were discarded"),
    }
}

/// The commits of the copy. Nothing names them yet: a kill leaves them unreachable.
#[allow(clippy::too_many_arguments)]
fn copy_commits(
    git: &Git,
    location: &RepositoryLocation,
    repo: &Repository,
    (head, state): (Oid, &HeadState),
    items: &[Item],
    work: &[Option<(Oid, u32)>],
    list: DiscardList,
    message: &str,
) -> Result<(Oid, String, String)> {
    let fatal = |error: git2::Error| native_write::fatal(&error);
    let head_commit = repo.find_commit(head).map_err(fatal)?;
    let head_tree = head_commit.tree_id();
    let branch = match state {
        HeadState::Branch { name, .. } => name.clone(),
        HeadState::Detached(_) => "(no branch)".to_string(),
    };
    let head_message = head_commit.message().map_err(|_| refused(OP, "HEAD's message is not text".to_string()))?;
    let place = format!("{branch}: {} {}", short_of(git, location, head), subject_of(head_message));
    let config = repo.config().map_err(fatal)?;
    let author = identity::signature(git, Role::Author, &stash_ident(git, &config, Role::Author)?)?;
    let committer = identity::signature(git, Role::Committer, &stash_ident(git, &config, Role::Committer)?)?;
    let commit = |tree: Oid, parents: &[Oid], text: &str| -> Result<Oid> {
        let tree = repo.find_tree(tree).map_err(fatal)?;
        let parents: Vec<git2::Commit<'_>> =
            parents.iter().map(|id| repo.find_commit(*id)).collect::<std::result::Result<_, _>>().map_err(fatal)?;
        let parents: Vec<&git2::Commit<'_>> = parents.iter().collect();
        repo.commit(None, &author, &committer, text, &tree, &parents).map_err(fatal)
    };
    let pairs = || items.iter().zip(work);
    // What HEAD has where a chosen file stands was deleted, staged or not, and was not chosen (or is among `items`): a file with
    // the name of its folder, or a folder with its name. It is in no part of the stash. Git does not show one that has both,
    // and the deletion would be a change of the stash, and in the way when it is applied.
    let places: Vec<&str> = pairs()
        .filter(|(item, work)| item.index.is_some() || work.is_some())
        .map(|(item, _)| item.path.as_str())
        .collect();
    let left: Vec<_> = items.iter().map(|item| (item.path.as_str(), item.target(list))).collect();
    let staged: Vec<_> = items.iter().map(|item| (item.path.as_str(), item.staged())).collect();
    let base_tree = tree_with(repo, Some(head_tree), &places, &left)?;
    let index_tree = tree_with(repo, Some(head_tree), &places, &staged)?;
    // A file that HEAD has and that was only taken out of the index (`git rm --cached`) goes into the stash's working
    // tree where the discard writes it back, not among the untracked files: Git cannot apply a stash that holds it
    // there over the file that is back.
    let in_working = |item: &Item| item.index.is_some() || (list == DiscardList::Staged && item.head.is_some());
    let working: Vec<(&str, Option<(Oid, u32)>)> = pairs()
        .filter(|(item, _)| item.on_disk && in_working(item))
        .map(|(item, work)| (item.path.as_str(), *work))
        .collect();
    let work_tree = tree_with(repo, Some(index_tree), &[], &working)?;
    let untracked: Vec<(&str, Option<(Oid, u32)>)> = pairs()
        .filter(|(item, work)| item.on_disk && !in_working(item) && work.is_some())
        .map(|(item, work)| (item.path.as_str(), *work))
        .collect();
    // the state the discard leaves of these files and their places: HEAD, or HEAD with what stays staged
    let base = if base_tree == head_tree {
        head
    } else {
        commit(base_tree, &[head], &format!("Staged when {}\n", were_discarded(items)))?
    };
    let index_commit = commit(index_tree, &[base], &format!("index on {place}\n"))?;
    let mut parents = vec![base, index_commit];
    if !untracked.is_empty() {
        let tree = tree_with(repo, None, &[], &untracked)?;
        parents.push(commit(tree, &[], &format!("untracked files on {place}\n"))?);
    }
    let stash_message = format!("On {branch}: {message}");
    let work_commit = commit(work_tree, &parents, &stash_message)?;
    Ok((work_commit, stash_message, log_identity(&committer)))
}

/// Entries of the index that staging `paths` would push out of it: a file where one of them needs a folder, or the
/// files of a folder that one of them replaces.
fn pushed_out(index: &Index, paths: &[&str]) -> Vec<Entry> {
    if paths.is_empty() {
        return Vec::new();
    }
    let files: HashSet<&[u8]> = paths.iter().map(|path| path.as_bytes()).collect();
    let folders: HashSet<&[u8]> = paths.iter().flat_map(|path| folders_above(path)).map(str::as_bytes).collect();
    index
        .iter()
        .filter(|entry| {
            let path = entry.path.as_slice();
            folders.contains(path)
                || path.iter().enumerate().any(|(at, byte)| *byte == b'/' && files.contains(&path[..at]))
        })
        .map(|entry| Entry::of(&entry))
        .collect()
}

fn is_attribute_file(path: &str) -> bool {
    path == ".gitattributes" || path.ends_with("/.gitattributes")
}

/// Puts the working files of `items` into the transaction's index as `git add` would, for the copy and for the proof
/// of the move (which then holds each file against what is read here). The answers are in the order of `items`; a file of
/// `left_out` is not read and has none.
fn stage_working(
    git: &Git,
    txn: &mut IndexTxn,
    operation: &str,
    (items, left_out): (&[Item], &HashSet<&str>),
    storing: &Storing,
    cancel: &Cancel,
) -> Result<Vec<Option<(Oid, u32)>>> {
    let present = |item: &&Item| item.on_disk && item.look.is_file_or_link() && !left_out.contains(item.path.as_str());
    let gone: Vec<&str> = items
        .iter()
        .filter(|item| item.on_disk && item.index.is_some() && !item.look.is_file_or_link())
        .map(|item| item.path.as_str())
        .collect();
    for path in &gone {
        txn.stage_delete(path).map_err(|error| native_write::fatal(&error))?;
    }
    let tracked: Vec<&str> =
        items.iter().filter(present).filter(|item| item.index.is_some()).map(|item| item.path.as_str()).collect();
    let new: Vec<&str> =
        items.iter().filter(present).filter(|item| item.index.is_none()).map(|item| item.path.as_str()).collect();
    let attributes: Vec<&str> = gone.iter().copied().filter(|path| is_attribute_file(path)).collect();
    if !new.is_empty() {
        txn.check_paths(git, operation, &new, StashRules::None, cancel)?;
    }
    txn.stage_paths_with(git, operation, &tracked, StashRules::IndexWithout(&attributes), storing, cancel)?;
    txn.stage_paths_with(git, operation, &new, StashRules::None, storing, cancel)?;
    items
        .iter()
        .map(|item| {
            if !present(&item) {
                return Ok(None);
            }
            match Entry::at(&txn.index, &item.path) {
                Some(entry) => Ok(Some(entry.content())),
                None => Err(nothing_changed(format!("{} could not be read", item.path))),
            }
        })
        .collect()
}

impl Git {
    /// What a discard of `files`, chosen in `list`, would do, for the question before it: read it when the question
    /// opens. A file that cannot be discarded is refused here, with the reason.
    pub fn discard_preview(
        &self,
        location: &RepositoryLocation,
        files: &[Listed],
        list: DiscardList,
    ) -> Result<DiscardPreview> {
        // (a repository in which the write is not made: the question says that, not what the status says of it. A
        // reftable is left to the write, so that the preview stays a read there.)
        if !crate::ref_store::has_tables(&location.common_directory) {
            self.check_write(location, WriteKind::Discard)?;
        }
        let repo = open_to_read(self, location, OP, &Cancel::new())?;
        let workdir = workdir_of(location);
        let mut refused_files = Refused::default();
        let paths = chosen(self, location, files, list, &mut refused_files)?;
        let (head, _) = head_of(&repo)?;
        let index = index_of(&repo)?;
        let items = items_of(&repo, &workdir, &index, head, &paths, list, &mut refused_files)?;
        refuse_what_is_in_the_way(&workdir, &index, &items, list, &mut refused_files)?;
        refused_files.check(OP)?;
        let deletes = items.iter().filter(|item| item.is_deleted(list)).map(|item| item.path.clone()).collect();
        let restores = items
            .iter()
            .filter(|item| item.on_disk && item.target(list).is_some())
            .map(|item| item.path.clone())
            .collect();
        let cannot_keep = cannot_keep(head, &items, list);
        Ok(DiscardPreview { list, deletes, restores, cannot_keep, head, items })
    }

    /// Discards what `preview` showed. See the module's words for what is refused and in which order things happen.
    pub fn discard(
        &self,
        location: &RepositoryLocation,
        preview: &DiscardPreview,
        keep: &Keep,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<Discarded> {
        self.in_write_lock(location, WriteKind::Discard, cancel, None, || {
            discard(self, location, preview, keep, progress, cancel)
        })
    }

    /// Puts back what `discarded` threw away: the files, their staged state and their bits, only where the file and its
    /// entry are still what the discard left. Else it names them and changes nothing, and the copy stays in the stash
    /// list. After a full Undo the copy is dropped. The answer holds notices.
    pub fn undo_discard(
        &self,
        location: &RepositoryLocation,
        discarded: &Discarded,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<Vec<String>> {
        self.in_write_lock(location, WriteKind::UndoDiscard, cancel, None, || {
            undo(self, location, discarded, progress, cancel)
        })
    }
}

fn discard(
    git: &Git,
    location: &RepositoryLocation,
    preview: &DiscardPreview,
    keep: &Keep,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
) -> Result<Discarded> {
    cancel.check()?;
    let list = preview.list;
    let repo = open(git, location, OP, cancel)?;
    let workdir = workdir_of(location);
    let (head, state) = head_of(&repo)?;
    if head != preview.head {
        return Err(nothing_changed("HEAD moved since the files were read"));
    }
    let items = &preview.items;
    match (keep, cannot_keep(head, items, list)) {
        (Keep::Nothing, None) => return Err(refused(OP, "a copy of these files can be kept".to_string())),
        (Keep::AsStash(_), Some(CannotKeep::NoCommit)) => {
            return Err(git_error("You do not have the initial commit yet", 1));
        }
        _ => {}
    }
    let copies = matches!(keep, Keep::AsStash(_));
    let mut hooks = HookSet::locate(git, &repo, OP)?;
    let mut names = vec!["post-index-change", "post-checkout"];
    if copies {
        names.push("reference-transaction");
    }
    hooks.ensure_runnable(OP, &names)?;
    if copies && crate::ref_store::has_tables(&location.common_directory) {
        return Err(refused(OP, "the repository uses the reftable format".to_string()));
    }
    cancel.check()?;

    let mut txn = IndexTxn::begin_in(&repo, OP, None)?;
    if txn.index.has_conflicts() {
        return Err(git_error("fatal: there are conflicts. Resolve them first; nothing was changed", 1));
    }
    let mut refused_files = Refused::default();
    let changed: HashSet<String> = changed_since(&workdir, seen_on_disk(items), cancel)?.into_iter().collect();
    for item in items {
        let now = Entry::at(&txn.index, &item.path);
        let same = match (&now, &item.index) {
            (Some(now), Some(then)) => now.content() == then.content() && now.marks() == then.marks(),
            (None, None) => true,
            _ => false,
        };
        if !same || changed.contains(&item.path) {
            refused_files.changed(&item.path);
        }
    }
    refuse_what_is_in_the_way(&workdir, &txn.index, items, list, &mut refused_files)?;
    refuse_other_spellings(&txn.repo, &workdir, &txn.index, items, list, &mut refused_files);
    refused_files.check(OP)?;

    let originals: Vec<Option<Entry>> = items.iter().map(|item| Entry::at(&txn.index, &item.path)).collect();
    let only_deleted = if copies { HashSet::new() } else { only_deleted(items, list) };
    let new: Vec<&str> = items
        .iter()
        .filter(|item| item.on_disk && item.index.is_none())
        .map(|item| item.path.as_str())
        .filter(|path| !only_deleted.contains(path))
        .collect();
    let chosen_paths: HashSet<&[u8]> = items.iter().map(|item| item.path.as_bytes()).collect();
    let mut set_aside = pushed_out(&txn.index, &new);
    set_aside.retain(|entry| !chosen_paths.contains(entry.path.as_slice()));

    // everything the copy holds is flushed once, before its reference names it
    let batch = native_write::flush::batch(&txn.repo);
    let reading = crate::lfs::store::Reading::new(cancel);
    let storing = Storing { takes_extended: false, ..Storing::new(&reading, progress) };
    step("discard:read")?;
    let work = stage_working(git, &mut txn, OP, (items, &only_deleted), &storing, cancel)?;
    let mut deletes: Vec<(String, Seen)> = Vec::new();
    for path in items.iter().map(|item| item.path.as_str()).filter(|path| only_deleted.contains(path)) {
        let full = workdir.join(path);
        let looked = worktree_writer::look_once(&full, true);
        let held = match looked.replace {
            Replace::Can => None,
            Replace::Held => Some(worktree_writer::HELD_OPEN.to_string()),
            Replace::Ask => worktree_writer::can_replace(&full).err(),
        };
        if let Some(why) = held {
            refused_files.cannot(format!("{path} cannot be deleted ({why})"));
        }
        deletes.push((path.to_string(), looked.seen));
    }
    // (what was staged is what was seen only if no file was written meanwhile)
    for path in changed_since(&workdir, seen_on_disk(items), cancel)? {
        refused_files.changed(&path);
    }
    refused_files.check(OP)?;
    // the bytes as they are, for Undo
    let raw = if copies {
        bytes_of(&txn.repo, &workdir, items, &work, storing.is_used.get(), cancel)?
    } else {
        vec![None; items.len()]
    };
    let mut moves: Vec<Change> = Vec::new();
    {
        // (a file can have the content it goes back to and not be what a checkout writes for it: Git calls it changed for
        // other line ends when they make another size. One that is that already is not written, unless the rules change too)
        let same_rules = !items.iter().any(|item| is_attribute_file(&item.path));
        let written = std::cell::OnceCell::new();
        for (item, work) in items.iter().zip(&work).filter(|(item, _)| item.on_disk) {
            let target = item.target(list);
            if *work == target {
                let Some(content) = target else { continue };
                if written.get().is_none() {
                    let rules = AsWritten::by(ReadOrder::IndexThenFile, git, &txn.repo, &txn.index, OP, cancel)?;
                    let _ = written.set(rules);
                }
                if same_rules && written.get().expect("just made").is_exactly(&item.path, content)? {
                    continue;
                }
            }
            moves.push(Change { path: item.path.clone(), old: *work, new: target });
        }
    }
    let request = MoveRequest { git, location, operation: OP, wording: WORDING, changes: &moves, reading };
    let token = prove_move_across(&request, &txn.repo, &txn.index, None)?;
    // `git clean` leaves the folder of a file that is named to it; `git restore` takes the folders it empties
    let token = if list == DiscardList::Unstaged { token.keeping_emptied_folders() } else { token };
    let token = token.deleting(deletes, Format::of(&txn.repo).map_err(|error| native_write::fatal(&error))?.zero());
    let token = token.knowing(digests(items));
    let copy = match keep {
        Keep::AsStash(message) => {
            let head = head.expect("checked: a copy needs a commit");
            step("discard:objects")?;
            Some(copy_commits(git, location, &txn.repo, (head, &state), items, &work, list, message)?)
        }
        Keep::Nothing => None,
    };
    batch.finish()?;
    step("discard:proved")?;
    cancel.check()?;

    if let Some((id, message, who)) = &copy {
        step("discard:ref")?;
        let expected = match txn.repo.refname_to_id("refs/stash") {
            Ok(id) => Some(id),
            Err(error) if error.code() == git2::ErrorCode::NotFound => None,
            Err(error) => return Err(nothing_changed(format!("cannot read refs/stash: {}", error.message()))),
        };
        stash_log::push_entry(&location.common_directory, expected, *id, who, message, (&mut hooks, cancel))?;
    }
    let copy = copy.map(|(id, message, _)| (id, message));
    // while nothing of the working folder changed, the entry goes again
    let taken_back = |error: anyhow::Error| -> anyhow::Error {
        let Some((id, _)) = &copy else { return error };
        match stash_log::drop_entry(git, location, 0, &id.to_string(), &Cancel::new()) {
            Ok(true) => error,
            Ok(false) => error.context("The copy is in the stash list; the files were not changed."),
            Err(why) => {
                error.context(format!("The copy stays in the stash list ({why:#}); the files were not changed."))
            }
        }
    };
    let kept = || match &copy {
        Some((_, message)) => format!("The copy is in the stash list: \"{message}\"."),
        None => "No copy was kept.".to_string(),
    };

    if let Err(error) = step("discard:files") {
        return Err(taken_back(error));
    }
    let applied = match txn.move_files(token, None) {
        Ok(applied) => applied,
        Err(stopped) => {
            if stopped.changed {
                // (the other reasons do not tell what to do: after a cancel nothing is to be fixed, and where the working
                // folder was replaced by another one, the list shows files that nobody chose)
                let next = if stopped.disk_full {
                    format!(" {NEXT_STEP}")
                } else if stopped.unreadable {
                    format!(" {WITHOUT_IT} {LOOK_FOR_DAMAGE}.")
                } else {
                    String::new()
                };
                return Err(partial_error(OP, format!("{}. {}{next}", stopped.cause, kept())));
            }
            return Err(taken_back(stopped.unchanged(nothing_changed(&stopped.cause))));
        }
    };
    txn.mark_fresh(applied.written.iter().cloned());

    // what was done: a file the writer left as it was keeps its entry
    let written: HashSet<&[u8]> = applied.written.iter().map(Vec::as_slice).collect();
    let moved: HashSet<&str> = moves.iter().map(|change| change.path.as_str()).collect();
    let done: Vec<bool> = items
        .iter()
        .map(|item| {
            if !moved.contains(item.path.as_str()) && !only_deleted.contains(item.path.as_str()) {
                return true;
            }
            match item.target(list) {
                Some(_) => written.contains(item.path.as_bytes()),
                None => !Look::at(&workdir, &item.path).is_file_or_link(),
            }
        })
        .collect();
    let saved = failpoint("discard:index").map_err(|error| error.to_string()).and_then(|()| {
        txn.without_repository(|index| {
            for ((item, original), done) in items.iter().zip(&originals).zip(&done) {
                let path = Path::new(&item.path);
                let wanted = if *done { item.target(list) } else { original.as_ref().map(Entry::content) };
                let now = Entry::at(index, &item.path);
                // (an entry that knows its file: the move wrote the file, or it was what a checkout writes already and was staged
                // above. The entry it had can have another size, by which Git calls the file changed)
                let knows =
                    written.contains(item.path.as_bytes()) || (item.on_disk && !moved.contains(item.path.as_str()));
                if *done && now.as_ref().map(Entry::content) == wanted && knows {
                    continue;
                }
                match (wanted, original) {
                    (Some(content), Some(original)) if content == original.content() => index.add(&original.entry())?,
                    (Some((id, mode)), _) => index.add(&entry_of(&item.path, id, mode))?,
                    (None, _) if now.is_some() => index.remove(path, 0)?,
                    (None, _) => {}
                }
            }
            set_aside.iter().try_for_each(|entry| index.add(&entry.entry()))
        })
        .map_err(|error| error.message().to_string())?;
        txn.commit_if_changed().map(|_| ()).map_err(|error| error.message().to_string())
    });
    if let Err(cause) = saved {
        return Err(partial_error(OP, format!("The index could not be saved ({cause}). {} {NEXT_STEP}", kept())));
    }
    // (it is over, also where a file was left: the record is for a move that stopped)
    worktree_writer::forget_record(location.git_directory.as_path());
    native_write::hooks::index_changed(&mut hooks, true);

    let mut discarded = Discarded {
        copy: copy.as_ref().map(|(id, _)| id.to_string()),
        restored: Vec::new(),
        deleted: Vec::new(),
        left: Vec::new(),
        notices: applied.notices.clone(),
        undo: Vec::new(),
        alone: Vec::new(),
        head,
    };
    let mut gone: Vec<&str> = Vec::new();
    for (at, (item, done)) in items.iter().zip(&done).enumerate() {
        if !done && item.on_disk {
            // (the file was deleted, and a new one was there before the look at the end)
            let named = format!("{} ", item.path);
            if !discarded.notices.iter().any(|notice| notice.starts_with(&named)) {
                let notice = format!("{} was saved again while {}, and that file stays", item.path, WORDING.during);
                discarded.notices.push(notice);
            }
            discarded.left.push(item.path.clone());
        }
        // (the old file went and the new one could not be written)
        let is_gone = !done && item.look.is_file_or_link() && Look::at(&workdir, &item.path).seen.kind == Kind::Missing;
        if !done && !is_gone {
            if item.look.is_file_or_link() {
                discarded.alone.push((item.path.clone(), item.look));
            }
            continue;
        }
        if is_gone {
            gone.push(&item.path);
        }
        if *done && item.on_disk {
            match item.target(list) {
                Some(_) => discarded.restored.push(item.path.clone()),
                None if item.look.is_file_or_link() => discarded.deleted.push(item.path.clone()),
                None => {}
            }
        }
        let before = originals[at].clone();
        let (after, left) = match is_gone {
            true => (before.as_ref().map(Entry::content), None),
            false => (item.target(list), item.target(list)),
        };
        discarded.undo.push(Undo {
            path: item.path.clone(),
            on_disk: item.on_disk,
            before,
            after,
            left,
            work: work[at],
            raw: raw[at],
            permissions: item.look.permissions,
        });
    }
    if !gone.is_empty() && discarded.copy.is_some() {
        discarded
            .notices
            .push(format!("The copy in the stash list has {} as it was; Undo brings it back.", named(&gone)));
    }
    // as `git restore` does: the hook is told once, after the files. What takes a staged new file away is `git restore` too;
    // a new file that is not staged goes by `git clean`, and one without a commit by `git rm`, which have no hook
    let is_restore = !discarded.restored.is_empty() || (list == DiscardList::Staged && head.is_some());
    if is_restore {
        let commit =
            head.map_or_else(|| Format::of(&repo).unwrap_or(Format::Sha1).zero_hex().to_string(), |id| id.to_string());
        let arguments = [commit.clone(), commit, "0".to_string()];
        match hooks.run("post-checkout", &arguments, None, &[], Strength::Reports, &Cancel::new()) {
            Ok(Some(run)) if run.code != 0 => discarded.notices.push(format!(
                "The files were discarded, but the post-checkout hook failed.\n{}",
                run.output.trim_end()
            )),
            Ok(_) => {}
            Err(error) => discarded.notices.push(format!("The files were discarded, but {error}")),
        }
    }
    Ok(discarded)
}

/// Asks whether files are what a checkout writes for an entry, by the rules of the index first, as a checkout reads them, and
/// by those of the working files.
struct Written<'a>([AsWritten<'a>; 2]);

impl<'a> Written<'a> {
    fn new(git: &Git, repo: &'a Repository, index: &'a Index, cancel: &Cancel) -> Result<Written<'a>> {
        let by = |order| AsWritten::by(order, git, repo, index, UNDO, cancel);
        Ok(Written([by(ReadOrder::IndexThenFile)?, by(ReadOrder::FileThenIndex)?]))
    }

    fn holds(&self, path: &str, content: (Oid, u32)) -> Result<bool> {
        Ok(self.0[0].holds(path, content)? || self.0[1].holds(path, content)?)
    }
}

/// Whether `look` is what the discard left at the path of `record`: a file whose content the repository has, or no file.
fn is_as_left(record: &Undo, look: &Look, written: &Written<'_>, settings: Settings) -> Result<bool> {
    match content_left(record, look, settings) {
        Ok(content) => written.holds(&record.path, content),
        Err(answer) => Ok(answer),
    }
}

/// The content that [`is_as_left`] asks the file for, or its answer where there is none to ask for.
fn content_left(record: &Undo, look: &Look, settings: Settings) -> std::result::Result<(Oid, u32), bool> {
    let Some((id, mode)) = record.left else {
        return Err(matches!(look.seen.kind, Kind::Missing | Kind::Dir));
    };
    let is_link = mode == SYMLINK && settings.symlinks;
    let same_bit =
        !cfg!(unix) || !settings.filemode || is_link || (mode & 0o100 != 0) == (look.permissions & 0o100 != 0);
    let kind = if is_link { Kind::Link } else { Kind::File };
    if look.seen.kind == kind && same_bit { Ok((id, mode)) } else { Err(false) }
}

/// From so many files on, helpers may compare them: each needs an object store of its own, which has to pay first.
/// Measured on Linux; on Windows, where every look opens its file, the number is still to be measured.
const MANY_COMPARES: usize = if cfg!(windows) { 32 } else { 600 };

/// What a thread needs to hold one file against what the first rules write for it.
struct Compared {
    path: String,
    content: (Oid, u32),
    plans: Vec<Plan>,
}

/// The paths of the files that staging made another object of than the discard left, and whose content is not what it left.
fn not_as_left_any_more<'a>(
    git: &Git,
    txn: &IndexTxn,
    (undo, items): (&'a [Undo], &[Item]),
    now: &[Option<(Oid, u32)>],
    settings: Settings,
    cancel: &Cancel,
) -> Result<Vec<&'a str>> {
    let mut written = None;
    let mut others = Vec::new();
    for ((record, item), now) in undo.iter().zip(items).zip(now) {
        if !record.on_disk || now.is_none() || record.left.is_none() || *now == record.left {
            continue;
        }
        cancel.check()?;
        if written.is_none() {
            written = Some(Written::new(git, &txn.repo, &txn.index, cancel)?);
        }
        let written = written.as_ref().expect("made above");
        if !is_as_left(record, &item.look, written, settings)? {
            others.push(record.path.as_str());
        }
    }
    Ok(others)
}

/// For each record, whether the file is plainly what the discard left: what the first rules write for that content.
/// The files are read and compared by several threads; the rules are asked on the calling thread. No program runs on
/// any of them: [`AsWritten::plans`] has no filter (a file that names one has the stored text alone). False says nothing:
/// [`is_as_left`] asks the rest (the second rules, Git LFS, and whatever is not a content to compare).
fn plainly_as_left(
    repo: &Repository,
    workdir: &Path,
    written: &Written<'_>,
    (undo, items): (&[Undo], &[Item]),
    settings: Settings,
    cancel: &Cancel,
) -> Result<Vec<bool>> {
    // (with fewer, the object store and the settings that a thread needs cost more than the threads save)
    if undo.len() < MANY_COMPARES {
        return Ok(vec![false; undo.len()]);
    }
    let config = repo.config().and_then(|mut config| config.snapshot()).map_err(|error| native_write::fatal(&error))?;
    let converter =
        Converter::from_config(&config).map_err(|reason| unsupported_error(UNDO.to_string(), reason.to_string()))?;
    let asked: Vec<Option<Compared>> = undo
        .iter()
        .zip(items)
        .map(|(record, item)| {
            if !record.on_disk || item.staged() != record.after {
                return None;
            }
            let content = content_left(record, &item.look, settings).ok().filter(|content| content.1 != GITLINK)?;
            Some(Compared { path: record.path.clone(), content, plans: written.0[0].plans(&record.path, content.1) })
        })
        .collect();
    let (workdir, objects, asking) = (workdir.to_path_buf(), Objects::of(repo), cancel.clone());
    let holds = move |odb: &mut Option<git2::Odb<'static>>, asked: &Option<Compared>| -> Result<bool> {
        asking.check()?;
        let (Some(odb), Some(Compared { path, content: (id, mode), plans })) = (odb, asked) else { return Ok(false) };
        // (a large one is left for the calling thread, which holds one at a time)
        if !odb.read_header(*id).is_ok_and(|(size, _)| size as u64 <= crate::plain_file::HELD) {
            return Ok(false);
        }
        Ok(plans.iter().any(|plan| {
            expected_bytes(odb, &converter, *plan, *id, *mode)
                .is_some_and(|bytes| disk_holds(&workdir, path, &bytes, settings.symlinks, *mode))
        }))
    };
    // (no helper from the start: each one opens an object store, which has to pay first)
    look_at_many(usize::MAX, &Arc::new(asked), 16, move || objects.open().ok(), holds).collect()
}

/// The object that has the bytes a file had, or that they are made of, and whether a CR is put before every LF. None:
/// Undo writes no bytes of its own there.
fn bytes_from(record: &Undo) -> Option<(Oid, bool)> {
    match record.raw {
        Some(Raw::Object(id)) => Some((id, false)),
        Some(Raw::WithCrs) => record.work.map(|work| (work.0, true)),
        Some(Raw::Lfs) | None => None,
    }
}

/// What [`are_given_back`] asks of one file.
struct GivenBack {
    path: String,
    /// 0: the record has none.
    permissions: u32,
    /// The object that has the bytes, or that they are made of by a CR before every LF.
    id: Oid,
    add_crs: bool,
    /// The writer wrote those very bytes: they are known.
    known: bool,
    /// Nothing is left to look at: the bytes are known, and the new file had the permissions of the record.
    settled: bool,
}

/// The records whose file has the bytes and the permissions it had already: [`give_back`] would change nothing there.
/// Only this question is asked by several threads, by the files' ids; no object is read for it.
fn are_given_back(workdir: &Path, undo: &[Undo], written: &HashMap<&[u8], (WrittenAs, u32)>) -> Vec<bool> {
    let asked: Vec<Option<GivenBack>> = undo
        .iter()
        .map(|record| {
            let written_one = record.on_disk && record.work.is_some_and(|(_, mode)| mode != SYMLINK);
            let (id, add_crs) = bytes_from(record).filter(|_| written_one)?;
            // (its bytes are known)
            let (known, bits) = match written.get(record.path.as_bytes()) {
                Some((WrittenAs::TheBlob, bits)) => {
                    (!add_crs && record.work.is_some_and(|(work, _)| work == id), *bits)
                }
                Some((WrittenAs::WithCrs, bits)) => (add_crs, *bits),
                None => (false, 0),
            };
            let settled = known && (record.permissions == 0 || record.permissions == bits);
            Some(GivenBack { path: record.path.clone(), permissions: record.permissions, id, add_crs, known, settled })
        })
        .collect();
    let workdir = workdir.to_path_buf();
    let is_there = move |(): &mut (), asked: &Option<GivenBack>| {
        let Some(GivenBack { path, permissions, id, add_crs, known, settled }) = asked else { return false };
        // (what somebody else puts there in the instant after the write shows as changed: the index has the times of
        // the file that was written)
        if *settled {
            return true;
        }
        let look = Look::at(&workdir, path);
        let full = workdir.join(path);
        // (what cannot be told here is told by `give_back`)
        look.seen.kind == Kind::File
            && (*permissions == 0 || *permissions == look.permissions)
            && (*known
                || match add_crs {
                    false => Format::of_id(*id).hash_file(git2::ObjectType::Blob, &full).is_ok_and(|now| now == *id),
                    true => crate::plain_file::read(&full)
                        .ok()
                        .and_then(|now| bytes_of_content(&now, *id).ok())
                        .is_some_and(|now| now == BytesOf::ContentWithCrs),
                })
    };
    look_at_many(MANY_READS, &Arc::new(asked), 16, || (), is_there).collect()
}

/// Gives the file that Undo brought back the bytes and the permissions it had, where they are others. `is_written` says that
/// what is there is what the move wrote: anything else is newer, and stays. True: the file was changed by it.
fn give_back(
    repo: &Repository,
    workdir: &Path,
    record: &Undo,
    is_written: impl FnOnce() -> Result<bool>,
) -> std::result::Result<bool, String> {
    let path = record.path.as_str();
    let full = workdir.join(path);
    let newer = || format!("{path} changed while {} and was left as it is", UNDO_WORDING.during);
    let failed = |error: String| format!("{path} could not be written as it was ({error})");
    let look = Look::at(workdir, path);
    if look.seen.kind != Kind::File {
        return Err(newer());
    }
    if let Some((id, add_crs)) = bytes_from(record) {
        let odb = repo.odb().map_err(|error| failed(error.message().to_string()))?;
        let blob = native_write::find_blob(&odb, id).map_err(|error| failed(error.message().to_string()))?;
        let bytes = if add_crs { Cow::Owned(with_crs(blob.data())) } else { Cow::Borrowed(blob.data()) };
        let is_there =
            look.seen.len == bytes.len() as u64 && crate::plain_file::read(&full).is_ok_and(|now| now == *bytes);
        if !is_there {
            // (the move wrote the file a moment ago: its times alone would not show a save that comes now)
            let known = digest(&full, look.seen.kind).map_err(|error| failed(error.to_string()))?;
            let look = Look { digest: Some(known), ..look };
            if !is_written().map_err(|error| failed(format!("{error:#}")))? {
                return Err(newer());
            }
            // (the name that the record of the move has for it: the next write takes away what a kill leaves)
            let name = worktree_writer::temp_name_for(std::process::id(), path);
            let temporary = full.parent().unwrap_or(workdir).join(name);
            // (from the delete on, the old file is not there any more)
            let mut deleted = false;
            let mut write = || -> std::io::Result<bool> {
                let file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temporary)?;
                crate::written::finish(file, &bytes, &temporary)?;
                set_permissions(&temporary, record.permissions)?;
                failpoint("undo:bytes")?;
                // As the writer of the working files does it: what the look has seen is deleted (on Windows through the
                // handle of this look), and the name is taken only if it is free. A file that another program puts there
                // in between is theirs and stays.
                let (now, meta, held) = second_look(&full);
                // (the delete goes through this look's handle on Windows, so what it found counts first; then the content)
                let restamped = look.seen.stamp.zip(now.stamp).is_some_and(|(then, now)| then != now);
                if now != look.seen || restamped || !look.holds(workdir, path) {
                    return Ok(false);
                }
                delete_seen(held, &full, meta.as_ref())?;
                deleted = true;
                failpoint("undo:name")?;
                match move_to_free_name(&temporary, &full) {
                    Ok(()) => Ok(true),
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
                    Err(error) => Err(error),
                }
            };
            let written = write();
            if !matches!(written, Ok(true)) {
                let _ = std::fs::remove_file(&temporary);
            }
            return match written {
                Ok(true) => Ok(true),
                Ok(false) => Err(newer()),
                Err(error) if deleted => Err(format!(
                    "{}; the file is gone from the folder, and its content is in the copy in the stash list",
                    failed(error.to_string())
                )),
                Err(error) => Err(failed(error.to_string())),
            };
        }
    }
    if record.permissions == 0 || record.permissions == look.permissions {
        return Ok(false);
    }
    set_permissions(&full, record.permissions).map(|()| true).map_err(|error| failed(error.to_string()))
}

#[cfg(unix)]
fn set_permissions(path: &Path, permissions: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if permissions == 0 {
        return Ok(());
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(permissions))
}

#[cfg(not(unix))]
fn set_permissions(_path: &Path, _permissions: u32) -> std::io::Result<()> {
    Ok(())
}

/// Where the copy is, as the end of a sentence about an Undo that was not made: the person may have dropped it.
fn where_the_copy_is(git: &Git, location: &RepositoryLocation, copy: &str) -> &'static str {
    match git.stashes(location) {
        Ok(list) if list.iter().any(|entry| entry.id == copy) => {
            "The copy is in the stash list, from where you can apply it"
        }
        Ok(_) => "The copy is no longer in the stash list",
        Err(_) => "The stash list, which has the copy, could not be read",
    }
}

/// "a.txt, b.txt", with no more than ten names.
fn named(paths: &[&str]) -> String {
    let said = paths.iter().take(NAMED_REFUSALS).copied().collect::<Vec<_>>().join(", ");
    match paths.len().checked_sub(NAMED_REFUSALS) {
        None | Some(0) => said,
        Some(more) => format!("{said} and {more} more"),
    }
}

fn undo(
    git: &Git,
    location: &RepositoryLocation,
    discarded: &Discarded,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
) -> Result<Vec<String>> {
    cancel.check()?;
    let Some(copy) = &discarded.copy else {
        return Err(refused(UNDO, "no copy was kept".to_string()));
    };
    let repo = open(git, location, UNDO, cancel)?;
    let workdir = workdir_of(location);
    let mut hooks = HookSet::locate(git, &repo, UNDO)?;
    hooks.ensure_runnable(UNDO, &["post-index-change", "reference-transaction"])?;
    let (head, _) = head_of(&repo)?;
    let mut txn = IndexTxn::begin_in(&repo, UNDO, None)?;
    if txn.index.has_conflicts() {
        return Err(git_error("fatal: there are conflicts. Resolve them first; nothing was changed", 1));
    }
    let newer = |what: String| {
        let copy = where_the_copy_is(git, location, copy);
        nothing_changed(format!("{what} changed after the discard. {copy}"))
    };
    if head != discarded.head {
        return Err(newer("HEAD".to_string()));
    }
    let undo = &discarded.undo;
    // each file is looked at first, then compared with what the discard left, then read for the proof of the move; the look
    // has to hold at the end
    let begun = SystemTime::now();
    let mut items: Vec<Item> = Vec::with_capacity(undo.len());
    let asked: Vec<(String, bool)> = undo.iter().map(|record| (record.path.clone(), record.on_disk)).collect();
    let (folder, asking) = (workdir.clone(), cancel.clone());
    let asked = Arc::new(asked);
    let looks = look_at_many(
        MANY_READS,
        &asked,
        16,
        || (),
        move |(), (path, on_disk)| -> Result<Look> {
            asking.check()?;
            match on_disk {
                true => Look::at(&folder, path).with_digest_when_young(&folder, path, begun),
                false => Ok(Look::NOTHING),
            }
        },
    );
    for (record, look) in undo.iter().zip(looks) {
        let look = look?;
        let index = Entry::at(&txn.index, &record.path);
        items.push(Item { path: record.path.clone(), on_disk: record.on_disk, head: None, index, look });
    }
    step("undo:looked")?;
    let settings = Settings::read(&txn.repo);
    let mut others: Vec<&str> = Vec::new();
    {
        let written = Written::new(git, &txn.repo, &txn.index, cancel)?;
        let plainly = plainly_as_left(&txn.repo, &workdir, &written, (undo, &items), settings, cancel)?;
        for ((record, item), plainly) in undo.iter().zip(&items).zip(plainly) {
            let same = item.staged() == record.after
                && (!record.on_disk || plainly || is_as_left(record, &item.look, &written, settings)?);
            if !same {
                others.push(&record.path);
            }
        }
    }
    if !others.is_empty() {
        return Err(newer(named(&others)));
    }
    let removed: HashSet<&str> = undo
        .iter()
        .zip(&items)
        .filter(|(record, item)| record.on_disk && record.work.is_none() && item.look.is_file_or_link())
        .map(|(record, _)| record.path.as_str())
        .collect();
    // (what the look found as a file or a link has nothing in the way: it was seen below folders)
    let writes: Vec<&str> = undo
        .iter()
        .zip(&items)
        .filter(|(record, item)| record.on_disk && record.work.is_some() && !item.look.is_file_or_link())
        .map(|(record, _)| record.path.as_str())
        .collect();
    let mut in_the_way = Refused::default();
    let chosen: HashSet<&str> = undo.iter().map(|record| record.path.as_str()).collect();
    let back: Vec<&str> =
        undo.iter().filter(|record| record.before.is_some()).map(|record| record.path.as_str()).collect();
    let advice = ". Unstage it, or stage its deletion, and try again";
    refuse_in_the_index(&txn.index, &back, &chosen, "is in the index", advice, &mut in_the_way);
    refuse_in_the_way(&workdir, &writes, &removed, ". Move it away and try again", &mut in_the_way)?;
    in_the_way.check(UNDO)?;

    // the index as the disk is now, so that the proof holds each file against it
    let new: Vec<&str> =
        items.iter().filter(|item| item.on_disk && item.index.is_none()).map(|item| item.path.as_str()).collect();
    let chosen_paths: HashSet<&[u8]> = items.iter().map(|item| item.path.as_bytes()).collect();
    let mut set_aside = pushed_out(&txn.index, &new);
    set_aside.retain(|entry| !chosen_paths.contains(entry.path.as_slice()));
    // (they are back at the end: until then the proof would take them for a staged change in the way)
    for entry in &set_aside {
        let path = std::str::from_utf8(&entry.path).map_err(|_| nothing_changed("a name in the index is not text"))?;
        txn.stage_delete(path).map_err(|error| native_write::fatal(&error))?;
    }
    let reading = crate::lfs::store::Reading::new(cancel);
    let storing = Storing::new(&reading, progress);
    step("undo:read")?;
    let now = stage_working(git, &mut txn, UNDO, (&items, &HashSet::new()), &storing, cancel)?;
    // `changed_since` below sees another change time. This is for a disk that does not tell one apart (some network disks
    // give the modification time as the change time), where a save that put the time back would not show. It costs
    // nothing: staging has just read each file. Where it made another object than the one the discard left, the content
    // decides (line ends and `ident` make another one too).
    let others = not_as_left_any_more(git, &txn, (undo, &items), &now, settings, cancel)?;
    if !others.is_empty() {
        return Err(newer(named(&others)));
    }
    let others = changed_since(&workdir, seen_on_disk(&items), cancel)?;
    if !others.is_empty() {
        return Err(newer(named(&others.iter().map(String::as_str).collect::<Vec<_>>())));
    }
    let moves: Vec<Change> = undo
        .iter()
        .zip(&now)
        .filter(|(record, now)| record.on_disk && **now != record.work)
        .map(|(record, now)| Change { path: record.path.clone(), old: *now, new: record.work })
        .collect();
    let request = MoveRequest { git, location, operation: UNDO, wording: UNDO_WORDING, changes: &moves, reading };
    let token = prove_move_across(&request, &txn.repo, &txn.index, None)?.knowing(digests(&items));
    cancel.check()?;
    step("undo:files")?;
    let applied = match txn.move_files(token, None) {
        Ok(applied) => applied,
        Err(stopped) => {
            if stopped.changed {
                let copy = where_the_copy_is(git, location, copy);
                return Err(partial_error(UNDO, format!("{}. {copy}.", stopped.cause)));
            }
            return Err(stopped.unchanged(nothing_changed(&stopped.cause)));
        }
    };
    let mut notices = applied.notices.clone();
    // the bytes and the bits as they were
    let _ = failpoint("undo:written");
    let moved: HashSet<&str> = moves.iter().map(|change| change.path.as_str()).collect();
    let mut fresh: HashSet<&[u8]> = applied.written.iter().map(Vec::as_slice).collect();
    {
        let written = Written::new(git, &txn.repo, &txn.index, &Cancel::new());
        let written_as = applied.written.iter().zip(&applied.written_as);
        let written_as: HashMap<&[u8], (WrittenAs, u32)> =
            written_as.filter_map(|(path, how)| Some((path.as_slice(), (*how)?))).collect();
        let there = are_given_back(&workdir, undo, &written_as);
        for ((record, item), there) in undo.iter().zip(&items).zip(there).filter(|((record, _), _)| record.on_disk) {
            let Some(work) = record.work.filter(|(_, mode)| *mode != SYMLINK) else { continue };
            // (one that the move left alone has its notice)
            if moved.contains(record.path.as_str()) && !fresh.contains(record.path.as_bytes()) {
                continue;
            }
            if there {
                continue;
            }
            // (a file that the move had nothing to do for is still the one that was looked at: the rules it was written by can
            // be others by now, when Undo brings an attribute file back)
            let is_written = || match &written {
                _ if !moved.contains(record.path.as_str()) => Ok(item.look.holds(&workdir, &record.path)),
                Ok(written) => written.holds(&record.path, work),
                Err(error) => Err(anyhow::anyhow!("{error:#}")),
            };
            match give_back(&txn.repo, &workdir, record, is_written) {
                Ok(false) => {}
                Ok(true) => drop(fresh.remove(record.path.as_bytes())),
                Err(notice) => {
                    fresh.remove(record.path.as_bytes());
                    notices.push(notice);
                }
            }
        }
    }
    txn.mark_fresh(fresh.iter().map(|path| path.to_vec()));
    let saved = txn.without_repository(|index| {
        for record in undo {
            let now = Entry::at(index, &record.path);
            match &record.before {
                // (what the move wrote is what was staged: its entry knows the file)
                Some(before)
                    if fresh.contains(record.path.as_bytes())
                        && now.as_ref().is_some_and(|now| now.content() == before.content()) => {}
                Some(before) => index.add(&before.entry())?,
                None if now.is_some() => index.remove(Path::new(&record.path), 0)?,
                None => {}
            }
        }
        set_aside.iter().try_for_each(|entry| index.add(&entry.entry()))
    });
    let saved = saved.and_then(|()| txn.commit_if_changed().map(|_| ()));
    if let Err(error) = saved {
        let copy = where_the_copy_is(git, location, copy);
        return Err(partial_error(UNDO, format!("The index could not be saved ({}). {copy}.", error.message())));
    }
    worktree_writer::forget_record(location.git_directory.as_path());
    native_write::hooks::index_changed(&mut hooks, true);

    // A full Undo takes the copy out of the list again. It is full when nothing is in the copy alone: of a file that the
    // discard had to leave as it was, the copy has what the person may have changed since
    let alone: Vec<&str> = discarded
        .alone
        .iter()
        .filter(|(path, look)| !look.holds(&workdir, path))
        .map(|(path, _)| path.as_str())
        .collect();
    match git.stashes(location) {
        Ok(list) => {
            let Some(entry) = list.into_iter().find(|entry| entry.id == *copy) else { return Ok(notices) };
            if !alone.is_empty() {
                notices.push(format!(
                    "The copy stays in the stash list: it also has {} as it was before the discard.",
                    named(&alone)
                ));
                return Ok(notices);
            }
            if !notices.is_empty() {
                notices.push("The copy stays in the stash list.".to_string());
                return Ok(notices);
            }
            match stash_log::drop_entry(git, location, entry.index, copy, &Cancel::new()) {
                Ok(true) => {}
                Ok(false) => notices.push("The copy stays in the stash list.".to_string()),
                Err(error) => notices.push(format!("The copy stays in the stash list ({error:#}).")),
            }
        }
        Err(error) => notices.push(format!("The copy stays in the stash list, which could not be read ({error:#}).")),
    }
    Ok(notices)
}

#[cfg(test)]
mod young_tests {
    use super::*;

    /// Where the change time cannot tell of a later write, the look takes the content.
    #[test]
    fn a_file_without_a_sure_change_time_is_read() {
        let folder = crate::index_tests::common::Sandbox::new("young");
        let dir = folder.init("row");
        std::fs::write(dir.join("f"), "f\n").unwrap();
        let begun = SystemTime::now();
        let old = begun.checked_sub(3 * RACY_MARGIN).unwrap();
        // (no change time; one of 0; one long ago, in the ticks of either system)
        for (stamp, read) in [(None, true), (Some((0, 0)), true), (Some((1, 0)), false)] {
            let seen = Seen { kind: Kind::File, len: 2, modified: Some(old), stamp };
            let look = Look { seen, permissions: 0, digest: None }.with_digest_when_young(&dir, "f", begun).unwrap();
            assert_eq!(look.digest.is_some(), read, "{stamp:?}");
        }
    }
}

/// What the writer says of the bytes it wrote, beside what is in the file: the two must not drift apart.
#[cfg(test)]
mod written_as_tests {
    use super::*;
    use crate::index_tests::common::Sandbox;
    use crate::native_write::checkout_guards::Change;
    use crate::native_write::worktree_guard::prove_move;
    use crate::native_write::worktree_writer::apply;

    /// The rules of `.gitattributes`, `core.autocrlf`, `core.eol` (empty: not set), the stored content, and what the
    /// writer has to say. None: the move is refused by name, so the writer never sees such a file.
    type Row = (&'static str, &'static str, &'static str, &'static [u8], Option<Option<WrittenAs>>);

    const AS_IT_IS: Option<Option<WrittenAs>> = Some(Some(WrittenAs::TheBlob));
    const CRS: Option<Option<WrittenAs>> = Some(Some(WrittenAs::WithCrs));
    const NOTHING: Option<Option<WrittenAs>> = Some(None);
    // (`text` without `eol` leaves the line end to `core.eol`, whose default is the system's)
    const AS_THE_SYSTEM_HAS_IT: Option<Option<WrittenAs>> = if cfg!(windows) { CRS } else { AS_IT_IS };
    const ROWS: &[Row] = &[
        ("", "false", "", b"one\ntwo\n", AS_IT_IS),
        ("", "false", "", b"", AS_IT_IS),
        ("", "true", "", b"", AS_IT_IS),
        ("", "true", "", b"one\ntwo\n", CRS),
        ("", "true", "", b"no end", AS_IT_IS),
        ("", "true", "", b"one\r\ntwo\n", AS_IT_IS),
        ("f text\n", "false", "", b"one\n", AS_THE_SYSTEM_HAS_IT),
        ("f text\n", "false", "crlf", b"one\n", CRS),
        ("f text\n", "false", "lf", b"one\n", AS_IT_IS),
        ("f text eol=crlf\n", "false", "", b"one\n\ntwo\n", CRS),
        ("f text eol=crlf\n", "false", "", b"one\r\ntwo\n", NOTHING),
        ("f text eol=crlf\n", "false", "", b"one\r\r\ntwo\r\n", AS_IT_IS),
        ("f text eol=lf\n", "true", "", b"one\n", AS_IT_IS),
        ("f -text\n", "true", "", b"one\n", AS_IT_IS),
        ("f ident\n", "false", "", b"$Id$\n", NOTHING),
        ("f ident eol=crlf\n", "false", "", b"$Id$\n", NOTHING),
        ("f ident\n", "false", "", b"no keyword\n", AS_IT_IS),
        ("f working-tree-encoding=UTF-16\n", "false", "", b"one\n", None),
        ("f filter=other\n", "false", "", b"one\n", None),
    ];

    #[test]
    fn what_the_writer_says_is_what_is_in_the_file() {
        let sandbox = Sandbox::new("written_as");
        let mut wrong = Vec::new();
        for (at, (rules, autocrlf, eol, content, wanted)) in ROWS.iter().enumerate() {
            let folder = sandbox.init(&format!("row{at}"));
            std::fs::write(folder.join(".gitattributes"), rules).unwrap();
            let repo = Repository::open(&folder).unwrap();
            let mut config = repo.config().unwrap();
            config.set_str("core.autocrlf", autocrlf).unwrap();
            if !eol.is_empty() {
                config.set_str("core.eol", eol).unwrap();
            }
            config.set_str("filter.other.smudge", "other").unwrap();
            let id = repo.blob(content).unwrap();
            let engine = crate::config_context::unit_test_git();
            let location = engine.open(&folder).unwrap();
            let mut index = repo.index().unwrap();
            let changes = [Change { path: "f".to_string(), old: None, new: Some((id, 0o100_644)) }];
            let request = MoveRequest {
                git: &engine,
                location: &location,
                operation: OP,
                wording: WORDING,
                changes: &changes,
                reading: crate::lfs::store::Reading::new(&Cancel::new()),
            };
            let row = format!("row {at}: {rules:?}, autocrlf {autocrlf}, eol {eol:?}");
            let token = prove_move(&request, &repo, &index);
            let Some(wanted) = wanted else {
                if token.is_ok() {
                    wrong.push(format!("{row}: not refused"));
                }
                continue;
            };
            let Ok(token) = token else {
                wrong.push(format!("{row}: refused"));
                continue;
            };
            let Ok(applied) = apply(token, &repo, &mut index) else {
                wrong.push(format!("{row}: not written"));
                continue;
            };
            if applied.written != [b"f".to_vec()] {
                wrong.push(format!("{row}: the file was not among the written ones"));
                continue;
            }
            let said = applied.written_as[0].map(|(how, _)| how);
            if said != *wanted {
                wrong.push(format!("{row}: the writer says {said:?}, wanted {wanted:?}"));
            }
            let found = bytes_of_content(&std::fs::read(folder.join("f")).unwrap(), id).unwrap();
            let there = match said {
                Some(WrittenAs::TheBlob) => found == BytesOf::Content,
                Some(WrittenAs::WithCrs) => found == BytesOf::ContentWithCrs,
                None => true,
            };
            if !there {
                wrong.push(format!("{row}: the writer says {said:?}, the file is {found:?}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }
}
