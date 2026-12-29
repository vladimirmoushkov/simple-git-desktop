//! Port of `Workflow/Items.cs`.
//!
//! Row view models: a changed file (`FileItem`) and a commit (`CommitItem`). Both are built off the UI thread and
//! shared as `Arc`, so a refresh can keep the very row objects a list shows (C#: reference equality of the items).
//!
//! Deviations: `FileItem::from_change` takes the submodule scan's count as `from_change_with_inside` (C#: the
//! optional `insideCount`). `CommitItem`'s marks (`is_unpushed`, `can_undo`, `is_missing`,
//! `is_present`) are atomics instead of notifying properties: the History workflow notifies when it changes them.
//! The colour classes (`IsAdded` …) stay with the views, which map `FileStatusKind` to the palette.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{DateTime, FixedOffset, TimeDelta, Utc};
use gpui::SharedString;
use sgd_core::{Change, Commit, CommitFile, Git, RepositoryLocation, WriteKind};

use super::ConflictKind;
use crate::formatting::RelativeTimeFormatter;

/// C#: `FileStatusKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileStatusKind {
    Added,
    Modified,
    Deleted,
    Renamed,
    Untracked,
    Conflict,
}

/// A file row in Changes or a commit's file list. C#: `FileItem`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileItem {
    pub path: String,
    pub old_path: Option<String>,
    pub name: SharedString,
    pub directory: SharedString,
    pub letter: SharedString,
    pub status_word: String,
    pub status_kind: FileStatusKind,
    pub staged: bool,
    pub change: Option<Change>,
    pub commit_file: Option<CommitFile>,
    pub tooltip: SharedString,
    /// For a conflicted file: Git's unmerged state; else None.
    pub conflict: Option<ConflictKind>,
    /// For a submodule whose checkout has changes: how many (status entries inside it, an untracked folder counting
    /// once), when the submodule scan has read them; None when unknown (Git's recursive status says only yes or no).
    pub inside_count: Option<i32>,
    /// The submodule's tag: "moved", "2 changed inside", "moved · changed inside", "submodule"; None for a file.
    pub submodule_tag: Option<String>,
    /// Why the row can't be staged (a staged row: unstaged) in this repository: the built-in engine only reads it.
    pub write_blocked: Option<&'static str>,
}

impl FileItem {
    /// The caption's words (also read aloud with the row).
    pub const CHANGED_INSIDE_CAPTION: &'static str = "changed inside";
    /// The caption of a submodule checked out at another commit than the recorded one.
    pub const MOVED_CAPTION: &'static str = "moved";
    /// The row's tooltip adds what the caption means.
    pub const CHANGED_INSIDE_TOOLTIP: &'static str =
        "The submodule has modified or untracked files in its own checkout.";
    /// `inside_count` of a submodule whose changes inside could not be read.
    pub const INSIDE_UNKNOWN: i32 = -1;
    /// What the tooltip says then: nothing is claimed about the files.
    pub const INSIDE_UNKNOWN_TOOLTIP: &'static str = "It is not known whether the submodule has modified or untracked files in its own checkout: reading them failed.";

    #[allow(clippy::too_many_arguments)]
    fn new(
        path: &str,
        old_path: Option<&str>,
        letter: char,
        word: String,
        kind: FileStatusKind,
        staged: bool,
        change: Option<Change>,
        commit_file: Option<CommitFile>,
        conflict: Option<ConflictKind>,
        inside_count: Option<i32>,
    ) -> FileItem {
        let (name, directory) = match path.rfind('/') {
            Some(slash) => (&path[slash + 1..], &path[..slash]),
            None => (path, ""),
        };
        let mut tooltip = match old_path {
            Some(old) if old != path => format!("{word}: {old} → {path}"),
            _ => format!("{word}: {path}"),
        };
        let submodule_tag = describe_submodule(change.as_ref(), staged, inside_count);
        if change.as_ref().is_some_and(|change| change.is_submodule) {
            tooltip.push('\n');
            tooltip.push_str(&submodule_tooltip(change.as_ref().unwrap(), staged, inside_count));
        }
        FileItem {
            path: path.to_string(),
            old_path: old_path.map(str::to_string),
            name: SharedString::from(name.to_string()),
            directory: SharedString::from(directory.to_string()),
            letter: SharedString::from(letter.to_string()),
            status_word: word,
            status_kind: kind,
            staged,
            change,
            commit_file,
            tooltip: tooltip.into(),
            conflict,
            inside_count,
            submodule_tag,
            write_blocked: None,
        }
    }

