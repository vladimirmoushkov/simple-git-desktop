//! Ref reads and updates shared by the write operations. Every update names the value it expects to replace and is
//! checked by libgit2 under the ref's own lock (`reference_matching`, the create-only `reference`, a transaction for a
//! delete); `force` is never used for an update. A mismatch is a [`LockHeld`](crate::native_write::LockHeld)-free, plain error
//! "the branch moved", so a competing writer that won is never overwritten.

use super::own_names::OwnNames;
use crate::errors::git_error;
use crate::native_write::flush;
use crate::object_id::Format;
use crate::same_names::same_file;
use anyhow::Result;
use git2::{ErrorCode, Oid, Repository};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// What HEAD is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeadState {
    /// On a branch (`refs/heads/<name>`); `target` is None while the branch is unborn.
    Branch {
        name: String,
        target: Option<Oid>,
    },
    Detached(Oid),
}

impl HeadState {
    pub fn read(repo: &Repository) -> Result<HeadState> {
        let head = match repo.find_reference("HEAD") {
            Ok(head) => head,
            Err(e) => return Err(super::fatal(&e)),
        };
        match head.symbolic_target() {
            Ok(Some(target)) => {
                let name = target.strip_prefix("refs/heads/").unwrap_or(target).to_string();
                let id = match repo.refname_to_id(target) {
                    Ok(id) => Some(id),
                    Err(e) if e.code() == ErrorCode::NotFound => None,
                    Err(e) => return Err(super::fatal(&e)),
                };
                Ok(HeadState::Branch { name, target: id })
            }
            Err(e) => Err(super::fatal(&e)),
            Ok(None) => match head.target() {
                Some(id) => Ok(HeadState::Detached(id)),
                None => Err(git_error("fatal: HEAD does not name a commit", 128)),
            },
        }
    }

    /// [`HeadState::read`] for a write that goes on HEAD's branch, or begins it. HEAD can say `topic` where the branch is `Topic`,
    /// in `packed-refs` alone: on a disk that has one file for both names a second branch would begin there, and answer for the
    /// first as well. (Git 2.56.1 does that.) Refused, before anything is written.
    pub(crate) fn read_to_write(repo: &Repository) -> Result<HeadState> {
        let head = HeadState::read(repo)?;
        if let HeadState::Branch { name, target: None } = &head
            && let Some(stored) = packed_in_place_of(repo, &format!("refs/heads/{name}"))?.first()
        {
            let stored = stored.strip_prefix("refs/heads/").unwrap_or(stored);
            // (no "not yet": Git in a terminal would begin the second branch)
            return Err(git_error(
                format!(
                    "fatal: HEAD names the branch '{name}', but the branch is stored as '{stored}', and this disk has one file for \
                     both names; switch to '{stored}' first; nothing was changed"
                ),
                128,
            ));
        }
        Ok(head)
    }

    /// The commit HEAD resolves to, None when unborn.
    pub fn commit(&self) -> Option<Oid> {
        match self {
            HeadState::Branch { target, .. } => *target,
            HeadState::Detached(id) => Some(*id),
        }
    }

    /// How Git names HEAD in "checkout: moving from <this> to <that>": the branch's short name, or the full id.
    pub fn reflog_name(&self) -> String {
        match self {
            HeadState::Branch { name, .. } => name.clone(),
            HeadState::Detached(id) => id.to_string(),
        }
    }
}

/// The text after `commit: ` in a reflog entry: the first line of the message as it is recorded, also when that line is empty.
/// Blanks, tabs and carriage returns at its ends go, and a run of them inside is one blank; a vertical tab, a form feed and the
/// spaces of Unicode stay (tests/native_reflog_subject.rs has Git's answers).
pub fn subject(message: &str) -> String {
    let first = message.split('\n').next().unwrap_or_default();
    first.split([' ', '\t', '\r']).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
}

/// Whether the file system of `folder` treats `HEAD` and `hEAd` as one name.
pub fn disk_ignores_case(folder: &Path) -> bool {
    folder.join("HEAD").exists() && folder.join("hEAd").exists()
}

