//! The files of the reflogs that a deleted or a renamed branch leaves or takes along.

use super::own_names::OwnNames;
use super::refs;
use crate::native_write::flush;
use crate::process::git_error;
use anyhow::Result;
use git2::{Oid, Repository, Signature};
use std::path::{Path, PathBuf};

/// The file of the reflog of `full_name`, a reference all worktrees share.
pub(crate) fn log_file(common: &Path, full_name: &str) -> PathBuf {
    common.join("logs").join(full_name)
}

pub(crate) fn remove_log(repo: &Repository, full_name: &str) {
    // (the reference is deleted: a file that still answers for it is another one's, and so is the log)
    if !repo.commondir().join(full_name).is_file() {
        remove_logs(repo, std::iter::once(full_name));
    }
}

/// The reflogs of references. One that is listed under the name of another reference stays with that.
pub(crate) fn remove_logs<'a>(repo: &Repository, names: impl Iterator<Item = &'a str>) {
    let common = repo.commondir();
    let logs = common.join("logs");
    let mut in_logs = OwnNames::of_logs(common);
    for name in names {
        let is_anothers = match in_logs.listed(name) {
            Ok(None) => false,
            Ok(Some(listed)) => listed != name && refs::is_listed(repo, &listed).unwrap_or(true),
            // (what cannot be told stays)
            Err(_) => true,
        };
        if !is_anothers {
            let _ = std::fs::remove_file(logs.join(name));
            refs::remove_empty_folders(&logs, name);
        }
    }
}

/// Takes back the reference `full_name` that this program has just made with the value `id`, and its log. When it has another
/// value by now, or can't be deleted (somebody holds its lock), it stays, and so does its log.
pub(crate) fn take_back_ref(repo: &Repository, full_name: &str, id: Oid, operation: &str) {
    match repo.find_reference(full_name) {
        Ok(reference) => {
            if reference.target() != Some(id) || refs::delete_ref(repo, full_name, id, operation).is_err() {
                return;
            }
        }
        Err(error) if error.code() == git2::ErrorCode::NotFound => {}
        Err(_) => return,
    }
    remove_log(repo, full_name);
}

/// The log that libgit2 begins with a new reference, for the case that the reference is not made (a full disk).
pub(crate) struct BegunLog {
    file: PathBuf,
    /// The folders that are not there yet, the innermost first.
    folders: Vec<PathBuf>,
    line: Vec<u8>,
}

impl BegunLog {
    /// `None` when the reference `full_name` has a log already. `line` is what the new one will hold.
    pub fn before(common: &Path, full_name: &str, line: Vec<u8>) -> Option<BegunLog> {
        let is_missing =
            |path: &Path| path.symlink_metadata().is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
        let file = log_file(common, full_name);
        // (an empty folder there makes room for the log)
        if !is_missing(&file) && !file.symlink_metadata().is_ok_and(|found| found.is_dir()) {
            return None;
        }
        let folders = file.ancestors().skip(1).take_while(|folder| is_missing(folder)).map(Path::to_path_buf).collect();
        Some(BegunLog { file, folders, line })
    }

