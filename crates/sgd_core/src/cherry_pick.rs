//! Cherry-pick: start (oldest first, with `-x` unless the caller turns it off), continue, skip and abort, and the
//! state of one in progress. Port of `GitRepository.CherryPick.cs`. The repository ends as `git cherry-pick` would leave it
//! (`native_write::pick`), with one exception: a start that is refused before anything is applied (local changes in the
//! way, a merge commit without a parent) leaves no sequencer state behind, so the checkout is as it was.

use crate::Git;
use crate::cancel::{Cancel, Cancelled, invalid_argument};
use crate::errors::{GitError, git_error, unsupported_error};
use crate::model::*;
use crate::native_write::declined;
use crate::native_write::stand::Stand;
use crate::parse::{ensure_object_id, is_object_id, operation};
use crate::progress::Progress;
use crate::ref_store::{Pseudo, pseudo_bytes};
use crate::repository::require_worktree;
use crate::write_guard::WriteKind;
use anyhow::Result;
use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::Path;

/// Git's warning of an abort that takes nothing back, because the branch is not where the cherry-pick left it.
pub(crate) const HEAD_MOVED: &str = "You seem to have moved HEAD. Not rewinding, check your HEAD!";

/// The `RepositoryStatus::operation` text of a cherry-pick (a stop on a commit or a paused sequence).
pub const CHERRY_PICK_IN_PROGRESS: &str = "Cherry-pick in progress";

/// The most commits `list_missing_commits` collects before it reports an incomplete answer.
pub const MISSING_COMMITS_LIMIT: usize = 50_000;

