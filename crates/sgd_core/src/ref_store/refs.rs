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
struct RemoveOnDrop(PathBuf);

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

/// The line `<id> <name>` of a `packed-refs` file and the byte range it covers (with the peeled `^` line that may
/// follow), if the ref is there. A line whose id has another length is passed over: Git ignores such a broken ref.
fn packed_entry(ids: Format, text: &str, full: &str) -> Option<(Oid, std::ops::Range<usize>)> {
    let mut offset = 0;
    let mut hit: Option<(Oid, usize, usize)> = None;
    for line in text.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        if let Some((id, from, to)) = hit {
            return Some((id, from..if line.starts_with('^') { offset } else { to }));
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if let Some((id, name)) = trimmed.split_once(' ')
            && name == full
            && let Ok(id) = ids.parse(id)
        {
            hit = Some((id, start, offset));
        }
    }
    hit.map(|(id, from, to)| (id, from..to))
}

/// Deletes the direct reference `full` (for example `refs/heads/x`) when it still has the value `expected`.
///
/// What `libgit2`'s delete does not do: it removes the reflog before it knows the delete worked, and reads
/// `packed-refs` before it locks it, so a `git gc` running at the same moment could have its work undone. Here, in
/// Git's order: the ref's own lock, the value checked under it, `packed-refs.lock` taken and `packed-refs` read under it,
/// the packed entry removed, then the loose file, then the empty folders. A lock somebody else holds is
/// [`LockHeld`](crate::native_write::LockHeld) and nothing has changed (the reflog included: the caller removes it afterwards).
pub fn delete_ref(repo: &Repository, full: &str, expected: Oid, operation: &str) -> Result<()> {
    let ids = crate::native_write::format_of(repo)?;
    let common = repo.commondir().to_path_buf();
    let loose = common.join(full);
    let ref_lock =
        create_lock(&PathBuf::from(format!("{}.lock", loose.display())), operation, &format!("{full}.lock"))?;
    let packed_path = common.join("packed-refs");
    let current = match std::fs::read_to_string(&loose) {
        Ok(text) => {
            let text = text.trim();
            if text.starts_with("ref:") {
                return Err(crate::process::unsupported_error(
                    operation.to_string(),
                    format!("{full} is a symbolic reference, which is not deleted here"),
                ));
            }
            ids.parse(text).ok()
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => std::fs::read_to_string(&packed_path)
            .ok()
            .and_then(|packed| packed_entry(ids, &packed, full).map(|(id, _)| id)),
        Err(e) => return Err(git_error(format!("fatal: cannot read {full}: {e}"), 128)),
    };
    if current != Some(expected) {
        return Err(moved(full));
    }
    if std::fs::read_to_string(&packed_path).ok().is_some_and(|packed| packed_entry(ids, &packed, full).is_some()) {
        let packed_lock = create_lock(&common.join("packed-refs.lock"), operation, "packed-refs.lock")?;
        // read again, now that nobody else can write it
        let text = std::fs::read_to_string(&packed_path).unwrap_or_default();
        if let Some((_, range)) = packed_entry(ids, &text, full) {
            let mut edited = String::with_capacity(text.len());
            edited.push_str(&text[..range.start]);
            edited.push_str(&text[range.end..]);
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&packed_lock.0)
                .map_err(|e| git_error(format!("fatal: cannot write packed-refs.lock: {e}"), 128))?;
            std::io::Write::write_all(&mut file, edited.as_bytes())
                .and_then(|()| file.sync_all())
                .map_err(|e| git_error(format!("fatal: cannot write packed-refs.lock: {e}"), 128))?;
            drop(file);
            super::index_txn::rename_with_retry(&packed_lock.0, &packed_path, Duration::from_millis(300))
                .map_err(|e| super::fatal(&e))?;
        }
    }
    match std::fs::remove_file(&loose) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(git_error(format!("fatal: cannot remove {full}: {e}"), 128)),
    }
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
