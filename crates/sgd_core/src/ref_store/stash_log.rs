//! `git stash drop` without a Git program: `refs/stash` and its reflog `logs/refs/stash`, as Git's `reflog_delete`
//! changes them (the oracle tests in `tests/native_stash_drop.rs` compare the files).
//!
//! The list is the reflog, newest line last: `stash@{0}` is the last line. Dropping a line removes it, the line after it
//! gets the previous kept line's new value as its old value (zeros at the top of the file), `refs/stash` is set to the
//! new value of the last line left, and when none is left both files are deleted. Both files are replaced through
//! their own `.lock` files (`refs/stash.lock` and `logs/refs/stash.lock`, created exclusively, never removed when
//! somebody else holds them). The caller names the entry by position **and** commit; a list in which that position
//! holds another commit is a "no", with nothing touched.
//!
//! Refused by name, before any file changes: a `refs/stash` that is in `packed-refs`, and the reftable format.
//!
//! The `reference-transaction` hook hears of the last entry only, whose drop deletes the reference; Git tells it nothing of
//! the others. When the hook refuses, both files stay (Git has emptied the reflog by then, and the entry is lost).

use super::refs::{lock_packed, read_if_there};
use crate::Git;
use crate::cancel::Cancel;
use crate::model::RepositoryLocation;
use crate::native_write::flush;
use crate::native_write::hooks::{HookSet, RefTransaction};
use crate::object_id::Format;
use crate::process::{git_error, unsupported_error};
use anyhow::Result;
use std::path::{Path, PathBuf};

const OP: &str = "drop a stash";

struct Held {
    lock: PathBuf,
    /// The lock was renamed over its target: the name is free again, and a lock that appears under it now is somebody
    /// else's, not ours to remove.
    done: bool,
}

impl Held {
    fn take(path: &Path, name: &str) -> Result<Held> {
        let lock = PathBuf::from(format!("{}.lock", path.display()));
        if let Some(parent) = lock.parent() {
            let _ = crate::native_write::sharing::create_folders(parent);
        }
        match crate::native_write::lock_file::create_exclusive(&lock) {
            Ok(file) => {
                drop(file);
                Ok(Held { lock, done: false })
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                Err(crate::native_write::lock_error(OP, format!("{name}.lock")))
            }
            Err(e) => Err(git_error(format!("fatal: unable to create '{name}.lock': {e}"), 128)),
        }
    }

    /// Fills the lock file and renames it over `target`.
    fn replace(&mut self, target: &Path, content: &str) -> Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&self.lock)
            .map_err(|e| git_error(format!("fatal: cannot write {}: {e}", self.lock.display()), 128))?;
        std::io::Write::write_all(&mut file, content.as_bytes())
            .and_then(|()| flush::file(&file, flush::Own::StashLog))
            .map_err(|e| git_error(format!("fatal: cannot write {}: {e}", self.lock.display()), 128))?;
        drop(file);
        crate::native_write::index_txn::rename_with_retry(&self.lock, target, std::time::Duration::from_millis(300))
            .map_err(|e| crate::native_write::fatal(&e))?;
        self.done = true;
        Ok(())
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        if !self.done {
            let _ = std::fs::remove_file(&self.lock);
        }
    }
}

/// The reflog's lines, oldest first, each `(old, new, whole line without its end)`.
fn read_log(log: &Path, ids: Format) -> Result<Vec<(String, String, String)>> {
    let bytes = match crate::held_file::read(log) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(git_error(format!("fatal: cannot read the stash list: {e}"), 128)),
    };
    let text = String::from_utf8(bytes)
        .map_err(|_| unsupported_error(OP, "the stash list is not text, so it cannot be rewritten safely"))?;
    let mut lines = Vec::new();
    for line in text.split('\n').filter(|l| !l.is_empty()) {
        let Some((old, new, _)) = ids.reflog_ids(line) else {
            return Err(unsupported_error(OP, "a line of the stash list has a form this code does not rewrite"));
        };
        lines.push((old.to_string(), new.to_string(), line.to_string()));
    }
    Ok(lines)
}