    /// Marks the rows of a repository that can't be staged or unstaged (new lists, not shown yet).
    pub(crate) fn block_writes(
        git: &Git,
        location: &RepositoryLocation,
        unstaged: &mut [Arc<FileItem>],
        staged: &mut [Arc<FileItem>],
    ) {
        for (rows, write) in [(unstaged, WriteKind::Stage), (staged, WriteKind::Unstage)] {
            if let Some(reason) = git.write_blocked(location, write) {
                rows.iter_mut().for_each(|row| Arc::make_mut(row).write_blocked = Some(reason));
            }
        }
    }

    pub fn from_change(change: &Change, staged: bool) -> FileItem {
        FileItem::from_change_with_inside(change, staged, None)
    }

    /// `inside_count`: for a submodule with changes inside, how many, when known (the submodule scan).
    pub fn from_change_with_inside(change: &Change, staged: bool, inside_count: Option<i32>) -> FileItem {
        let code = if staged { change.index_code } else { change.worktree_code };
        let conflict = change.is_unmerged.then(|| ConflictKind::for_codes(change.index_code, change.worktree_code));
        let (letter, word, kind) = match &conflict {
            Some(conflict) => ('!', conflict.label(), FileStatusKind::Conflict),
            None if change.is_untracked => ('U', "Untracked".to_string(), FileStatusKind::Untracked),
            None => describe(code),
        };
        FileItem::new(
            &change.path,
            change.old_path.as_deref(),
            letter,
            word,
            kind,
            staged,
            Some(change.clone()),
            None,
            conflict,
            inside_count,
        )
    }

    pub fn from_commit_file(file: &CommitFile) -> FileItem {
        let (letter, word, kind) = describe(file.code);
        FileItem::new(
            &file.path,
            file.old_path.as_deref(),
            letter,
            word,
            kind,
            false,
            None,
            Some(file.clone()),
            None,
            None,
        )
    }

    pub fn has_directory(&self) -> bool {
        !self.directory.is_empty()
    }

    /// "changed inside", or "2 changed inside" when the count is known. C#: `InsideCaption`.
    pub fn inside_caption(count: Option<i32>) -> String {
        match count {
            Some(count) if count >= super::submodule_scan::INSIDE_LIMIT as i32 => {
                format!("{}+ {}", super::group(super::submodule_scan::INSIDE_LIMIT), Self::CHANGED_INSIDE_CAPTION)
            }
            Some(count) if count > 0 => format!("{} {}", super::group(count as usize), Self::CHANGED_INSIDE_CAPTION),
            _ => Self::CHANGED_INSIDE_CAPTION.to_string(),
        }
    }

    /// The row is a submodule (a gitlink).
    pub fn is_submodule(&self) -> bool {
        self.change.as_ref().is_some_and(|change| change.is_submodule)
    }

    /// A submodule with modified or untracked files in its own checkout: the row's "changed inside" caption.
    pub fn changed_inside(&self) -> bool {
        self.change.as_ref().is_some_and(|change| change.changed_inside)
    }

    /// The row's stage button does something: false for a submodule whose only change is inside its own checkout (Git
    /// has nothing to record in the superproject; those changes are committed in the submodule). Staged rows can
    /// always be unstaged, unless the repository is only read (`write_blocked`). C#: `CanStage`.
    pub fn can_stage(&self) -> bool {
        self.write_blocked.is_none() && (self.staged || self.change.as_ref().is_none_or(Change::can_stage))
    }

    /// The disabled stage button's tooltip, and what Space or Enter on the row says. C#: `StageBlockedReason`.
    pub fn stage_blocked_reason(&self) -> String {
        if let Some(reason) = self.write_blocked {
            return reason.to_string();
        }
        format!("Nothing to stage: {}'s changes are inside the submodule. Open it to commit them there.", self.name)
    }

    pub fn is_conflict(&self) -> bool {
        self.status_kind == FileStatusKind::Conflict
    }

    /// A rename or copy with a different source path: rows show "old → new".
    pub fn has_old_path(&self) -> bool {
        self.old_path.as_ref().is_some_and(|old| *old != self.path)
    }

    /// "old/path → new/path" for renames, else the path.
    pub fn rename_text(&self) -> String {
        match &self.old_path {
            Some(old) if *old != self.path => format!("{old} → {}", self.path),
            _ => self.path.clone(),
        }
    }

    /// What a screen reader says for the row: "README.md in docs, Modified, staged".
    pub fn accessible_name(&self) -> String {
        let spoken = self.status_word.replace(" · ", ", ");
        let mut text = if self.has_directory() {
            format!("{} in {}, {spoken}", self.name, self.directory)
        } else {
            format!("{}, {spoken}", self.name)
        };
        if self.has_old_path() {
            text.push_str(&format!(" from {}", self.old_path.as_deref().unwrap_or_default()));
        }
        if let Some(tag) = &self.submodule_tag {
            if tag == "submodule" {
                text.push_str(", submodule");
            } else {
                text.push_str(&format!(", submodule, {}", tag.replace(" · ", ", ")));
            }
        }
        if self.change.is_some() && self.staged {
            text.push_str(", staged");
        }
        text
    }