impl Git {
    /// `git cherry-pick [-x] [-m n] [--no-commit] <commits...>` in the order given (oldest first). C#: `CherryPickAsync`.
    /// `cancel` ends it until the first file is about to change, before each further commit, and while a hook or the signing
    /// program runs: once something was picked, that stays and the cherry-pick is in progress.
    pub fn cherry_pick(
        &self,
        location: &RepositoryLocation,
        commits: &[String],
        options: &CherryPickOptions,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<CherryPickResult> {
        if commits.is_empty() {
            return Err(invalid_argument("Choose at least one commit to cherry-pick."));
        }
        for commit in commits {
            ensure_object_id(commit)?;
        }
        if options.mainline == Some(0) {
            return Err(invalid_argument("A merge commit's parent is numbered from 1."));
        }
        let words = if commits.len() == 1 { declined::PICK_ONE } else { declined::PICK_SEVERAL };
        let picked = self.in_write_lock_with_large_files(location, WriteKind::CherryPick, cancel, progress, |round| {
            require_worktree(location)?;
            if let Some(operation) = operation(&location.git_directory)? {
                return Err(git_error(format!("{operation}. Finish it first."), -1));
            }
            crate::native_write::pick::cherry_pick(self, location, commits, options, progress, cancel, round)
        });
        // (also what the download refuses)
        picked.map_err(|error| declined::in_words(error, words))
    }

    /// `git cherry-pick --continue`: commits the resolved commit (with its original message, without opening an editor)
    /// and picks the rest. Stops again on the next conflict.
    pub fn continue_cherry_pick(
        &self,
        location: &RepositoryLocation,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<CherryPickResult> {
        self.sequencer_step(location, WriteKind::ContinueCherryPick, "--continue", None, progress, cancel)
    }

    /// As `continue_cherry_pick`, for a person who looks at `seen`: refused when the cherry-pick stands elsewhere now.
    pub fn continue_cherry_pick_as_seen(
        &self,
        location: &RepositoryLocation,
        seen: &CherryPickState,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<CherryPickResult> {
        self.sequencer_step(location, WriteKind::ContinueCherryPick, "--continue", Some(seen), progress, cancel)
    }

    /// `git cherry-pick --skip` (Git 2.23+): drops the commit Git stopped on and picks the rest.
    pub fn skip_cherry_pick(
        &self,
        location: &RepositoryLocation,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<CherryPickResult> {
        self.sequencer_step(location, WriteKind::SkipCherryPick, "--skip", None, progress, cancel)
    }

    /// As `skip_cherry_pick`, for a person who looks at `seen`: refused when the cherry-pick stands elsewhere now.
    pub fn skip_cherry_pick_as_seen(
        &self,
        location: &RepositoryLocation,
        seen: &CherryPickState,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<CherryPickResult> {
        self.sequencer_step(location, WriteKind::SkipCherryPick, "--skip", Some(seen), progress, cancel)
    }

    /// The staged files that Skip and Abort of the cherry-pick `seen` throw away, sorted, for the question before them: they
    /// can't be brought back by the app. Not among them are the files in conflict, and what the stopped commit itself staged.
    /// Of a cherry-pick that commits nothing it is every staged file. An error when the cherry-pick stands elsewhere than
    /// `seen`; [`Git::skip_cherry_pick_as_seen`] and [`Git::abort_cherry_pick_as_seen`] refuse, too, when anything was staged
    /// since.
    pub fn staged_lost_with_pick(&self, location: &RepositoryLocation, seen: &CherryPickState) -> Result<Vec<String>> {
        self.lost_with_pick(location, seen).map(|lost| lost.staged)
    }

    /// The files of the person's that Skip and Abort of the cherry-pick `seen` throw away: the staged ones
    /// ([`Git::staged_lost_with_pick`]), and the files in conflict that somebody worked on, which Git takes away without a
    /// word. To be shown before [`Git::skip_cherry_pick_as_seen`] and [`Git::abort_cherry_pick_as_seen`]: they refuse, with
    /// nothing changed, when anything was staged or a file in conflict was changed since `seen` was read. An error when the
    /// cherry-pick stands elsewhere by now.
    pub fn lost_with_pick(&self, location: &RepositoryLocation, seen: &CherryPickState) -> Result<LostWithPick> {
        let lost = crate::native_write::pick::lost(self, location)?;
        // (after the look: what was staged meanwhile is not what was seen)
        refuse_other_pick(&location.git_directory, Some(seen), true)?;
        Ok(lost)
    }

    /// `git cherry-pick --abort`: returns the branch, the index and the working tree to where they were.
    pub fn abort_cherry_pick(
        &self,
        location: &RepositoryLocation,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<()> {
        self.abort_cherry_pick_noticing(location, progress, cancel).map(|_| ())
    }

    /// As `abort_cherry_pick`; also returns the notices of files the built-in engine could not handle and left as they are
    /// (Git prints them as warnings and goes on), and Git's warning when HEAD had moved and nothing was taken back.
    pub fn abort_cherry_pick_noticing(
        &self,
        location: &RepositoryLocation,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<Vec<String>> {
        self.abort_checked(location, None, progress, cancel)
    }

    /// As `abort_cherry_pick_noticing`, for a person who looks at `seen`: refused when the cherry-pick stands elsewhere
    /// now.
    pub fn abort_cherry_pick_as_seen(
        &self,
        location: &RepositoryLocation,
        seen: &CherryPickState,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<Vec<String>> {
        self.abort_checked(location, Some(seen), progress, cancel)
    }

    fn abort_checked(
        &self,
        location: &RepositoryLocation,
        seen: Option<&CherryPickState>,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<Vec<String>> {
        self.in_write_lock_with_large_files(location, WriteKind::AbortCherryPick, cancel, progress, |round| {
            refuse_other_pick(&location.git_directory, seen, true)?;
            require_worktree(location)?;
            crate::native_write::pick::abort_cherry_pick(self, location, seen, progress, cancel, round)
        })
    }

    fn sequencer_step(
        &self,
        location: &RepositoryLocation,
        write: WriteKind,
        step: &str,
        seen: Option<&CherryPickState>,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<CherryPickResult> {
        let done = self.in_write_lock_with_large_files(location, write, cancel, progress, |round| {
            require_worktree(location)?;
            refuse_other_pick(&location.git_directory, seen, step == "--skip")?;
            if step == "--skip" {
                crate::native_write::pick::skip_cherry_pick(self, location, seen, progress, cancel, round)
            } else {
                crate::native_write::pick::continue_cherry_pick(self, location, progress, cancel, round)
            }
        });
        done.map_err(|error| declined::in_words(error, declined::PICK_ON))
    }

    /// The cherry-pick in progress in this checkout, or None. Reads the state files and the commits.
    /// A revert sequence is not a cherry-pick (C#: `ReadCherryPickStateAsync`).
    pub fn read_cherry_pick_state(&self, location: &RepositoryLocation) -> Result<Option<CherryPickState>> {
        if location.worktree_path.is_none() {
            return Ok(None);
        }
        let Some(files) = sequencer_files(&location.git_directory)? else { return Ok(None) };
        let stand = Stand::read(&location.git_directory);
        let current_id = files.pick_head.clone().or_else(|| files.todo.first().map(|step| step.id.clone()));
        let original = files.head.as_deref().filter(|h| is_object_id(h));
        let (current, applied) =
            crate::native_picks::cherry_pick_commits(self, location, current_id.as_deref(), original)
                .map_err(|decline| unsupported_error("read the cherry-pick in progress", decline.to_string()))?;
        let remaining = files.after(current.as_ref());
        let is_true = |text: &str| matches!(text.trim().to_lowercase().as_str(), "true" | "yes" | "on" | "1");
        let option = |name: &str| files.options.get(&name.to_lowercase());
        let record = match option("record-origin") {
            Some(origin) => is_true(origin),
            None => files.message.as_deref().is_some_and(|m| m.contains("(cherry picked from commit ")),
        };
        let mainline = option("mainline").and_then(|parent| parent.trim().parse::<u32>().ok());
        let no_commit = option("no-commit").is_some_and(|value| is_true(value));
        Ok(Some(CherryPickState {
            pick_head: files.pick_head,
            current,
            remaining,
            applied,
            original_head: files.head,
            record_origin: record,
            mainline,
            no_commit,
            head: stand.head,
            branch: stand.branch,
            work: stand.work,
            unread: None,
        }))
    }

    /// `read_cherry_pick_state` for what shows the cherry-pick: with `CHERRY_PICK_HEAD` or `sequencer/todo` there, a
    /// state that cannot be read, or that Continue could not go on from, is still a cherry-pick in progress (`unread`
    /// says why), so that it can be shown and aborted.
    pub fn read_cherry_pick_for_show(&self, location: &RepositoryLocation) -> Result<Option<CherryPickState>> {
        let read = self.read_cherry_pick_state(location);
        if location.worktree_path.is_none() {
            return read;
        }
        let there = |name: &str| location.git_directory.join(name).symlink_metadata().is_ok();
        if !there("CHERRY_PICK_HEAD") && !there("sequencer/todo") {
            return read;
        }
        let reason = match (crate::native_write::pick::unreadable(&location.git_directory), read) {
            (Some(reason), _) => reason,
            (None, Err(error)) => format!("{error:#}"),
            (None, read) => return read,
        };
        let stand = Stand::read(&location.git_directory);
        Ok(Some(CherryPickState {
            pick_head: None,
            current: None,
            remaining: Vec::new(),
            applied: Vec::new(),
            original_head: None,
            record_origin: false,
            mainline: None,
            no_commit: false,
            head: stand.head,
            branch: stand.branch,
            work: stand.work,
            unread: Some(reason),
        }))
    }

    /// The commits of `tip` that `head` lacks: `git rev-list --cherry-mark --right-only head...tip`, keeping the "+"
    /// lines. A commit whose change HEAD already has (the same patch ID, for example an earlier cherry-pick) counts as
    /// present, as do the commits both reach. Without a HEAD every commit of the tip is missing. Stops after
    /// `MISSING_COMMITS_LIMIT` commits (C#: `ListMissingCommitsAsync`).
    pub fn list_missing_commits(
        &self,
        location: &RepositoryLocation,
        head: Option<&str>,
        tip: &str,
        cancel: &Cancel,
    ) -> Result<MissingCommits> {
        ensure_object_id(tip)?;
        if let Some(head) = head {
            ensure_object_id(head)?;
        }
        cancel.check()?;
        match crate::native_picks::missing_commits(self, location, head, tip, MISSING_COMMITS_LIMIT, cancel) {
            Ok((missing, complete)) => Ok(MissingCommits {
                head: head.unwrap_or("").to_string(),
                tip: tip.to_string(),
                missing: missing.into_iter().map(|id| id.to_lowercase()).collect(),
                complete,
            }),
            Err(_) if cancel.is_cancelled() => Err(anyhow::Error::new(Cancelled)),
            Err(decline) => {
                Err(crate::errors::unsupported_error("list the commits a branch lacks", decline.to_string()))
            }
        }
    }

    /// Local and remote-tracking branches with their tips (`git for-each-ref`), locals first, each sorted by name
    /// (C#: `ListBranchTipsAsync`).
    pub fn list_branch_tips(&self, location: &RepositoryLocation) -> Result<Vec<BranchTip>> {
        let read = crate::held_file::one_read(|| Some(location.clone()), || self.branch_tips(location));
        read.map_err(|error| crate::held_file::told_branches(location, error))
    }

    fn branch_tips(&self, location: &RepositoryLocation) -> Result<Vec<BranchTip>> {
        crate::ref_store::packed_order::check(&location.common_directory)?;
        self.try_branch_tips(location).map_err(|why| {
            let why = why.unwrap_or_else(|| {
                "the repository's layout or configuration (an included configuration file, a symbolic branch or a link \
                 in its path) is not one that is read exactly yet"
                    .to_string()
            });
            unsupported_error("read the branches", why)
        })
    }
}

/// C#: `text.Split(' ', 3, StringSplitOptions.RemoveEmptyEntries)`: at most three parts, empty ones dropped, the last
/// one holding the rest of the text.
fn split_three(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut rest = text;
    while parts.len() < 2 {
        rest = rest.trim_start_matches(' ');
        if rest.is_empty() {
            break;
        }
        let end = rest.find(' ').unwrap_or(rest.len());
        parts.push(&rest[..end]);
        rest = &rest[end..];
    }
    let rest = rest.trim_start_matches(' ');
    if !rest.is_empty() {
        parts.push(rest);
    }
    parts
}

/// The state files of a cherry-pick, as Git left them (C#: `SequencerFiles`). Option names are lower case.
#[derive(Debug, Clone)]
pub(crate) struct SequencerFiles {
    pub pick_head: Option<String>,
    pub todo: Vec<SequencerStep>,
    pub head: Option<String>,
    pub options: HashMap<String, String>,
    pub message: Option<String>,
}

impl SequencerFiles {
    /// The commits still to pick after `current`.
    fn after(&self, current: Option<&Commit>) -> Vec<SequencerStep> {
        let first = self.todo.first();
        let listed =
            first.zip(current).is_some_and(|(first, c)| c.id.to_lowercase().starts_with(&first.id.to_lowercase()));
        if listed || self.pick_head.is_none() { self.todo.iter().skip(1).cloned().collect() } else { self.todo.clone() }
    }

    /// Whether this is the stop that `seen` shows: the same commit, from the same start, with the same commits to go.
    fn is(&self, seen: &CherryPickState) -> bool {
        let at = self.pick_head.as_ref().or_else(|| self.todo.first().map(|step| &step.id));
        self.pick_head == seen.pick_head
            && self.head == seen.original_head
            && seen
                .current
                .as_ref()
                .is_none_or(|c| at.is_some_and(|at| c.id.to_lowercase().starts_with(&at.to_lowercase())))
            && self.after(seen.current.as_ref()) == seen.remaining
    }
}

/// Refuses to go on with, or to take back, another cherry-pick than the one `seen` shows: its commit would be made, or its
/// resolution thrown away, unseen. One that has ended is the step's own refusal, and of one that could not be read only
/// HEAD and the work are compared. `throws_away`: the step loses the resolution, so that must be the one seen too
/// (before Continue it is the person's to change).
pub(crate) fn refuse_other_pick(git_directory: &Path, seen: Option<&CherryPickState>, throws_away: bool) -> Result<()> {
    let Some(seen) = seen else { return Ok(()) };
    let same_files = match seen.unread {
        Some(_) => true,
        None => match sequencer_files(git_directory)? {
            None => return Ok(()),
            Some(files) => files.is(seen),
        },
    };
    match same_files && stands_as(git_directory, seen, throws_away) {
        false => Err(git_error(OTHER_PICK, 1)),
        true => Ok(()),
    }
}

const OTHER_PICK: &str = "The cherry-pick in progress is not where it was when it was shown. Nothing was changed. Refresh, look \
                          at the changes, and try again.";

/// Whether [`refuse_other_pick`] said it.
pub(crate) fn is_other_pick(error: &anyhow::Error) -> bool {
    error.downcast_ref::<GitError>().is_some_and(|error| error.message == OTHER_PICK)
}

fn stands_as(git_directory: &Path, seen: &CherryPickState, throws_away: bool) -> bool {
    let now = Stand::read(git_directory);
    now.head == seen.head && now.branch == seen.branch && (!throws_away || now.work == seen.work)
}

/// Reads `CHERRY_PICK_HEAD` and the sequencer folder of `git_directory` (per worktree). None when no cherry-pick is in
/// progress: neither exists, or the sequence is a revert (C#: `ReadSequencerFiles`). One that cannot be read is an error.
pub(crate) fn sequencer_files(git_directory: &Path) -> Result<Option<SequencerFiles>> {
    let as_text = |what: &str, bytes: std::io::Result<Vec<u8>>| match bytes {
        Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).replace("\r\n", "\n").replace('\r', "\n"))),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
        Err(error) => {
            Err(git_error(format!("fatal: the cherry-pick in progress: {what} cannot be read ({error})"), 128))
        }
    };
    let read_text = |name: &str| as_text(name, std::fs::read(git_directory.join(name)));
    let first_line = |text: Option<String>| -> Option<String> {
        text.and_then(|text| {
            let line = text.split('\n').next().unwrap_or("").trim().to_string();
            (!line.is_empty()).then_some(line)
        })
    };
    let pick_head = first_line(as_text("CHERRY_PICK_HEAD", pseudo_bytes(git_directory, Pseudo::CherryPickHead))?);
    let todo_text = read_text("sequencer/todo")?;
    let mut todo: Vec<SequencerStep> = Vec::new();
    let mut reverting = false;
    for line in todo_text.as_deref().unwrap_or("").split('\n') {
        let text = line.trim();
        if text.is_empty() || text.starts_with('#') {
            continue;
        }
        let parts = split_three(text);
        if matches!(parts[0], "revert" | "r") {
            reverting = true;
        }
        if parts.len() >= 2 {
            todo.push(SequencerStep {
                id: parts[1].to_string(),
                subject: parts.get(2).copied().unwrap_or("").to_string(),
            });
        }
    }
    // The sequencer also runs reverts: a revert sequence is not a cherry-pick.
    if reverting {
        todo.clear();
    }
    if pick_head.is_none() && todo.is_empty() {
        return Ok(None);
    }
    let mut options = HashMap::new();
    for line in read_text("sequencer/opts")?.unwrap_or_default().split('\n') {
        if let Some(separator) = line.find('=').filter(|&at| at > 0 && !line.trim_start().starts_with('[')) {
            options.insert(line[..separator].trim().to_lowercase(), line[separator + 1..].trim().to_string());
        }
    }
    let head = if todo_text.is_none() { None } else { first_line(read_text("sequencer/head")?) };
    Ok(Some(SequencerFiles { pick_head, todo, head, options, message: read_text("MERGE_MSG")? }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_become_arguments_in_the_order_the_app_shows_them() {
        assert_eq!(CherryPickOptions::default().arguments(), ["-x"]);
        let all = CherryPickOptions { record_origin: true, no_commit: true, mainline: Some(2) };
        assert_eq!(all.arguments(), ["-x", "-m", "2", "--no-commit"]);
        assert!(CherryPickOptions { record_origin: false, no_commit: false, mainline: None }.arguments().is_empty());
    }

    #[test]
    fn the_sequencer_files_are_read() {
        let root = std::env::temp_dir().join(format!("simplegit-cherry-unit-{}", std::process::id()));
        let git = root.join("git");
        std::fs::create_dir_all(git.join("sequencer")).unwrap();
        std::fs::write(
            git.join("sequencer").join("todo"),
            "pick 1111111 second\r\n# comment\r\npick 2222222 third one\r\n",
        )
        .unwrap();
        std::fs::write(git.join("sequencer").join("head"), "3333333333333333333333333333333333333333\n").unwrap();
        std::fs::write(git.join("sequencer").join("opts"), "[options]\nrecord-origin = true\nmainline = 2\n").unwrap();
        let files = sequencer_files(&git).unwrap().unwrap();
        assert_eq!(files.todo.len(), 2);
        assert_eq!(files.todo[1], SequencerStep { id: "2222222".into(), subject: "third one".into() });
        assert_eq!(files.head.as_deref(), Some("3333333333333333333333333333333333333333"));
        assert_eq!(files.options.get("record-origin").map(String::as_str), Some("true"));
        assert_eq!(files.options.get("mainline").map(String::as_str), Some("2"));
        assert!(files.pick_head.is_none());

        std::fs::write(git.join("sequencer").join("todo"), "revert 1111111 undo\n").unwrap();
        assert!(sequencer_files(&git).unwrap().is_none(), "a revert sequence is not a cherry-pick");
        let _ = std::fs::remove_dir_all(&root);
    }
}