/// Whether the list has one stash more than `refs/stash` knows: what a process killed between the two files leaves, both of an
/// add and of a drop. The list is right then, for Git as well (test `a_list_one_ahead_of_its_reference_is_used_as_by_git`).
fn is_one_ahead(lines: &[(String, String, String)], reference: Option<&str>) -> bool {
    let before = lines.iter().rev().nth(1).map(|(_, new, _)| new.as_str());
    before.is_some() && before == reference
}

/// What the file of `refs/stash` holds, `None` when there is none. One that cannot be read stops the write.
fn read_reference(reference: &Path) -> Result<Option<String>> {
    let bytes = read_if_there(reference, "refs/stash", "stash:read-ref")?;
    Ok(bytes.map(|bytes| String::from_utf8_lossy(&bytes).trim().to_string()))
}

/// Makes `new` the newest stash: the reference moves to it and the reflog gets a line `<old> <new> <who>\t<message>`
/// (`old` is the value the reference had, zeros when there was none; `expected` is what the caller saw, and a
/// reference that holds another value is a "no" with nothing changed). Both files go through their lock files, as
/// Git's own update does. The `reference-transaction` hook is asked before either file changes.
pub(crate) fn push_entry(
    common: &Path,
    expected: Option<git2::Oid>,
    new: git2::Oid,
    who: &str,
    message: &str,
    asked: (&mut HookSet, &Cancel),
) -> Result<()> {
    add_entry(common, expected, new, who, message, asked, false)
}

/// [`push_entry`] as `git stash store` does it: a `refs/stash` without a reflog gets one that begins with this entry. (`git
/// stash push` throws such a stash away first, so there it is refused.)
pub(crate) fn store_entry(
    common: &Path,
    expected: Option<git2::Oid>,
    new: git2::Oid,
    who: &str,
    message: &str,
    asked: (&mut HookSet, &Cancel),
) -> Result<()> {
    add_entry(common, expected, new, who, message, asked, true)
}

fn add_entry(
    common: &Path,
    expected: Option<git2::Oid>,
    new: git2::Oid,
    who: &str,
    message: &str,
    (hooks, cancel): (&mut HookSet, &Cancel),
    without_log: bool,
) -> Result<()> {
    const OP: &str = "create a stash";
    if super::has_tables(common) {
        return Err(unsupported_error(OP, "the repository uses the reftable format; nothing was changed"));
    }
    let reference = common.join("refs").join("stash");
    let log = common.join("logs").join("refs").join("stash");
    let mut ref_lock = Held::take(&reference, "refs/stash")?;
    let mut log_lock = Held::take(&log, "logs/refs/stash")?;
    let ids = Format::of_id(new);
    let lines = read_log(&log, ids)?;
    let loose = read_reference(&reference)?;
    // the value the reference has now: its file, or (after a `git gc`) the packed one, which the caller read
    let current = loose.clone().or_else(|| expected.map(|id| id.to_string()));
    if loose.is_some() && loose.as_deref() != expected.map(|id| id.to_string()).as_deref() {
        return Err(git_error("The stash list changed. Try again.", 1));
    }
    match (lines.last(), &current) {
        (Some((_, last, _)), Some(now)) if last != now && !is_one_ahead(&lines, Some(now)) => {
            return Err(unsupported_error(OP, "refs/stash and its reflog do not agree; nothing was changed"));
        }
        (None, Some(_)) if !without_log => {
            return Err(unsupported_error(OP, "refs/stash has no reflog; nothing was changed"));
        }
        _ => {}
    }
    let old = current.unwrap_or_else(|| ids.zero_hex().to_string());
    let mut text: String = lines.iter().map(|(_, _, line)| format!("{line}\n")).collect();
    text.push_str(&format!("{old} {new} {who}\t{}\n", crate::recorded_text::reason(message)));
    // (Git names no old value, also when there is a stash)
    let told = RefTransaction::creation(new, "refs/stash").announce(hooks, cancel)?;
    log_lock.replace(&log, &text)?;
    ref_lock.replace(&reference, &format!("{new}\n"))?;
    told.committed();
    Ok(())
}

