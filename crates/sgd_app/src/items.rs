//! Row view models: a changed file and a commit, built off the UI thread.

use chrono::{DateTime, Utc};
use gpui::{Hsla, SharedString};
use sgd_core::{Change, Commit, CommitFile, DiffKind, DiffRequest, RepositoryLocation};

use crate::palette::Palette;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StatusKind {
    Added,
    Modified,
    Deleted,
    Renamed,
    Untracked,
    Conflict,
}

impl StatusKind {
    pub fn color(self, palette: &Palette) -> Hsla {
        match self {
            StatusKind::Added | StatusKind::Untracked => palette.status_added,
            StatusKind::Modified => palette.status_modified,
            StatusKind::Deleted => palette.status_deleted,
            StatusKind::Renamed => palette.status_renamed,
            StatusKind::Conflict => palette.status_conflict,
        }
    }
}

/// A file row in Changes or a commit's file list.
#[derive(Clone, Debug)]
pub struct FileRow {
    pub path: String,
    pub old_path: Option<String>,
    pub name: SharedString,
    pub dir: SharedString,
    pub letter: SharedString,
    pub word: &'static str,
    pub kind: StatusKind,
    pub staged: bool,
    pub change: Option<Change>,
    pub tooltip: SharedString,
    pub is_submodule: bool,
}

fn describe(code: char) -> (&'static str, &'static str, StatusKind) {
    match code {
        'A' => ("A", "Added", StatusKind::Added),
        'D' => ("D", "Deleted", StatusKind::Deleted),
        'R' => ("R", "Renamed", StatusKind::Renamed),
        'C' => ("R", "Copied", StatusKind::Renamed),
        'T' => ("M", "Type changed", StatusKind::Modified),
        _ => ("M", "Modified", StatusKind::Modified),
    }
}

fn split(path: &str) -> (SharedString, SharedString) {
    match path.rfind('/') {
        Some(slash) => (path[slash + 1..].to_string().into(), path[..slash].to_string().into()),
        None => (path.to_string().into(), "".into()),
    }
}

impl FileRow {
    pub fn from_change(change: &Change, staged: bool) -> FileRow {
        let code = if staged { change.index_code } else { change.worktree_code };
        let (letter, word, kind) = if change.is_unmerged {
            ("!", "Conflict", StatusKind::Conflict)
        } else if change.is_untracked {
            ("U", "Untracked", StatusKind::Untracked)
        } else {
            describe(code)
        };
        let (name, dir) = split(&change.path);
        let old_path = change.old_path.clone().filter(|old| *old != change.path);
        let tooltip = match &old_path {
            Some(old) => format!("{word}: {old} → {}", change.path),
            None => format!("{word}: {}", change.path),
        };
        FileRow {
            path: change.path.clone(),
            old_path,
            name,
            dir,
            letter: letter.into(),
            word,
            kind,
            staged,
            change: Some(change.clone()),
            tooltip: tooltip.into(),
            is_submodule: change.is_submodule,
        }
    }

    pub fn from_commit_file(file: &CommitFile) -> FileRow {
        let (letter, word, kind) = describe(file.code);
        let (name, dir) = split(&file.path);
        let old_path = file.old_path.clone().filter(|old| *old != file.path);
        let tooltip = match &old_path {
            Some(old) => format!("{word}: {old} → {}", file.path),
            None => format!("{word}: {}", file.path),
        };
        FileRow {
            path: file.path.clone(),
            old_path,
            name,
            dir,
            letter: letter.into(),
            word,
            kind,
            staged: false,
            change: None,
            tooltip: tooltip.into(),
            is_submodule: false,
        }
    }

    /// The comparison request for a Changes row (`ChangesWorkflow.RequestFor`).
    pub fn request(&self, location: &RepositoryLocation) -> Option<DiffRequest> {
        let change = self.change.as_ref()?;
        let directory = location.worktree_path.clone()?;
        let kind = if change.is_unmerged {
            DiffKind::Conflict
        } else if self.staged {
            DiffKind::Index
        } else if change.is_untracked {
            DiffKind::Untracked
        } else {
            DiffKind::Worktree
        };
        Some(DiffRequest {
            directory,
            path: change.path.clone(),
            old_path: change.old_path.clone(),
            kind,
            commit: None,
            parent: None,
            ignore_whitespace: false,
            full_context: false,
        })
    }

    /// The comparison request for a file of `commit` against `parent`.
    pub fn commit_request(&self, location: &RepositoryLocation, commit: &str, parent: Option<&str>) -> DiffRequest {
        DiffRequest {
            directory: location.command_directory().clone(),
            path: self.path.clone(),
            old_path: self.old_path.clone(),
            kind: DiffKind::Commit,
            commit: Some(commit.to_string()),
            parent: parent.map(str::to_string),
            ignore_whitespace: false,
            full_context: false,
        }
    }
}

/// A commit row: subject, then short ID, author and relative date.
#[derive(Clone, Debug)]
pub struct CommitRow {
    pub commit: Commit,
    pub subject: SharedString,
    pub short_id: SharedString,
    pub author: SharedString,
    pub relative: SharedString,
    pub tooltip: SharedString,
    pub search_key: String,
}

impl CommitRow {
    pub fn new(commit: Commit, now: DateTime<Utc>) -> CommitRow {
        let (relative, absolute) = crate::format::dates(&commit.date, now);
        let subject: SharedString =
            if commit.subject.is_empty() { "(no message)".into() } else { commit.subject.clone().into() };
        let tooltip = format!("{}\n{}\n{}", commit.id, commit.author, absolute);
        let search_key = format!("{} {}", commit.id, commit.subject).to_lowercase();
        CommitRow {
            short_id: commit.short_id().to_string().into(),
            author: commit.author.clone().into(),
            relative: relative.into(),
            tooltip: tooltip.into(),
            subject,
            search_key,
            commit,
        }
    }
}
