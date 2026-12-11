//! Port of `Workflow/Items.cs`.
//!
//! Row view models: a changed file (`FileItem`) and a commit (`CommitItem`). Both are built off the UI thread and
//! shared as `Arc`, so a refresh can keep the very row objects a list shows (C#: reference equality of the items).
//!
//! Deviations: Core's `Change` does not carry `ChangedInside`, `CommitMoved` or `CanStage` yet (the submodule scan is a
//! later port), so a submodule row's tag is "moved" for a changed gitlink and "submodule" otherwise, `inside_count` is
//! always `None` and every row can be staged. `CommitItem`'s marks (`is_unpushed`, `can_undo`, `is_missing`,
//! `is_present`) are atomics instead of notifying properties: the History workflow notifies when it changes them.
//! The colour classes (`IsAdded` …) stay with the views, which map `FileStatusKind` to the palette.

use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{DateTime, FixedOffset, TimeDelta, Utc};
use gpui::SharedString;
use sgd_core::{Change, Commit, CommitFile};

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
    /// For a submodule with changes inside: how many, when known (always None until the submodule scan is ported).
    pub inside_count: Option<i32>,
    /// The submodule's tag ("moved", "submodule"); None for a file.
    pub submodule_tag: Option<String>,
}

impl FileItem {
    /// The caption's words (also read aloud with the row).
    pub const CHANGED_INSIDE_CAPTION: &'static str = "changed inside";
    /// The caption of a submodule checked out at another commit than the recorded one.
    pub const MOVED_CAPTION: &'static str = "moved";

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
    ) -> FileItem {
        let (name, directory) = match path.rfind('/') {
            Some(slash) => (&path[slash + 1..], &path[..slash]),
            None => (path, ""),
        };
        let mut tooltip = match old_path {
            Some(old) if old != path => format!("{word}: {old} → {path}"),
            _ => format!("{word}: {path}"),
        };
        let submodule_tag = describe_submodule(change.as_ref(), staged);
        if change.as_ref().is_some_and(|change| change.is_submodule) {
            tooltip.push('\n');
            tooltip.push_str(&submodule_tooltip(change.as_ref().unwrap(), staged));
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
            inside_count: None,
            submodule_tag,
        }
    }

    pub fn from_change(change: &Change, staged: bool) -> FileItem {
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
        )
    }

    pub fn from_commit_file(file: &CommitFile) -> FileItem {
        let (letter, word, kind) = describe(file.code);
        FileItem::new(&file.path, file.old_path.as_deref(), letter, word, kind, false, None, Some(file.clone()), None)
    }

    pub fn has_directory(&self) -> bool {
        !self.directory.is_empty()
    }

    /// The row is a submodule (a gitlink).
    pub fn is_submodule(&self) -> bool {
        self.change.as_ref().is_some_and(|change| change.is_submodule)
    }

    /// A staged row can always be unstaged. An unstaged row can be staged unless it is a submodule whose only change
    /// is inside its own checkout (Git has nothing to record for it in this repository; those changes are committed in
    /// the submodule). Core's `Change` does not say that yet (the submodule scan is a later port), so every row can be
    /// staged. C#: `CanStage`.
    pub fn can_stage(&self) -> bool {
        true
    }

    /// The disabled stage button's tooltip, and what Space or Enter on the row says. C#: `StageBlockedReason`.
    pub fn stage_blocked_reason(&self) -> String {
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

/// C#: `FileItem.DescribeSubmodule`, without the "changed inside" captions (see the module's deviations).
fn describe_submodule(change: Option<&Change>, staged: bool) -> Option<String> {
    let change = change?;
    if !change.is_submodule || change.is_untracked || change.is_unmerged {
        return None;
    }
    let code = if staged { change.index_code } else { change.worktree_code };
    Some(if code == 'M' { FileItem::MOVED_CAPTION } else { "submodule" }.to_string())
}

/// C#: `FileItem.SubmoduleTooltip`, for the cases Core reports today.
fn submodule_tooltip(change: &Change, staged: bool) -> String {
    let code = if staged { change.index_code } else { change.worktree_code };
    if code != 'M' || change.is_untracked || change.is_unmerged {
        "A submodule: a repository inside this one.".to_string()
    } else if staged {
        "A submodule: the staged commit is not the one the last commit records. Commit to record it.".to_string()
    } else {
        "A submodule checked out at another commit than the recorded one. Stage it to record the new commit."
            .to_string()
    }
}

/// A commit row: subject, then short ID, author and relative date. C#: `CommitItem`.
#[derive(Debug)]
pub struct CommitItem {
    pub commit: Commit,
    pub subject: SharedString,
    /// The commit date, for the relative-date control (its tooltip shows the absolute local date).
    pub when: Option<DateTime<FixedOffset>>,
    pub relative_date: SharedString,
    pub absolute_date: SharedString,
    pub meta: SharedString,
    pub tooltip: SharedString,
    pub short_id: SharedString,
    pub author: SharedString,
    is_unpushed: AtomicBool,
    is_missing: AtomicBool,
    is_present: AtomicBool,
    can_undo: AtomicBool,
}

impl CommitItem {
    pub fn new(commit: Commit, now: DateTime<Utc>) -> CommitItem {
        let subject: SharedString =
            if commit.subject.is_empty() { "(no message)".into() } else { commit.subject.clone().into() };
        let when = DateTime::parse_from_rfc3339(&commit.date).ok();
        let relative_date = match &when {
            Some(date) => RelativeTimeFormatter::relative_at(date, &now),
            None => commit.date.clone(),
        };
        let absolute_date = match &when {
            Some(date) => RelativeTimeFormatter::absolute(date),
            None => commit.date.clone(),
        };
        let meta = format!("{} · {} · {relative_date}", commit.short_id(), commit.author);
        let tooltip = format!("{}\n{}\n{absolute_date}", commit.id, commit.author);
        CommitItem {
            short_id: commit.short_id().to_string().into(),
            author: commit.author.clone().into(),
            subject,
            when,
            relative_date: relative_date.into(),
            absolute_date: absolute_date.into(),
            meta: meta.into(),
            tooltip: tooltip.into(),
            commit,
            is_unpushed: AtomicBool::new(false),
            is_missing: AtomicBool::new(false),
            is_present: AtomicBool::new(false),
            can_undo: AtomicBool::new(false),
        }
    }

    /// "  ·  Author  ·  relative date".
    pub fn byline(&self) -> String {
        format!("  ·  {}  ·  {}", self.commit.author, self.relative_date)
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
    pub fn accessible_name(&self) -> String {
        let mut text =
            format!("{}, {}, {}, {}", self.subject, self.commit.short_id(), self.commit.author, self.relative_date);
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
