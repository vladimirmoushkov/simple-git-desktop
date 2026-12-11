//! Port of `Workflow/ChangeSelection.cs`.
//!
//! The Changes selection: one or more files of one section (selecting in one list clears the other) and the primary
//! file, the one whose comparison is shown (the most recently added). Immutable; the workflow replaces it. Items are
//! compared by reference (`Arc::ptr_eq`), as in C#.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::FileItem;

/// C#: `ChangeSection`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ChangeSection {
    #[default]
    Unstaged,
    Staged,
}

impl ChangeSection {
    /// C#: `ChangeSelection.Other`.
    pub fn other(self) -> ChangeSection {
        match self {
            ChangeSection::Staged => ChangeSection::Unstaged,
            ChangeSection::Unstaged => ChangeSection::Staged,
        }
    }
}

/// C#: `ChangeSelection`.
#[derive(Debug, Clone, Default)]
pub struct ChangeSelection {
    section: ChangeSection,
    items: Vec<Arc<FileItem>>,
    primary: Option<Arc<FileItem>>,
}

impl PartialEq for ChangeSelection {
    /// Same files (by reference), same section and same primary.
    fn eq(&self, other: &Self) -> bool {
        self.section == other.section
            && same_item(self.primary.as_ref(), other.primary.as_ref())
            && self.items.len() == other.items.len()
            && self.items.iter().all(|item| other.contains(item))
    }
}

fn same_item(a: Option<&Arc<FileItem>>, b: Option<&Arc<FileItem>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

impl ChangeSelection {
    /// The empty selection (C#: `ChangeSelection.None`).
    pub fn none() -> Self {
        Self::default()
    }

    pub fn new(section: ChangeSection, items: Vec<Arc<FileItem>>, primary: Option<Arc<FileItem>>) -> Self {
        let primary = match primary {
            Some(primary) if items.iter().any(|item| Arc::ptr_eq(item, &primary)) => Some(primary),
            _ => items.last().cloned(),
        };
        ChangeSelection { section, items, primary }
    }

    pub fn section(&self) -> ChangeSection {
        self.section
    }

    pub fn items(&self) -> &[Arc<FileItem>] {
        &self.items
    }

    pub fn primary(&self) -> Option<&Arc<FileItem>> {
        self.primary.as_ref()
    }

    pub fn count(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn single(item: Option<&Arc<FileItem>>) -> Self {
        match item {
            None => Self::none(),
            Some(item) => ChangeSelection::new(
                if item.staged { ChangeSection::Staged } else { ChangeSection::Unstaged },
                vec![item.clone()],
                Some(item.clone()),
            ),
        }
    }

    pub fn contains(&self, item: &Arc<FileItem>) -> bool {
        self.items.iter().any(|selected| Arc::ptr_eq(selected, item))
    }

    // ------------------------------------------------------------------ section commands

    /// Every file of `list`; the primary stays if it is in that section.
    pub fn all(section: ChangeSection, list: &[Arc<FileItem>], current: &ChangeSelection) -> Self {
        let primary = if current.section == section { current.primary.clone() } else { list.first().cloned() };
        ChangeSelection::new(section, list.to_vec(), primary)
    }

    /// The files of `list` that are not selected now (list order).
    pub fn invert(section: ChangeSection, list: &[Arc<FileItem>], current: &ChangeSelection) -> Self {
        let inverted: Vec<Arc<FileItem>> =
            list.iter().filter(|item| !(current.section == section && current.contains(item))).cloned().collect();
        let first = inverted.first().cloned();
        ChangeSelection::new(section, inverted, first)
    }

    pub fn can_select_all(section: ChangeSection, list: &[Arc<FileItem>], current: &ChangeSelection) -> bool {
        !list.is_empty() && (current.section != section || current.count() < list.len())
    }

    pub fn can_clear(section: ChangeSection, current: &ChangeSelection) -> bool {
        current.section == section && !current.is_empty()
    }

    // ------------------------------------------------------------------ after a refresh or a write

    /// Restores the selection by path after the lists were re-read: first in the section that owned it; when none of
    /// those paths remain there (a stage or unstage elsewhere), the same paths in the other section (R32 rule).
    pub fn restore(previous: &ChangeSelection, unstaged: &[Arc<FileItem>], staged: &[Arc<FileItem>]) -> Self {
        if previous.is_empty() {
            return Self::none();
        }
        let paths: HashSet<&str> = previous.items.iter().map(|item| item.path.as_str()).collect();
        for section in [previous.section, previous.section.other()] {
            let list = if section == ChangeSection::Staged { staged } else { unstaged };
            let found: Vec<Arc<FileItem>> =
                list.iter().filter(|item| paths.contains(item.path.as_str())).cloned().collect();
            if found.is_empty() {
                continue;
            }
            let primary = previous
                .primary
                .as_ref()
                .and_then(|old| found.iter().find(|item| item.path == old.path).cloned())
                .or_else(|| found.first().cloned());
            return ChangeSelection::new(section, found, primary);
        }
        Self::none()
    }

    /// Where the selection goes after `moved` left `section` (staged or unstaged): the file that now sits where the
    /// first moved file was, so pressing Space repeatedly walks down the list; when the section is empty, the moved
    /// files in the other section.
    pub fn after_move(
        section: ChangeSection,
        before: &[Arc<FileItem>],
        moved: &HashSet<String>,
        primary_path: Option<&str>,
        unstaged: &[Arc<FileItem>],
        staged: &[Arc<FileItem>],
    ) -> Self {
        let after = if section == ChangeSection::Staged { staged } else { unstaged };
        let remaining: HashMap<&str, &Arc<FileItem>> =
            after.iter().filter(|item| !moved.contains(&item.path)).map(|item| (item.path.as_str(), item)).collect();
        let anchor = before.iter().position(|item| moved.contains(&item.path));
        if !remaining.is_empty() {
            if let Some(anchor) = anchor {
                for item in &before[anchor..] {
                    if !moved.contains(&item.path)
                        && let Some(next) = remaining.get(item.path.as_str())
                    {
                        return Self::single(Some(next));
                    }
                }
                for item in before[..anchor].iter().rev() {
                    if let Some(previous) = remaining.get(item.path.as_str()) {
                        return Self::single(Some(previous));
                    }
                }
            }
            return Self::single(after.iter().find(|item| !moved.contains(&item.path)));
        }
        let other = if section == ChangeSection::Staged { unstaged } else { staged };
        let followed: Vec<Arc<FileItem>> = other.iter().filter(|item| moved.contains(&item.path)).cloned().collect();
        if !followed.is_empty() {
            let primary = followed
                .iter()
                .find(|item| Some(item.path.as_str()) == primary_path)
                .cloned()
                .or_else(|| followed.first().cloned());
            return ChangeSelection::new(section.other(), followed, primary);
        }
        // Nothing to follow (for example the files were discarded meanwhile): the first file anywhere.
        Self::single(unstaged.first().or(staged.first()))
    }

    /// "Stage 1 file", "Stage 3 files" (R32: "Stage selected files" with none).
    pub fn count_label(verb: &str, count: usize) -> String {
        match count {
            0 => format!("{verb} selected files"),
            1 => format!("{verb} 1 file"),
            _ => format!("{verb} {} files", group(count)),
        }
    }
}

/// "12,345" (C#'s `N0` in the invariant culture).
pub(crate) fn group(value: usize) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, c) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}
