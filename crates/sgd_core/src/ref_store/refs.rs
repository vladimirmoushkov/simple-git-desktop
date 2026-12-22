//! Ref reads and updates shared by the write operations. Every update names the value it expects to replace and is
//! checked by libgit2 under the ref's own lock (`reference_matching`, the create-only `reference`, a transaction for a
//! delete); `force` is never used for an update. A mismatch is a [`LockHeld`](crate::native_write::LockHeld)-free, plain error
//! "the branch moved", so a competing writer that won is never overwritten.

use crate::object_id::Format;
use crate::process::git_error;
use anyhow::Result;
use git2::{ErrorCode, Oid, Repository};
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

/// The text after `commit: ` in a reflog entry: the first line of the message (Git does not join the lines of the
/// first paragraph here, unlike `%s`; runs of whitespace, tabs included, become one space; the oracle tests compare it).
pub fn subject(message: &str) -> String {
    message
        .lines()
        .find(|line| !line.trim().is_empty())
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default()
}

/// Whether the file system of `folder` treats `HEAD` and `hEAd` as one name.
pub fn disk_ignores_case(folder: &Path) -> bool {
    folder.join("HEAD").exists() && folder.join("hEAd").exists()
}

/// Removes its file when dropped.
pub(super) struct RemoveOnDrop(PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn create_lock(path: &Path, operation: &str, shown: &str) -> Result<RemoveOnDrop> {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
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
    match super::failpoint(step).and_then(|()| std::fs::read(path)) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(git_error(format!("fatal: cannot read {shown}: {e}"), 128)),
    }
}

/// The line `<id> <name>` of a `packed-refs` file and the byte range it covers (with the peeled `^` line that may
/// follow), if the ref is there. The names are bytes: one that is not UTF-8 is nothing special to Git. A line whose id has
/// another length is passed over: Git ignores such a broken ref.
fn packed_entry(ids: Format, packed: &[u8], full: &str) -> Option<(Oid, std::ops::Range<usize>)> {
    let mut offset = 0;
    let mut hit: Option<(Oid, usize, usize)> = None;
    for line in packed.split_inclusive(|byte| *byte == b'\n') {
        let start = offset;
        offset += line.len();
        if let Some((id, from, to)) = hit {
            return Some((id, from..if line.starts_with(b"^") { offset } else { to }));
        }
        let end = line.iter().rposition(|byte| !matches!(byte, b'\r' | b'\n')).map_or(0, |last| last + 1);
        if let Some(space) = line[..end].iter().position(|byte| *byte == b' ')
            && line[space + 1..end] == *full.as_bytes()
            && let Ok(id) = std::str::from_utf8(&line[..space])
            && let Ok(id) = ids.parse(id)
        {
            hit = Some((id, start, offset));
        }
    }
    hit.map(|(id, from, to)| (id, from..to))
}

/// `packed-refs.lock`, held until it is dropped. Like Git, it waits up to a second for another writer: every deletion takes
/// this lock, so two that meet are ordinary.
pub(super) fn lock_packed(common: &Path, operation: &str) -> Result<RemoveOnDrop> {
    let started = std::time::Instant::now();
    loop {
        match create_lock(&common.join("packed-refs.lock"), operation, "packed-refs.lock") {
            Err(error)
                if crate::native_write::lock_held(&error).is_some() && started.elapsed() < Duration::from_secs(1) =>
            {
                std::thread::sleep(Duration::from_millis(50));
            }
            result => return result,
        }
    }
}

/// Replaces `packed-refs` while its lock stays held: the text goes to `packed-refs.new`, as Git's does, because renaming
/// the lock file itself would let the next writer in before the loose file is gone.
fn rewrite_packed(common: &Path, text: &[u8], _held: &RemoveOnDrop) -> Result<()> {
    let failed = |e: std::io::Error| git_error(format!("fatal: cannot write packed-refs.new: {e}"), 128);
    let path = common.join("packed-refs.new");
    let mut file = super::lock_file::create_exclusive(&path).map_err(failed)?;
    let new = RemoveOnDrop(path);
    std::io::Write::write_all(&mut file, text).and_then(|()| file.sync_all()).map_err(failed)?;
    drop(file);
    super::index_txn::rename_with_retry(&new.0, &common.join("packed-refs"), Duration::from_millis(300))
        .map_err(|e| super::fatal(&e))
}