/// Refuses a `refs/stash` that is in `packed-refs`.
fn refuse_packed(common: &Path, step: &str) -> Result<()> {
    let packed = read_if_there(&common.join("packed-refs"), "packed-refs", step)?.unwrap_or_default();
    if packed.split(|byte| *byte == b'\n').any(|line| line.trim_ascii_end().ends_with(b" refs/stash")) {
        return Err(unsupported_error(OP, "refs/stash is in packed-refs, which is not rewritten yet"));
    }
    Ok(())
}

/// Drops the entry at `index` (0 is the newest) when it is the commit `id`; false when the list holds another commit
/// there (nothing is changed then).
pub(crate) fn drop_entry(
    git: &Git,
    location: &RepositoryLocation,
    index: usize,
    id: &str,
    cancel: &Cancel,
) -> Result<bool> {
    let common = &location.common_directory;
    if super::has_tables(common) {
        return Err(unsupported_error(OP, "the repository uses the reftable format"));
    }
    refuse_packed(common, "stash:read-packed")?;
    if let Err(reason) = git.config_context().activate() {
        return Err(unsupported_error(OP, reason.reason().to_string()));
    }
    let folder = location.command_directory();
    let repo = super::failpoint("stash:open")
        .map_err(|e| e.to_string())
        .and_then(|()| git2::Repository::open(folder).map_err(|e| e.message().to_string()))
        .map_err(|e| git_error(format!("fatal: cannot open the repository {}: {e}", folder.display()), 128))?;
    let mut hooks = HookSet::locate(git, &repo, OP)?;
    hooks.ensure_runnable(OP, &["reference-transaction"])?;
    let config = repo.config().map_err(|e| crate::native_write::fatal(&e))?;
    crate::native_write::sharing::read(&repo, &config, OP)?;
    drop_line(common, git.format_for(location)?, index, id, &mut hooks, cancel)
}