/// Removes its file when dropped.
pub(crate) struct RemoveOnDrop(PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn create_lock(path: &Path, operation: &str, shown: &str) -> Result<RemoveOnDrop> {
    if let Some(parent) = path.parent() {
        let _ = crate::native_write::sharing::create_folders(parent);
    }
    match super::lock_file::create_exclusive(path) {
        Ok(file) => {
            drop(file);
            Ok(RemoveOnDrop(path.to_path_buf()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(super::lock_error(operation, shown)),
        Err(e) => Err(git_error(format!("fatal: unable to create {shown}: {e}"), 128)),
    }
}

/// The file at `path`, `None` when there is none. Any other failure stops the caller: a file that cannot be read is not an
/// empty one. `step` is the failpoint of the read.
pub(super) fn read_if_there(path: &Path, shown: &str, step: &str) -> Result<Option<Vec<u8>>> {
    match super::failpoint(step).and_then(|()| crate::held_file::read(path)) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(git_error(format!("fatal: cannot read {shown}: {e}"), 128)),
    }
}

/// The id `packed-refs` holds for `full`. The names are bytes: one that is not UTF-8 is nothing special to Git. A line whose
/// id has another length is passed over: Git ignores such a broken ref.
fn packed_entry(ids: Format, packed: &[u8], full: &str) -> Option<Oid> {
    packed.split(|byte| *byte == b'\n').find_map(|line| {
        let line = line.trim_ascii_end();
        let space = line.iter().position(|byte| *byte == b' ')?;
        let id = std::str::from_utf8(&line[..space]).ok()?;
        (line[space + 1..] == *full.as_bytes()).then(|| ids.parse(id).ok())?
    })
}

/// How long to wait for `packed-refs.lock`: `core.packedRefsTimeout` in milliseconds, 0 for not at all, a second when it is
/// not set. Git waits without end for -1; here a write must end, so that is a minute.
///
/// Whose the folder is has been asked before: whoever takes `packed-refs.lock` holds a repository that was opened with the
/// question (`&Repository`), or has just opened it (`stash_log::drop_entry`).
fn packed_timeout(common: &Path) -> Duration {
    let set = Repository::open_bare(common)
        .and_then(|repo| repo.config())
        .and_then(|config| config.get_i32("core.packedRefsTimeout"))
        .unwrap_or(1000);
    u64::try_from(set).map_or(Duration::from_secs(60), Duration::from_millis)
}

/// `packed-refs.lock`, held until it is dropped. Every deletion takes this lock, so two that meet are ordinary: like Git, it
/// waits for another writer.
pub(crate) fn lock_packed(common: &Path, operation: &str) -> Result<RemoveOnDrop> {
    let started = std::time::Instant::now();
    let mut limit = None;
    loop {
        match create_lock(&common.join("packed-refs.lock"), operation, "packed-refs.lock") {
            Err(error)
                if crate::native_write::lock_held(&error).is_some()
                    && started.elapsed() < *limit.get_or_insert_with(|| packed_timeout(common)) =>
            {
                std::thread::sleep(Duration::from_millis(50));
            }
            result => return result,
        }
    }
}

/// The new text of `packed-refs` in `packed-refs.new`, for [`put_packed`]. Whoever writes that file holds `packed-refs.lock`,
/// as the caller does, so one that is there is what a killed process left; with it there Git deletes no packed branch and
/// `git gc` ends with an error. The lock file itself stays what it is: renaming
/// that one would let the next writer in before the loose files are gone.
fn stage_packed(common: &Path, text: &[u8]) -> Result<RemoveOnDrop> {
    let failed = |e: std::io::Error| git_error(format!("fatal: cannot write packed-refs.new: {e}"), 128);
    super::failpoint("packed-refs:write").map_err(failed)?;
    let path = common.join("packed-refs.new");
    let mut created = super::lock_file::create_exclusive(&path);
    if created.as_ref().is_err_and(|error| error.kind() == std::io::ErrorKind::AlreadyExists) {
        std::fs::remove_file(&path).map_err(failed)?;
        created = super::lock_file::create_exclusive(&path);
    }
    let mut file = created.map_err(failed)?;
    let new = RemoveOnDrop(path);
    std::io::Write::write_all(&mut file, text)
        .and_then(|()| flush::file(&file, flush::Own::PackedRefs))
        .map_err(failed)?;
    Ok(new)
}

fn put_packed(common: &Path, new: RemoveOnDrop) -> Result<()> {
    super::index_txn::rename_with_retry(&new.0, &common.join("packed-refs"), Duration::from_millis(300))
        .map_err(|e| super::fatal(&e))
}

/// Replaces `packed-refs` while the caller holds its lock.
pub(crate) fn rewrite_packed(common: &Path, text: &[u8], _held: &RemoveOnDrop) -> Result<()> {
    put_packed(common, stage_packed(common, text)?)
}

/// `packed-refs` without the lines of `names`; `None` when it has none of them.
fn without(packed: &[u8], names: &[String]) -> Option<Vec<u8>> {
    let names: std::collections::HashSet<&[u8]> = names.iter().map(|name| name.as_bytes()).collect();
    let mut kept = Vec::with_capacity(packed.len());
    let mut dropping = false;
    for line in packed.split_inclusive(|byte| *byte == b'\n') {
        // (a peeled `^` line goes with the one before it)
        if !line.starts_with(b"^") {
            let end = line.iter().rposition(|byte| !matches!(byte, b'\r' | b'\n')).map_or(0, |last| last + 1);
            let space = line[..end].iter().position(|byte| *byte == b' ');
            dropping = !line.starts_with(b"#") && space.is_some_and(|at| names.contains(&line[at + 1..end]));
        }
        if !dropping {
            kept.extend_from_slice(line);
        }
    }
    (kept.len() < packed.len()).then_some(kept)
}

/// References that are deleted together, locked and ready: everything that can be refused has been, and nothing is changed
/// until [`finish`](Deletion::finish). Dropped before that, it changes nothing.
///
/// In the same order as Git: the lock of each reference, `packed-refs.lock`, `packed-refs` read under it and its new
/// text written beside it, once for all names; then the packed lines go, the loose files, the locks, the empty folders.
/// `packed-refs.lock` is held to the end also when no name is packed: a `git gc` could pack one before its loose file
/// is gone, and it would be back.
pub(crate) struct Deletion {
    common: PathBuf,
    pub loose: Vec<String>,
    /// Whether their file is theirs. (The one that answers for a packed `topic` can be that of `Topic`: it stays.)
    own: Vec<bool>,
    packed_only: Vec<String>,
    /// `packed-refs` as it is under the lock.
    packed: Vec<u8>,
    new: Option<RemoveOnDrop>,
    packed_lock: RemoveOnDrop,
    locks: Vec<RemoveOnDrop>,
}

impl Deletion {
    /// `loose` and `packed_only` (names that are never files here, see `network_packed`). `were`: what they were when the caller
    /// chose them. One that is something else by now belongs to whoever wrote it, and stays.
    pub fn lock(
        common: &Path,
        ids: Format,
        loose: &[String],
        packed_only: &[String],
        were: &HashMap<String, Oid>,
        operation: &str,
    ) -> Result<Deletion> {
        let mut locks = Vec::with_capacity(loose.len());
        for name in loose {
            locks.push(lock_ref(common, name, operation)?);
        }
        let (packed_lock, packed) = take_packed(common, operation)?;
        let packed_ids = (loose.len() + packed_only.len() > 8).then(|| packed_ids(ids, &packed));
        let mut names = OwnNames::of_refs(common);
        let mut is_as_it_was = |name: &String, can_have_file: bool| -> Result<bool> {
            let Some(was) = were.get(name) else { return Ok(true) };
            if can_have_file && !names.is_anothers(name)? {
                match crate::held_file::read_to_string(common.join(name)) {
                    // (a link to another reference has no value of its own)
                    Ok(text) => return Ok(ids.parse(text.trim()).map_or(true, |now| now == *was)),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    // (a folder has the place of a name that is only packed)
                    Err(_) if common.join(name).is_dir() => {}
                    Err(e) => return Err(git_error(format!("fatal: cannot read {name}: {e}"), 128)),
                }
            }
            let now = match &packed_ids {
                Some(all) => all.get(name.as_bytes()).copied(),
                None => packed_entry(ids, &packed, name),
            };
            Ok(now.is_none_or(|now| now == *was))
        };
        let mut keep = |names: &[String], can_have_file: bool| -> Result<Vec<String>> {
            let mut left = Vec::with_capacity(names.len());
            for name in names {
                if is_as_it_was(name, can_have_file)? {
                    left.push(name.clone());
                }
            }
            Ok(left)
        };
        let (loose, packed_only) = (keep(loose, true)?, keep(packed_only, false)?);
        Self::ready(common, &loose, &packed_only, locks, packed_lock, &packed)
    }

    fn ready(
        common: &Path,
        loose: &[String],
        packed_only: &[String],
        locks: Vec<RemoveOnDrop>,
        packed_lock: RemoveOnDrop,
        packed: &[u8],
    ) -> Result<Deletion> {
        let mut names = OwnNames::of_refs(common);
        let own = loose.iter().map(|name| Ok(!names.is_anothers(name)?)).collect::<Result<Vec<bool>>>()?;
        let edited = without(packed, &[loose, packed_only].concat());
        let new = edited.map(|text| stage_packed(common, &text)).transpose()?;
        Ok(Deletion {
            common: common.to_path_buf(),
            loose: loose.to_vec(),
            packed_only: packed_only.to_vec(),
            own,
            packed: packed.to_vec(),
            new,
            packed_lock,
            locks,
        })
    }

    /// The names of `loose` whose file, and so whose log, is not another one's.
    pub fn own_names(&self) -> impl Iterator<Item = &str> {
        self.loose.iter().zip(&self.own).filter(|(_, is_own)| **is_own).map(|(name, _)| name.as_str())
    }

    pub fn finish(mut self) -> Result<()> {
        if let Some(new) = self.new.take() {
            put_packed(&self.common, new)?;
        }
        super::failpoint("delete-ref:loose").map_err(|e| git_error(format!("fatal: cannot remove a ref: {e}"), 128))?;
        self.remove_files()?;
        self.end();
        Ok(())
    }

    /// As [`finish`](Deletion::finish), where some of the names are only spelled in another way from now on: `moved` has the old name,
    /// the new one and its commit. One file answers for both, so the new name is not safe in a file before the old one is gone. It
    /// is packed first, beside the old one; so a process that dies leaves one of them, or both, and the next fetch
    /// deletes what is too much.
    pub fn finish_moving(mut self, repo: &Repository, moved: &[(&str, &str, Oid)]) -> Result<()> {
        if moved.is_empty() {
            return self.finish();
        }
        self.new = None;
        let failed = |e: std::io::Error| git_error(format!("fatal: cannot write packed-refs: {e}"), 128);
        let is_old: std::collections::HashSet<&str> = moved.iter().map(|(old, ..)| *old).collect();
        let (last, first): (Vec<String>, Vec<String>) =
            self.loose.iter().chain(&self.packed_only).cloned().partition(|name| is_old.contains(name.as_str()));
        let others_gone = without(&self.packed, &first);
        let packed = others_gone.as_ref().unwrap_or(&self.packed);
        let news = moved.iter().map(|(_, new, id)| (*new, *id));
        let with_new = crate::network_packed::with_entries(repo, (!packed.is_empty()).then_some(packed), news);
        super::failpoint("prune:both").map_err(failed)?;
        rewrite_packed(&self.common, &with_new, &self.packed_lock)?;
        super::failpoint("prune:files").map_err(failed)?;
        self.remove_files()?;
        super::failpoint("prune:old").map_err(failed)?;
        if let Some(after) = without(&with_new, &last) {
            rewrite_packed(&self.common, &after, &self.packed_lock)?;
        }
        let common = self.common.clone();
        self.end();
        if super::failpoint("prune:loose").is_ok() {
            for (_, new, id) in moved {
                make_loose(&common, new, *id);
            }
        }
        Ok(())
    }

    fn remove_files(&self) -> Result<()> {
        for name in self.own_names() {
            let file = self.common.join(name);
            match std::fs::remove_file(&file) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                // an empty folder in the place of a name that is only packed
                Err(_) if file.is_dir() => {}
                Err(e) => return Err(git_error(format!("fatal: cannot remove {name}: {e}"), 128)),
            }
        }
        Ok(())
    }

    fn end(self) {
        let Deletion { common, loose, packed_lock, locks, .. } = self;
        drop(packed_lock);
        drop(locks);
        for name in &loose {
            remove_empty_folders(&common, name);
        }
    }
}

/// A file for a reference that is packed at `id`. With it the disk still finds the branch for what names it in the old capitals (the
/// remote's HEAD, the upstream of a local branch), as after Git's fetch. It is only that: without the file the reference is there
/// all the same, so what fails here stops nothing.
fn make_loose(common: &Path, name: &str, id: Oid) {
    let Ok(_lock) = lock_ref(common, name, "fetch") else { return };
    let is_there = common.join(name).symlink_metadata().is_ok();
    let packed = crate::network_packed::read_packed(common, Format::of_id(id), name);
    if !is_there && packed.is_ok_and(|packed| packed == Some(id)) {
        let _ = crate::native_write::lock_file::write_whole(&common.join(name), format!("{id}\n").as_bytes(), None);
    }
}

/// All of `packed-refs` by name, for many looks at it.
pub(super) fn packed_ids(ids: Format, packed: &[u8]) -> HashMap<&[u8], Oid> {
    let entry = |line: &[u8]| -> Option<(usize, Oid)> {
        let space = line.iter().position(|byte| *byte == b' ')?;
        Some((space, ids.parse(std::str::from_utf8(&line[..space]).ok()?).ok()?))
    };
    let lines = packed.split(|byte| *byte == b'\n').map(<[u8]>::trim_ascii_end);
    lines.filter_map(|line| entry(line).map(|(space, id)| (&line[space + 1..], id))).collect()
}

/// The empty folders a name such as `refs/heads/feature/x` leaves, up to `refs/heads`.
pub(super) fn remove_empty_folders(common: &Path, name: &str) {
    let mut parts: Vec<&str> = name.split('/').collect();
    parts.pop();
    while parts.len() > 2 && std::fs::remove_dir(common.join(parts.join("/"))).is_ok() {
        parts.pop();
    }
}

fn lock_ref(common: &Path, full: &str, operation: &str) -> Result<RemoveOnDrop> {
    create_lock(&common.join(format!("{full}.lock")), operation, &format!("{full}.lock"))
}

/// `packed-refs.lock`, and what the file holds under it.
fn take_packed(common: &Path, operation: &str) -> Result<(RemoveOnDrop, Vec<u8>)> {
    super::failpoint("delete-ref:packed-lock").map_err(|e| git_error(format!("fatal: packed-refs.lock: {e}"), 128))?;
    let lock = lock_packed(common, operation)?;
    let path = common.join("packed-refs");
    let packed = read_if_there(&path, "packed-refs", "delete-ref:read-packed")?;
    super::packed_order::refuse(packed.as_deref().unwrap_or_default(), &path)?;
    Ok((lock, packed.unwrap_or_default()))
}

/// Whether a lock that [`delete_ref`] will need is held now, or `packed-refs` has lines that it refuses, for a write that
/// changes other things first: nothing is changed yet, and the error says so. (A lock can still appear afterwards.)
pub fn refuse_held(repo: &Repository, full: &str, operation: &str) -> Result<()> {
    for lock in [format!("{full}.lock"), "packed-refs.lock".to_string()] {
        if crate::native_write::left_name::is_held(&repo.commondir().join(&lock)) {
            return Err(crate::native_write::lock_error(operation, lock));
        }
    }
    super::packed_order::check(repo.commondir())
}

/// Deletes the direct reference `full` (for example `refs/heads/x`) when it still has the value `expected`, as
/// [`Deletion`] does.
///
/// What `libgit2`'s delete does not do: it removes the reflog before it knows the delete worked, and reads
/// `packed-refs` before it locks it, so a `git gc` running at the same moment could have its work undone. A lock somebody
/// else holds is [`LockHeld`](crate::native_write::LockHeld) and nothing has changed (the reflog included: the caller
/// removes it afterwards).
pub fn delete_ref(repo: &Repository, full: &str, expected: Oid, operation: &str) -> Result<()> {
    let ids = crate::native_write::format_of(repo)?;
    let common = repo.commondir();
    let loose = common.join(full);
    let ref_lock = lock_ref(common, full, operation)?;
    // `None`: there is no loose file of its own, so the packed line is the value
    let is_anothers = OwnNames::of_refs(common).is_anothers(full)?;
    let current = match crate::held_file::read_to_string(&loose) {
        _ if is_anothers => None,
        Ok(text) => {
            let text = text.trim();
            if text.starts_with("ref:") {
                return Err(crate::errors::unsupported_error(
                    operation.to_string(),
                    format!("{full} is a symbolic reference, which is not deleted here"),
                ));
            }
            Some(ids.parse(text).ok())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        // an empty folder that another name left there
        Err(_) if loose.is_dir() => None,
        Err(e) => return Err(git_error(format!("fatal: cannot read {full}: {e}"), 128)),
    };
    if current.is_some_and(|id| id != Some(expected)) {
        return Err(moved(full));
    }
    let (packed_lock, packed) = take_packed(common, operation)?;
    if current.is_none() && packed_entry(ids, &packed, full) != Some(expected) {
        return Err(moved(full));
    }
    Deletion::ready(common, &[full.to_string()], &[], vec![ref_lock], packed_lock, &packed)?.finish()
}

/// A branch whose name gets other capitals on a disk where both names are one file. `packed-refs` has both names in between, so
/// at every step each of the two has the commit, and whatever `HEAD` says is a branch:
/// [`begin`](Respelling::begin) writes both, [`remove_file`](Respelling::remove_file) takes the loose file away, and
/// [`finish`](Respelling::finish) takes the old name out. All of it is under the lock of the loose file, which is one for both names,
/// and `packed-refs.lock`: no other program can commit on the branch meanwhile.
///
/// The old name is packed as well, and its file goes early, because of a process that dies: with a loose `Topic` beside a packed
/// `topic`, deleting `topic` deletes that file too, and both names would be gone. As it is, either can be deleted and the other
/// stays. Nothing marks a rename that died: both names are there at one commit, and the person deletes the one they don't want.
pub(crate) struct Respelling {
    common: PathBuf,
    old: String,
    before: Option<Vec<u8>>,
    both: Vec<u8>,
    after: Vec<u8>,
    packed_lock: RemoveOnDrop,
    locks: Vec<RemoveOnDrop>,
}

impl Respelling {
    /// Refused when `old` (as the files spell it) is no longer at `tip`, or `new` is a branch of its own.
    pub fn lock(repo: &Repository, old: &str, new: &str, tip: Oid, operation: &str) -> Result<Respelling> {
        let ids = crate::native_write::format_of(repo)?;
        let common = repo.commondir();
        let mut locks = vec![lock_ref(common, new, operation)?];
        // (a second file where only a folder on the way is one for both)
        if !same_file(&lock_path(common, old), &lock_path(common, new)) {
            locks.push(lock_ref(common, old, operation)?);
        }
        let there = common.join("packed-refs").exists();
        let (packed_lock, packed) = take_packed(common, operation)?;
        let mut names = OwnNames::of_refs(common);
        // (on a Mac the file of `old` has the name `new` too, when only the form of an accent differs)
        let has_file = !crate::same_names::is_one_file(old, new) && names.has(new)?;
        if has_file || packed_entry(ids, &packed, new).is_some() {
            let new = new.strip_prefix("refs/heads/").unwrap_or(new);
            return Err(git_error(format!("fatal: a branch named '{new}' already exists"), 128));
        }
        let now = if names.has(old)? {
            let text = crate::held_file::read_to_string(common.join(old))
                .map_err(|e| git_error(format!("fatal: cannot read {old}: {e}"), 128))?;
            ids.parse(text.trim()).ok()
        } else {
            packed_entry(ids, &packed, old)
        };
        if now != Some(tip) {
            return Err(moved(old));
        }
        let before = there.then_some(packed);
        let both = crate::network_packed::with_entries(repo, before.as_deref(), [(old, tip), (new, tip)].into_iter());
        let after = without(&both, &[old.to_string()]).unwrap_or_else(|| both.clone());
        Ok(Respelling { common: common.to_path_buf(), old: old.to_string(), before, both, after, packed_lock, locks })
    }

    pub fn old(&self) -> &str {
        &self.old
    }

    pub fn begin(&self) -> Result<()> {
        super::failpoint("respell:both")
            .map_err(|e| git_error(format!("fatal: cannot write packed-refs: {e}"), 128))?;
        rewrite_packed(&self.common, &self.both, &self.packed_lock)
    }

    /// Before the file went: `packed-refs` as it was.
    pub fn take_back(&self) -> Result<()> {
        match &self.before {
            Some(before) => rewrite_packed(&self.common, before, &self.packed_lock),
            None => match std::fs::remove_file(self.common.join("packed-refs")) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    Err(git_error(format!("fatal: cannot remove packed-refs: {e}"), 128))
                }
                _ => Ok(()),
            },
        }
    }

    pub fn remove_file(&self) -> Result<()> {
        let failed = |e: std::io::Error| git_error(format!("fatal: cannot remove {}: {e}", self.old), 128);
        super::failpoint("respell:file").map_err(failed)?;
        let file = self.common.join(&self.old);
        match std::fs::remove_file(&file) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            // (an empty folder that another name left there)
            Err(_) if file.is_dir() => Ok(()),
            Err(e) => Err(failed(e)),
        }
    }

    pub fn finish(self) -> Result<()> {
        super::failpoint("respell:old").map_err(|e| git_error(format!("fatal: cannot write packed-refs: {e}"), 128))?;
        rewrite_packed(&self.common, &self.after, &self.packed_lock)?;
        drop(self.packed_lock);
        drop(self.locks);
        // (a folder in the old spelling would give the next commit's file that name)
        remove_empty_folders(&self.common, &self.old);
        Ok(())
    }
}