    /// Removes the log when it holds nothing but the line, or the beginning of it, and the folders that were made for it.
    pub fn take_back(self) {
        match std::fs::read(&self.file) {
            Ok(content) if self.line.starts_with(&content) => {
                if std::fs::remove_file(&self.file).is_err() {
                    return;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return,
        }
        // (one that has something in it stays, and so do those around it)
        let _ = self.folders.iter().try_for_each(std::fs::remove_dir);
    }
}

/// The line that libgit2 writes into the log of a new reference.
pub(crate) fn first_line(new: Oid, who: &Signature<'_>, message: &str) -> Vec<u8> {
    let zero = crate::object_id::zero_beside(new);
    let line = format!("{zero} {new} {}\t{message}", log_identity(who)).replace('\n', " ");
    let mut line = line.trim_ascii_end().as_bytes().to_vec();
    line.push(b'\n');
    line
}

/// A reflog written to a file of its own before any ref changes, and moved into place when its ref exists. Dropped
/// normally it removes itself; after a failure that left it as the only copy of a reflog, `keep` leaves it, and a
/// process that dies leaves it too.
pub(crate) struct StagedLog {
    pub path: PathBuf,
    pub keep: bool,
}

impl Drop for StagedLog {
    fn drop(&mut self) {
        if !self.keep && !std::thread::panicking() {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

impl StagedLog {
    /// `old`: the log it is made of, whose mode it keeps (Git renames that file and adds its line).
    pub fn write(common: &Path, text: &[u8], old: &Path) -> Result<StagedLog> {
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let folder = common.join("logs");
        let path = folder.join(format!(
            "sgd-reflog-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let io =
            |e: std::io::Error| git_error(format!("fatal: cannot write the reflog: {e}; nothing was changed"), 128);
        super::failpoint("rename:stage-log").map_err(io)?;
        crate::native_write::sharing::create_folders(&folder).map_err(io)?;
        // (made first: it removes a file that is cut off)
        let staged = StagedLog { path, keep: false };
        crate::native_write::sharing::write_like(&staged.path, text, old).map_err(io)?;
        Ok(staged)
    }

    /// Moves it to `final_path`, replacing what is there.
    pub fn install(&mut self, final_path: &Path) -> std::io::Result<()> {
        super::failpoint("rename:install-log")?;
        if let Some(parent) = final_path.parent() {
            crate::native_write::sharing::create_folders(parent)?;
        }
        super::index_txn::rename_with_retry(&self.path, final_path, std::time::Duration::from_millis(300))
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        self.keep = true; // it is the reflog now, and no longer ours to remove
        Ok(())
    }
}

/// Whether Git makes HEAD's reflog when there is none: unless `core.logAllRefUpdates` says false/never (a log that
/// exists is appended to even then: see [`record_reset_to_head`]).
pub(crate) fn logs_head(setting: &Option<String>) -> bool {
    !matches!(setting.as_deref().map(str::to_ascii_lowercase).as_deref(), Some("false" | "no" | "off" | "0" | "never"))
}

/// What `git reset` leaves of a move to HEAD: ORIG_HEAD at HEAD, and a line "reset: moving to HEAD" in HEAD's log. A
/// log that exists is appended to whatever `core.logAllRefUpdates` says; one that does not exist is made only where the
/// setting lets Git make it. A detached HEAD that does not move gets no line (Git skips an update that changes
/// nothing there).
pub(crate) fn record_reset_to_head(
    git_directory: &Path,
    head_id: Oid,
    on_branch: bool,
    setting: &Option<String>,
    committer: &Signature<'_>,
) {
    record_orig_head(git_directory, head_id);
    record_reset_line(git_directory, head_id, on_branch, setting, committer);
}

/// The first half of [`record_reset_to_head`]: ORIG_HEAD.
pub(crate) fn record_orig_head(git_directory: &Path, head_id: Oid) {
    let _ = crate::native_write::lock_file::write_whole(
        &git_directory.join(super::Pseudo::OrigHead.name()),
        format!("{head_id}\n").as_bytes(),
        Some(flush::Own::PseudoReference),
    );
}

/// The second half of [`record_reset_to_head`]: the line of HEAD's reflog.
pub(crate) fn record_reset_line(
    git_directory: &Path,
    head_id: Oid,
    on_branch: bool,
    setting: &Option<String>,
    committer: &Signature<'_>,
) {
    let log = git_directory.join("logs").join("HEAD");
    if !on_branch || !(log.is_file() || logs_head(setting)) {
        return;
    }
    use std::io::Write;
    if let Ok(mut file) = crate::native_write::sharing::open_log(&log) {
        let _ = writeln!(file, "{head_id} {head_id} {}\treset: moving to HEAD", log_identity(committer));
    }
}

/// A line of a reflog's identity: "name <email> seconds +hhmm".
pub(crate) fn log_identity(who: &Signature<'_>) -> String {
    let when = who.when();
    let offset = when.offset_minutes();
    let sign = if offset < 0 { '-' } else { '+' };
    format!(
        "{} <{}> {} {}{:02}{:02}",
        who.name().unwrap_or_default(),
        who.email().unwrap_or_default(),
        when.seconds(),
        sign,
        offset.abs() / 60,
        offset.abs() % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only a log that was not there before is taken back, and only while it holds nothing but its first line or a part of
    /// it.
    #[test]
    fn a_log_that_was_begun_is_taken_back_and_no_other() {
        let common = std::env::temp_dir().join(format!("sgd-begun-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&common);
        let heads = common.join("logs/refs/heads");
        std::fs::create_dir_all(&heads).unwrap();
        let name = "refs/heads/a/b/new";
        let file = log_file(&common, name);
        let write = |text: &str| {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, text).unwrap();
        };
        let begun = || BegunLog::before(&common, name, b"the line\n".to_vec()).unwrap();

        for ours in ["", "the l", "the line\n"] {
            let log = begun();
            write(ours);
            log.take_back();
            assert!(!heads.join("a").exists() && heads.is_dir(), "{ours:?}");
        }
        // (the folders were made, and the file was not)
        let log = begun();
        std::fs::create_dir_all(heads.join("a/b")).unwrap();
        log.take_back();
        assert!(!heads.join("a").exists());

        for anothers in ["the line\nand one", "their line\n"] {
            let log = begun();
            write(anothers);
            log.take_back();
            assert_eq!(std::fs::read_to_string(&file).unwrap(), anothers);
            std::fs::remove_dir_all(heads.join("a")).unwrap();
        }
        // a folder that was there stays, and one that got something else meanwhile
        std::fs::create_dir_all(heads.join("a")).unwrap();
        let log = begun();
        write("the");
        log.take_back();
        assert!(heads.join("a").is_dir() && !heads.join("a/b").exists());
        let log = begun();
        write("the");
        std::fs::write(heads.join("a/b/other"), "x").unwrap();
        log.take_back();
        assert!(heads.join("a/b/other").is_file() && !file.exists());

        write("");
        assert!(BegunLog::before(&common, name, Vec::new()).is_none(), "an empty log is one, too");
        std::fs::remove_dir_all(&common).unwrap();
    }

    #[test]
    fn a_log_goes_only_with_its_reference() {
        let folder = std::env::temp_dir().join(format!("sgd-take-back-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let repo = Repository::init_bare(&folder).unwrap();
        repo.config().unwrap().set_bool("core.logAllRefUpdates", true).unwrap();
        let who = Signature::new("t", "t@example.invalid", &git2::Time::new(1_700_000_000, 0)).unwrap();
        let tree = repo.find_tree(repo.treebuilder(None).unwrap().write().unwrap()).unwrap();
        let [ours, theirs] = ["ours", "theirs"].map(|text| repo.commit(None, &who, &who, text, &tree, &[]).unwrap());
        repo.set_head("refs/heads/none").unwrap();
        repo.config().unwrap().set_str("user.name", "t").unwrap();
        repo.config().unwrap().set_str("user.email", "t@example.invalid").unwrap();
        let name = "refs/heads/a/new";
        let log = log_file(repo.commondir(), name);
        let is_there = || (repo.find_reference(name).is_ok(), log.is_file());

        repo.reference(name, ours, false, "made").unwrap();
        assert_eq!(is_there(), (true, true));
        let lock = folder.join(format!("{name}.lock"));
        std::fs::write(&lock, "").unwrap();
        take_back_ref(&repo, name, ours, "test");
        assert_eq!(is_there(), (true, true), "its lock is held");
        std::fs::remove_file(&lock).unwrap();

        repo.reference(name, theirs, true, "moved").unwrap();
        take_back_ref(&repo, name, ours, "test");
        assert_eq!(is_there(), (true, true), "somebody has moved it");

        take_back_ref(&repo, name, theirs, "test");
        assert_eq!(is_there(), (false, false));
        assert!(!folder.join("logs/refs/heads/a").exists());
        drop(tree);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