/// Deletes the direct reference `full` (for example `refs/heads/x`) when it still has the value `expected`.
///
/// What `libgit2`'s delete does not do: it removes the reflog before it knows the delete worked, and reads
/// `packed-refs` before it locks it, so a `git gc` running at the same moment could have its work undone. Here, in
/// Git's order: the ref's own lock, the value checked under it, `packed-refs.lock` taken and `packed-refs` read under it,
/// the packed entry removed, then the loose file, then both locks released, then the empty folders. `packed-refs.lock` is
/// taken when the name is not packed too: a `git gc` could pack it before the loose file is gone, and the branch would be
/// back. A lock somebody else holds is [`LockHeld`](crate::native_write::LockHeld) and nothing has changed (the reflog
/// included: the caller removes it afterwards).
pub fn delete_ref(repo: &Repository, full: &str, expected: Oid, operation: &str) -> Result<()> {
    let ids = crate::native_write::format_of(repo)?;
    let common = repo.commondir().to_path_buf();
    let loose = common.join(full);
    let ref_lock =
        create_lock(&PathBuf::from(format!("{}.lock", loose.display())), operation, &format!("{full}.lock"))?;
    // `None`: there is no loose file, so the packed line is the value
    let current = match std::fs::read_to_string(&loose) {
        Ok(text) => {
            let text = text.trim();
            if text.starts_with("ref:") {
                return Err(crate::process::unsupported_error(
                    operation.to_string(),
                    format!("{full} is a symbolic reference, which is not deleted here"),
                ));
            }
            Some(ids.parse(text).ok())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(git_error(format!("fatal: cannot read {full}: {e}"), 128)),
    };
    if current.is_some_and(|id| id != Some(expected)) {
        return Err(moved(full));
    }
    super::failpoint("delete-ref:packed-lock").map_err(|e| git_error(format!("fatal: packed-refs.lock: {e}"), 128))?;
    let packed_lock = lock_packed(&common, operation)?;
    let packed =
        read_if_there(&common.join("packed-refs"), "packed-refs", "delete-ref:read-packed")?.unwrap_or_default();
    let entry = packed_entry(ids, &packed, full);
    if current.is_none() && entry.as_ref().map(|(id, _)| *id) != Some(expected) {
        return Err(moved(full));
    }
    if let Some((_, range)) = entry {
        rewrite_packed(&common, &[&packed[..range.start], &packed[range.end..]].concat(), &packed_lock)?;
    }
    match super::failpoint("delete-ref:loose").and_then(|()| std::fs::remove_file(&loose)) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(git_error(format!("fatal: cannot remove {full}: {e}"), 128)),
    }
    drop(packed_lock);
    drop(ref_lock);
    // empty folders left by a name such as `feature/x`, up to `refs/heads`
    let stop = common.join("refs").join("heads");
    let mut at = loose.parent().map(Path::to_path_buf);
    while let Some(folder) = at {
        if folder == stop || !folder.starts_with(&stop) || std::fs::remove_dir(&folder).is_err() {
            break;
        }
        at = folder.parent().map(Path::to_path_buf);
    }
    Ok(())
}

/// A ref update lost to a competing writer, in Git's words.
pub fn moved(name: &str) -> anyhow::Error {
    git_error(format!("fatal: cannot lock ref '{name}': is at a different value than expected"), 128)
}

#[cfg(test)]
mod tests {
    use super::subject;

    #[test]
    fn subjects_are_the_first_paragraph_on_one_line() {
        assert_eq!(subject("one\n\nbody"), "one");
        assert_eq!(subject("one\ntwo\n\nbody"), "one");
        assert_eq!(subject("\n  padded  \n"), "padded");
        assert_eq!(subject("tab\tseparated  \t\n"), "tab separated");
    }
}