fn lock_path(common: &Path, full: &str) -> PathBuf {
    common.join(format!("{full}.lock"))
}

/// Whether the disk has one file for both names, or one folder for two spellings on the way to them. No table of letters says that:
/// NTFS, APFS and HFS+ each have their own. The lock of `old` is made, and the disk is asked what it finds under the other name;
/// so it is known also for a branch that has no file.
pub(crate) fn share_a_name(common: &Path, old: &str, new: &str, operation: &str) -> Result<bool> {
    let lock = lock_ref(common, old, operation)?;
    let folders = |name: &str| -> Vec<usize> { name.match_indices('/').map(|(at, _)| at).collect() };
    let is_one = same_file(&lock_path(common, old), &lock_path(common, new))
        || folders(old).into_iter().zip(folders(new)).any(|(one, other)| {
            old[..one] != new[..other] && same_file(&common.join(&old[..one]), &common.join(&new[..other]))
        });
    drop(lock);
    remove_empty_folders(common, old);
    Ok(is_one)
}

/// Whether the disk has one file for the two names, of which neither has one now: asked with the lock of `other`. (One that
/// another program holds answers as well.)
pub(crate) fn have_one_file(common: &Path, one: &str, other: &str) -> Result<bool> {
    let lock = lock_ref(common, other, "look whether a branch is in use");
    let is_one = same_file(&lock_path(common, one), &lock_path(common, other));
    let is_told = lock.map(drop).or_else(|error| match crate::native_write::lock_held(&error) {
        Some(_) => Ok(()),
        None => Err(error),
    });
    remove_empty_folders(common, other);
    is_told.map(|()| is_one)
}