    /// Accessible name of the row's stage or unstage button ("Stage README.md").
    pub fn stage_action_name(&self) -> String {
        if self.staged { format!("Unstage {}", self.name) } else { format!("Stage {}", self.name) }
    }

    /// Same file in the same state (a refresh can keep the row object).
    pub fn same_as(&self, other: &FileItem) -> bool {
        self.staged == other.staged
            && self.change == other.change
            && self.commit_file == other.commit_file
            && self.inside_count == other.inside_count
            && self.write_blocked == other.write_blocked
    }
}

fn describe(code: char) -> (char, String, FileStatusKind) {
    let (letter, word, kind) = match code {
        'A' => ('A', "Added", FileStatusKind::Added),
        'D' => ('D', "Deleted", FileStatusKind::Deleted),
        'R' => ('R', "Renamed", FileStatusKind::Renamed),
        'C' => ('R', "Copied", FileStatusKind::Renamed),
        'T' => ('M', "Type changed", FileStatusKind::Modified),
        _ => ('M', "Modified", FileStatusKind::Modified),
    };
    (letter, word.to_string(), kind)
}

/// C#: `FileItem.DescribeSubmodule`.
fn describe_submodule(change: Option<&Change>, staged: bool, inside_count: Option<i32>) -> Option<String> {
    let change = change?;
    if !change.is_submodule || change.is_untracked || change.is_unmerged {
        return None;
    }
    let code = if staged { change.index_code } else { change.worktree_code };
    if code != 'M' {
        return Some("submodule".to_string());
    }
    if staged {
        return Some(FileItem::MOVED_CAPTION.to_string());
    }
    Some(if change.commit_moved {
        if change.changed_inside {
            format!("{} · {}", FileItem::MOVED_CAPTION, FileItem::inside_caption(inside_count))
        } else {
            FileItem::MOVED_CAPTION.to_string()
        }
    } else {
        FileItem::inside_caption(inside_count)
    })
}

/// C#: `FileItem.SubmoduleTooltip`.
fn submodule_tooltip(change: &Change, staged: bool, inside_count: Option<i32>) -> String {
    let code = if staged { change.index_code } else { change.worktree_code };
    if code != 'M' || change.is_untracked || change.is_unmerged {
        return "A submodule: a repository inside this one.".to_string();
    }
    if staged {
        return "A submodule: the staged commit is not the one the last commit records. Commit to record it."
            .to_string();
    }
    let inside = if !change.changed_inside {
        String::new()
    } else {
        let mut text = if inside_count == Some(FileItem::INSIDE_UNKNOWN) {
            FileItem::INSIDE_UNKNOWN_TOOLTIP.to_string()
        } else {
            FileItem::CHANGED_INSIDE_TOOLTIP.to_string()
        };
        if let Some(count) = inside_count.filter(|count| *count > 0) {
            text.push_str(&format!(" ({} change{})", super::group(count as usize), if count == 1 { "" } else { "s" }));
        }
        text
    };
    if change.commit_moved {
        let mut text = "A submodule checked out at another commit than the recorded one. Stage it to record the new \
                        commit."
            .to_string();
        if !inside.is_empty() {
            text.push('\n');
            text.push_str(&inside);
        }
        text
    } else {
        format!("{inside}\nNothing to stage here: open it to commit them there.")
    }
}

/// A commit row: subject, then short ID, author and relative date. C#: `CommitItem`.
#[derive(Debug)]
pub struct CommitItem {
    pub commit: Commit,
    pub subject: SharedString,
    /// The commit date, for the relative-date control (its tooltip shows the absolute local date).
    pub when: Option<DateTime<FixedOffset>>,
    pub absolute_date: SharedString,
    pub tooltip: SharedString,
    pub short_id: SharedString,
    pub author: SharedString,
    /// In the history of one file: what this commit did to it.
    pub file: Option<CommitFile>,
    /// In the history of one file: "was src/old.rs", where the commit had it under another name, or "renamed to
    /// src/new.rs", where it left this name.
    pub was: Option<SharedString>,
    /// The name the newest commit of one file's history moved the file to: its history goes on there.
    pub renamed_to: Option<String>,
    is_unpushed: AtomicBool,
    is_missing: AtomicBool,
    is_present: AtomicBool,
    can_undo: AtomicBool,
}

