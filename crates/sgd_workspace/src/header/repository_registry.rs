//! Port of `Header/RepositoryRegistry.cs`: the repository registry's entries in settings and the names the clone and
//! worktree dialogs suggest (`RepositoryRegistry`), and R32's worktree action rules (`WorktreeRules`, in the same C#
//! file). What else is saved per repository (identity choice, remote authentication) belongs to the settings feature
//! (`HeaderHooks::forget_repository`).

use std::io;
use std::path::{Path, PathBuf};

use sgd_core::{Git, RepositoryLocation, Worktree};

use crate::settings::{AppSettings, PathKeys};

/// C#: `RepositoryRegistry`.
pub struct RepositoryRegistry;

impl RepositoryRegistry {
    /// Removes every registry entry of the repository (call inside `SettingsStore::update`). Returns the caption of
    /// the removed entry, or `None` when it was not registered.
    pub fn remove_entry(settings: &mut AppSettings, common_directory: &str) -> Option<String> {
        let caption = settings
            .recent
            .iter()
            .find(|item| PathKeys::same(Some(&item.common_directory), Some(common_directory)))
            .map(|entry| entry.caption());
        settings.recent.retain(|item| !PathKeys::same(Some(&item.common_directory), Some(common_directory)));
        caption
    }

    /// "orchard" for `https://host/team/orchard.git` or `git@host:team/orchard.git`; `None` when unclear.
    pub fn repository_name_from_url(url: Option<&str>) -> Option<String> {
        let url = url?.trim();
        if url.is_empty() {
            return None;
        }
        let text = url.trim_end_matches(['/', '\\']);
        let name = match text.rfind(['/', '\\', ':']) {
            Some(cut) => &text[cut + 1..],
            None => text,
        };
        let name = match name.len().checked_sub(4).filter(|at| name.is_char_boundary(*at)) {
            Some(at) if name[at..].eq_ignore_ascii_case(".git") => &name[..at],
            _ => name,
        };
        let name: String = name.chars().filter(|character| !is_invalid_file_name_char(*character)).collect();
        let name = name.trim_matches(|c| c == '.' || c == ' ');
        (!name.is_empty()).then(|| name.to_string())
    }

    /// A worktree folder next to the main checkout: `<parent>\<repository>-<branch slug>`.
    pub fn suggest_worktree_folder(main_path: &str, repository_name: &str, branch: &str) -> String {
        let trimmed = main_path.trim_end_matches(['/', '\\']);
        let parent = Path::new(trimmed).parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(main_path));
        let slug = Self::slug(branch);
        let name = if slug.is_empty() { repository_name.to_string() } else { format!("{repository_name}-{slug}") };
        parent.join(name).to_string_lossy().into_owned()
    }

    /// The last path segment of a branch name, safe as a folder name ("feature/redirect-cleanup" →
    /// "redirect-cleanup").
    pub fn slug(branch: &str) -> String {
        let last = branch.trim().split('/').rfind(|part| !part.is_empty()).unwrap_or("");
        let text: String = last
            .chars()
            .map(
                |character| {
                    if is_invalid_file_name_char(character) || character.is_whitespace() { '-' } else { character }
                },
            )
            .collect();
        text.trim_matches(|c| c == '-' || c == '.').to_string()
    }

    /// A quick check of a new branch name against Git's ref rules (`git check-ref-format --branch`); Git has the
    /// last word, this only catches typing mistakes before a write starts. `None` when the name looks valid.
    pub fn branch_name_problem(name: Option<&str>) -> Option<String> {
        let name = match name {
            Some(name) if !name.trim().is_empty() => name,
            _ => return Some("Enter a branch name.".into()),
        };
        if name != name.trim() {
            return Some("A branch name cannot start or end with a space.".into());
        }
        if name.starts_with('-') {
            return Some("A branch name cannot start with “-”.".into());
        }
        if name == "HEAD" || name == "@" {
            return Some(format!("“{name}” is reserved by Git."));
        }
        if name.chars().any(|c| c.is_control() || matches!(c, ' ' | '~' | '^' | ':' | '?' | '*' | '[' | '\\')) {
            return Some("A branch name cannot contain spaces or any of ~ ^ : ? * [ \\.".into());
        }
        if name.contains("..") || name.contains("@{") || name.contains("//") {
            return Some("A branch name cannot contain “..”, “@{” or “//”.".into());
        }
        if name.ends_with('/')
            || name.starts_with('/')
            || name.ends_with('.')
            || name.ends_with(".lock")
            || name.split('/').any(|part| part.starts_with('.'))
        {
            return Some(
                "A branch name cannot start or end with “/”, end with “.” or “.lock”, or have a part starting with “.”."
                    .into(),
            );
        }
        None
    }
}