/// The refusal of the new branch `name`, whose place on this disk is the one of the branch `stored`.
pub(crate) fn has_the_place(stored: &str, name: &str, code: i32) -> anyhow::Error {
    git_error(
        format!(
            "fatal: a branch named '{stored}' already exists, and on this disk '{name}' cannot have a file of its own beside it; use \
             '{stored}' or another name; nothing was changed"
        ),
        code,
    )
}

/// The branches that are only in `packed-refs` and whose place on the disk a new file for the branch `full` would take (`Topic`
/// for `topic`), sorted. None where `full` is there already, or the disk keeps the names apart.
pub(crate) fn packed_in_place_of(repo: &Repository, full: &str) -> Result<Vec<String>> {
    packed_in_place_below(repo.commondir(), crate::native_write::format_of(repo)?, full)
}

/// The same for a repository that is not open: `common` is its folder.
pub(crate) fn packed_in_place_below(common: &Path, ids: Format, full: &str) -> Result<Vec<String>> {
    if crate::ref_store::has_tables(common) || !OwnNames::of_refs(common).merges() || common.join(full).is_file() {
        return Ok(Vec::new());
    }
    let text = crate::network_packed::read_file(common)?.unwrap_or_default();
    let packed = packed_ids(ids, &text);
    if packed.contains_key(full.as_bytes()) {
        return Ok(Vec::new());
    }
    let mut found: Vec<String> = packed
        .into_keys()
        .filter_map(|name| std::str::from_utf8(name).ok())
        .filter(|name| name.starts_with("refs/heads/") && crate::same_names::can_be_one_file(full, name))
        .map(str::to_string)
        .collect();
    if found.is_empty() {
        return Ok(found);
    }
    // (as in `have_one_file`: the lock is the file that the disk is asked about; one of another program answers as well)
    let lock = lock_ref(common, full, "look whether a branch has this name in other capitals");
    found.retain(|name| same_file(&lock_path(common, full), &lock_path(common, name)));
    found.sort();
    let is_told = lock.map(drop).or_else(|error| match crate::native_write::lock_held(&error) {
        Some(_) => Ok(()),
        None => Err(error),
    });
    remove_empty_folders(common, full);
    is_told.map(|()| found)
}