impl CommitItem {
    pub fn new(commit: Commit) -> CommitItem {
        let subject: SharedString =
            if commit.subject.is_empty() { "(no message)".into() } else { commit.subject.clone().into() };
        let when = DateTime::parse_from_rfc3339(&commit.date).ok();
        let absolute_date = match &when {
            Some(date) => RelativeTimeFormatter::absolute(date),
            None => commit.date.clone(),
        };
        // (the subject first: the row and the detail cut a long one, and nothing else shows it whole)
        let tooltip = format!("{subject}\n{}\n{}\n{absolute_date}", commit.id, commit.author);
        CommitItem {
            short_id: commit.short_id().to_string().into(),
            author: commit.author.clone().into(),
            subject,
            when,
            absolute_date: absolute_date.into(),
            tooltip: tooltip.into(),
            commit,
            file: None,
            was: None,
            renamed_to: None,
            is_unpushed: AtomicBool::new(false),
            is_missing: AtomicBool::new(false),
            is_present: AtomicBool::new(false),
            can_undo: AtomicBool::new(false),
        }
    }

    /// A row of the history of the file `path`: `file` is what the commit did to it.
    pub fn of_file(commit: Commit, file: Option<CommitFile>, path: &str, renamed_to: Option<String>) -> CommitItem {
        let mut item = CommitItem::new(commit);
        let was = file.as_ref().and_then(|file| match file.old_path.as_deref().filter(|old| *old != path) {
            Some(old) if file.code == 'C' => Some(format!("copied from {old}")),
            Some(old) => Some(format!("was {old}")),
            None => (file.path != path).then(|| format!("was {}", file.path)),
        });
        let was = renamed_to.as_ref().map(|to| format!("renamed to {to}")).or(was);
        // (a name that is not text cannot be asked for again: it is said, and no more)
        item.renamed_to = renamed_to.filter(|to| !to.contains(char::REPLACEMENT_CHARACTER));
        if let Some(was) = was {
            item.tooltip = format!("{}\n{was}", item.tooltip).into();
            item.was = Some(was.into());
        }
        item.file = file;
        item
    }

    /// "5 days ago". Counted when it is shown: a row stays on the screen for hours.
    pub fn age(&self, now: DateTime<Utc>) -> String {
        match &self.when {
            Some(date) => RelativeTimeFormatter::relative_at(date, &now),
            None => self.commit.date.clone(),
        }
    }

    /// "1f970a32 · Author · 5 days ago[ · was src/old.rs]".
    pub fn meta(&self, now: DateTime<Utc>) -> String {
        let was = self.was.as_ref().map(|was| format!(" · {was}")).unwrap_or_default();
        format!("{} · {} · {}{was}", self.short_id, self.author, self.age(now))
    }

    pub fn first_parent(&self) -> Option<&str> {
        self.commit.parents.first().map(String::as_str)
    }

    pub fn is_merge(&self) -> bool {
        self.commit.parents.len() > 1
    }

    pub fn is_root(&self) -> bool {
        self.commit.parents.is_empty()
    }

    /// The commit is on this branch but not on its upstream (History shows a mark).
    pub fn is_unpushed(&self) -> bool {
        self.is_unpushed.load(Ordering::Relaxed)
    }

    /// Sets the mark; true when it changed.
    pub fn set_unpushed(&self, value: bool) -> bool {
        self.is_unpushed.swap(value, Ordering::Relaxed) != value
    }

    /// Another branch is shown and the checked-out branch lacks this commit (set by the branch view, a later port).
    pub fn is_missing(&self) -> bool {
        self.is_missing.load(Ordering::Relaxed)
    }

    pub fn set_missing(&self, value: bool) -> bool {
        self.is_missing.swap(value, Ordering::Relaxed) != value
    }

    /// Another branch is shown and the checked-out branch has this commit or its change: the row is muted.
    pub fn is_present(&self) -> bool {
        self.is_present.load(Ordering::Relaxed)
    }

    pub fn set_present(&self, value: bool) -> bool {
        self.is_present.swap(value, Ordering::Relaxed) != value
    }

    /// The row offers Undo (the current tip, eligible right now).
    pub fn can_undo(&self) -> bool {
        self.can_undo.load(Ordering::Relaxed)
    }

    pub fn set_can_undo(&self, value: bool) -> bool {
        self.can_undo.swap(value, Ordering::Relaxed) != value
    }

    /// What a screen reader says for the row: "Subject, 1f970a32, Author, 5 days ago[, not pushed]".
    pub fn accessible_name(&self, now: DateTime<Utc>) -> String {
        let mut text = format!("{}, {}, {}, {}", self.subject, self.short_id, self.author, self.age(now));
        if let Some(was) = &self.was {
            text.push_str(&format!(", {was}"));
        }
        if self.is_unpushed() {
            text.push_str(", not pushed");
        }
        if self.is_missing() {
            text.push_str(", not on the checked-out branch");
        } else if self.is_present() {
            text.push_str(", already on the checked-out branch");
        }
        text
    }

    /// C#: `CommitItem.Relative`.
    pub fn relative(age: TimeDelta) -> String {
        RelativeTimeFormatter::relative(age)
    }
}