/// The files of [`drop_entry`], after its checks.
fn drop_line(common: &Path, ids: Format, index: usize, id: &str, hooks: &mut HookSet, cancel: &Cancel) -> Result<bool> {
    let reference = common.join("refs").join("stash");
    let log = common.join("logs").join("refs").join("stash");
    let mut ref_lock = Held::take(&reference, "refs/stash")?;
    let mut log_lock = Held::take(&log, "logs/refs/stash")?;
    let lines = read_log(&log, ids)?;
    let current = read_reference(&reference)?;
    if current.is_none() {
        // (no stash for Git either, whatever the list says: the caller's is an old one)
        return Ok(false);
    }
    if current.as_deref() != lines.last().map(|(_, new, _)| new.as_str()) && !is_one_ahead(&lines, current.as_deref()) {
        // the reference and its reflog disagree: Git would answer by its own rules
        return Err(unsupported_error(OP, "refs/stash and its reflog do not agree"));
    }
    let Some(at) = lines.len().checked_sub(index + 1) else { return Ok(false) };
    if lines[at].1 != id {
        return Ok(false);
    }
    let mut kept = String::new();
    let mut last_new = ids.zero_hex().to_string();
    let mut any = false;
    for (position, (_, new, line)) in lines.iter().enumerate() {
        if position == at {
            continue;
        }
        any = true;
        kept.push_str(&last_new);
        kept.push_str(&line[ids.hex_len()..]);
        kept.push('\n');
        last_new = new.clone();
    }
    if !any {
        // held until the file is gone, as in `delete_ref`: a `git gc` must not pack the reference meanwhile
        let _packed_lock = lock_packed(common, OP)?;
        refuse_packed(common, "stash:read-packed-again")?;
        let old = ids.parse(id).map_err(|e| crate::native_write::fatal(&e))?;
        let told = RefTransaction::deletion(old, "refs/stash").announce_deletion(hooks, cancel)?;
        super::failpoint("stash:remove-ref")
            .and_then(|()| std::fs::remove_file(&reference))
            .map_err(|e| git_error(format!("fatal: cannot delete refs/stash: {e}"), 128))?;
        // the reference is gone, whatever becomes of its log
        told.committed();
        super::failpoint("stash:remove-log")
            .and_then(|()| std::fs::remove_file(&log))
            .map_err(|e| git_error(format!("fatal: cannot delete the stash list: {e}"), 128))?;
        return Ok(true);
    }
    // The reference first: stopped after it, the list still shows the stash and can be used (`is_one_ahead`). The other way round
    // the reference would name a stash that no list shows, and nothing could be dropped or added.
    if current.as_deref() != Some(last_new.as_str()) {
        ref_lock.replace(&reference, &format!("{last_new}\n"))?;
    }
    super::failpoint("stash:drop-list")
        .map_err(|e| git_error(format!("fatal: cannot write the stash list: {e}"), 128))?;
    log_lock.replace(&log, &kept)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of its own in the temporary folder, removed when it goes out of scope.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Folder {
            let path = std::env::temp_dir().join(format!("sgd-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Folder(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_lock_somebody_else_took_after_the_rename_is_not_removed() {
        let folder = Folder::new("held-after");
        let target = folder.path().join("stash");
        let mut held = Held::take(&target, "stash").unwrap();
        held.replace(&target, "after\n").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "after\n");
        // another Git takes the lock between the rename and the end of the call
        let foreign = folder.path().join("stash.lock");
        std::fs::write(&foreign, "theirs").unwrap();
        drop(held);
        assert_eq!(std::fs::read_to_string(&foreign).unwrap(), "theirs");
    }

    /// The list of a SHA-256 repository is written and rewritten with its own zeros and lengths, like a SHA-1 one's.
    #[test]
    fn the_list_keeps_the_ids_of_its_repository() {
        for ids in [Format::Sha1, Format::Sha256] {
            let folder = Folder::new(&format!("stash-list-{ids:?}"));
            let made: Vec<git2::Oid> = (1..=3u8).map(|byte| ids.id_of(&vec![byte; ids.raw_len()]).unwrap()).collect();
            let who = "A U Thor <a@example.com> 1700000000 +0000";
            for (at, id) in made.iter().enumerate() {
                let before = at.checked_sub(1).map(|before| made[before]);
                let asked = (&mut HookSet::none(), &Cancel::new());
                push_entry(folder.path(), before, *id, who, &format!("stash {at}"), asked).unwrap();
            }
            let (log, reference) = (folder.path().join("logs/refs/stash"), folder.path().join("refs/stash"));
            let line = |old: &str, new: git2::Oid, at: usize| format!("{old} {new} {who}\tstash {at}\n");
            let (zero, first) = (ids.zero_hex(), made[0].to_string());
            let all = [line(zero, made[0], 0), line(&first, made[1], 1), line(&made[1].to_string(), made[2], 2)];
            assert_eq!(std::fs::read_to_string(&log).unwrap(), all.concat());

            let (none, go_on) = (&mut HookSet::none(), Cancel::new());
            assert!(!drop_line(folder.path(), ids, 1, &first, none, &go_on).unwrap(), "another stash is there");
            assert!(drop_line(folder.path(), ids, 1, &made[1].to_string(), none, &go_on).unwrap());
            let kept = [line(zero, made[0], 0), line(&first, made[2], 2)];
            assert_eq!(std::fs::read_to_string(&log).unwrap(), kept.concat());
            assert_eq!(std::fs::read_to_string(&reference).unwrap(), format!("{}\n", made[2]));
            assert!(drop_line(folder.path(), ids, 1, &first, none, &go_on).unwrap());
            assert_eq!(std::fs::read_to_string(&log).unwrap(), line(zero, made[2], 2));
        }
    }

    #[test]
    fn a_lock_that_was_not_used_is_removed() {
        let folder = Folder::new("held-unused");
        let target = folder.path().join("stash");
        let held = Held::take(&target, "stash").unwrap();
        assert!(folder.path().join("stash.lock").exists());
        drop(held);
        assert!(!folder.path().join("stash.lock").exists());
    }
}