/// C#: `Path.GetInvalidFileNameChars()` of the running OS.
fn is_invalid_file_name_char(character: char) -> bool {
    if cfg!(windows) {
        character.is_control() || matches!(character, '"' | '<' | '>' | '|' | ':' | '*' | '?' | '\\' | '/')
    } else {
        matches!(character, '/' | '\0')
    }
}

/// R32's worktree action rules (`MainWindow.Worktrees.cs:12-27, 114-145`), applied per row. C#: `WorktreeRules`.
pub struct WorktreeRules;

impl WorktreeRules {
    /// Lock and delete apply to linked worktrees: not the main checkout, not bare, not missing.
    pub fn is_linked(tree: &Worktree) -> bool {
        !tree.is_main && !tree.is_bare && !tree.is_prunable
    }

    /// Move: a linked, unlocked worktree, also a Missing one: its folder can have been moved, by hand or by a move that was
    /// stopped halfway, and "Move…" is where the person says where it is now. (Not one that Delete finishes.)
    pub fn can_move(tree: &Worktree) -> bool {
        !tree.is_main && !tree.is_bare && !tree.is_locked && !tree.removal_pending
    }

    pub fn can_lock(tree: &Worktree) -> bool {
        Self::is_linked(tree) && !tree.is_locked
    }

    pub fn can_unlock(tree: &Worktree) -> bool {
        Self::is_linked(tree) && tree.is_locked
    }

    /// Delete: a linked, unlocked, present worktree (Git also refuses one with changes), or a Missing one whose folder
    /// an earlier removal of ours deleted before it stopped (`removal_pending`, read by the worker that lists): Delete
    /// finishes it. Every other Missing row has no Delete.
    pub fn can_delete(tree: &Worktree) -> bool {
        !tree.is_main && !tree.is_bare && !tree.is_locked && (!tree.is_prunable || tree.removal_pending)
    }

    /// Where Git runs, and what opens afterwards, when the open worktree itself is deleted: the main checkout if it
    /// is present, else any other present worktree. `None` means "open a different checkout first".
    pub fn delete_fallback<'a>(trees: &'a [Worktree], deleted: &Worktree) -> Option<&'a Worktree> {
        let other = |item: &&Worktree| !PathKeys::same(Some(&path_text(&item.path)), Some(&path_text(&deleted.path)));
        trees
            .iter()
            .find(|item| item.is_main && !item.is_prunable && other(item))
            .or_else(|| trees.iter().find(|item| !item.is_prunable && other(item)))
    }

    /// R32's move target: an existing folder means "put it inside, under the worktree's name"; the final path must
    /// not exist. Touches the disk: call it off the UI thread. Returns the destination or an `io::Error`.
    pub fn move_destination(tree: &Worktree, input: &str) -> io::Result<PathBuf> {
        if input.trim().is_empty() {
            return Err(io::Error::other("Choose a folder."));
        }
        let mut destination = std::path::absolute(input.trim())?;
        if destination.is_dir() {
            destination = destination.join(tree.name());
        }
        if PathKeys::same(Some(&path_text(&destination)), Some(&path_text(&tree.path))) {
            return Err(io::Error::other("The worktree is already in this folder."));
        }
        if destination.exists() {
            return Err(io::Error::other("An item already exists at the destination path."));
        }
        Ok(destination)
    }

    /// Where the folder of a Missing worktree is now: `input`, or the folder of its name in it. Touches the disk.
    pub fn found_folder(
        git: &Git,
        location: &RepositoryLocation,
        tree: &Worktree,
        input: &str,
    ) -> anyhow::Result<PathBuf> {
        if input.trim().is_empty() {
            anyhow::bail!("Choose a folder.");
        }
        let chosen = std::path::absolute(input.trim())?;
        git.moved_worktree_folder(location, tree, &chosen)?.ok_or_else(|| {
            anyhow::anyhow!("The worktree “{}” is not in this folder. Choose the folder where it is now.", tree.name())
        })
    }

    /// A new checkout folder must not exist yet, or be an empty folder. Touches the disk.
    pub fn new_folder_problem(path: &str) -> Option<String> {
        let full = match std::path::absolute(path.trim()) {
            Ok(full) => full,
            Err(error) => return Some(error.to_string()),
        };
        if full.is_file() {
            return Some("A file already exists at this path.".into());
        }
        if full.is_dir() {
            match std::fs::read_dir(&full) {
                Ok(mut entries) => {
                    if entries.next().is_some() {
                        return Some("The folder already exists and is not empty.".into());
                    }
                }
                Err(error) => return Some(error.to_string()),
            }
        }
        None
    }
}

fn path_text(path: &Path) -> String {
    crate::workflow::display(path)
}