/// The commit of the branch or tag that is listed as `full`; not that of another one whose file answers for this name.
pub(crate) fn exactly(repo: &Repository, full: &str) -> Result<Option<Oid>> {
    if !crate::ref_store::has_tables(repo.commondir()) && OwnNames::of_refs(repo.commondir()).is_anothers(full)? {
        return crate::network_packed::read_packed(repo.commondir(), crate::native_write::format_of(repo)?, full);
    }
    Ok(crate::network_current::usable(repo, full)?.and_then(|reference| reference.target()))
}

/// Whether the reference `full` is there under exactly this name, as a file or packed.
pub(crate) fn is_listed(repo: &Repository, full: &str) -> Result<bool> {
    let common = repo.commondir();
    let packed = crate::network_packed::read_packed(common, crate::native_write::format_of(repo)?, full)?;
    Ok(packed.is_some() || OwnNames::of_refs(common).has(full)?)
}

/// A ref update lost to a competing writer, in Git's words.
pub fn moved(name: &str) -> anyhow::Error {
    git_error(format!("fatal: cannot lock ref '{name}': is at a different value than expected"), 128)
}

#[cfg(test)]
mod tests {
    use super::subject;

    #[test]
    fn subjects_are_the_first_line() {
        assert_eq!(subject("one\n\nbody"), "one");
        assert_eq!(subject("one\ntwo\n\nbody"), "one");
        assert_eq!(subject("  padded  \n"), "padded");
        assert_eq!(subject("\nsecond\n"), "");
        assert_eq!(subject("tab\tseparated  \t\n"), "tab separated");
    }
}
