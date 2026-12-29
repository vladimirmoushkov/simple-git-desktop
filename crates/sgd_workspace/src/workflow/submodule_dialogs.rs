//! Port of `Workflow/SubmoduleDialogs.cs`.
//!
//! "Add submodule": the repository's URL, the folder it goes to in this checkout (filled from the URL's last part until
//! the user edits it) and, optionally, the branch "Pull latest" follows. The subtitle names the superproject. While the
//! user types, the folder is checked against the submodules already listed; the disk is checked on accept, off the UI
//! thread (the folder must be new or empty).

use std::collections::HashSet;

use anyhow::anyhow;
use gpui::{App, AppContext as _, Context, EventEmitter};
use sgd_core::{Cancel, Stands, submodule_path};

use crate::dialogs::{Accepting, DialogEvent, DialogModel, DialogState, FieldId, Form, FormModel, TextField};

/// C#: `AddSubmoduleDialog`.
pub struct AddSubmoduleDialog {
    state: DialogState,
    form: Form,
    worktree: String,
    path_edited: bool,
    pub url: FieldId,
    pub path: FieldId,
    pub branch: FieldId,
}

impl EventEmitter<DialogEvent> for AddSubmoduleDialog {}

impl AddSubmoduleDialog {
    /// `superproject`: the open checkout's name ("platform"). `worktree`: the open checkout's folder. `listed`: the
    /// paths of the submodules it already has.
    pub fn new(superproject: &str, worktree: &str, listed: HashSet<String>) -> Self {
        let mut state = DialogState::new("Add submodule");
        state.subtitle =
            Some(format!("Into {superproject}: the submodule and .gitmodules are staged, ready to commit.").into());
        state.primary_text = "Add submodule".into();
        state.width = 520.0;
        let mut form = Form::new();
        let url = form.add(
            TextField::new("Repository URL").placeholder("https://example.com/acme/web.git").required().monospace(),
        );
        let path = form.add(
            crate::dialogs::FormField::from(
                TextField::new("Folder")
                    .placeholder("libs/web")
                    .required()
                    .validate(move |text| Self::validate_path(text, &listed)),
            )
            .with_hint("Where it goes in this checkout, from its top folder."),
        );
        let branch = form.add(
            crate::dialogs::FormField::from(TextField::new("Branch").placeholder("The remote's default branch"))
                .with_hint("The branch “Pull latest” follows. Leave it empty for the remote's default branch."),
        );
        Self { state, form, worktree: worktree.to_string(), path_edited: false, url, path, branch }
    }

    pub fn url_text(&self) -> String {
        self.form.text(self.url).trim().to_string()
    }

    pub fn branch_text(&self) -> String {
        self.form.text(self.branch).trim().to_string()
    }

    /// The submodule's path ('/'), once the fields are valid. C#: `RelativePath`.
    pub fn relative_path(&self) -> anyhow::Result<String> {
        submodule_path(self.form.text(self.path))
    }

    /// The folder the URL suggests: its last part without ".git" ("web" for ".../acme/web.git").
    pub fn default_path(url: &str) -> String {
        let trimmed = url.trim().trim_end_matches(['/', '\\']);
        let last = trimmed.rfind(['/', '\\', ':']).map_or(trimmed, |index| &trimmed[index + 1..]);
        match last.len().checked_sub(4) {
            Some(cut) if last.is_char_boundary(cut) && last[cut..].eq_ignore_ascii_case(".git") => {
                last[..cut].to_string()
            }
            _ => last.to_string(),
        }
    }

    fn validate_path(text: &str, listed: &HashSet<String>) -> Option<String> {
        if text.trim().is_empty() {
            return None;
        }
        match submodule_path(text) {
            Err(error) => Some(error.to_string()),
            Ok(relative) if listed.contains(&relative) => Some(format!("{relative} is already a submodule.")),
            Ok(_) => None,
        }
    }

    /// A file there, a link, or a folder that is not empty: Git would refuse to clone into it.
    pub fn folder_problem(worktree: &str, relative: &str) -> Option<String> {
        let worktree = match std::path::absolute(worktree) {
            Ok(worktree) => worktree,
            Err(error) => return Some(error.to_string()),
        };
        let full = worktree.join(relative);
        let found = sgd_core::look_inside(&worktree, &full);
        if found.is_link {
            return Some(format!("{relative} is a link in this checkout. Choose a new folder."));
        }
        if found.is_behind_a_link {
            return Some(format!("{relative} is behind a link in this checkout. Choose another folder."));
        }
        if found.stands == Stands::File {
            return Some(format!("{relative} is a file in this checkout. Choose a new folder."));
        }
        if found.stands == Stands::Folder {
            match std::fs::read_dir(&full) {
                Ok(mut entries) => {
                    if entries.next().is_some() {
                        return Some(format!("{relative} is not empty. Choose a new or empty folder."));
                    }
                }
                Err(error) => return Some(error.to_string()),
            }
        }
        None
    }
}

impl DialogModel for AddSubmoduleDialog {
    fn dialog(&self) -> &DialogState {
        &self.state
    }

    fn dialog_mut(&mut self) -> &mut DialogState {
        &mut self.state
    }

    fn can_accept(&self, cx: &App) -> bool {
        self.form_can_accept(cx)
    }

    fn on_accepting(&mut self, _cancel: &Cancel, cx: &mut Context<Self>) -> Accepting {
        let relative = match self.relative_path() {
            Ok(relative) => relative,
            Err(error) => {
                self.state.error = Some(error.to_string());
                return Accepting::Stay;
            }
        };
        self.state.set_busy_text(Some("Checking the folder…".into()));
        let worktree = self.worktree.clone();
        Accepting::Wait(cx.background_spawn(crate::threading::guarded_read(async move {
            match Self::folder_problem(&worktree, &relative) {
                Some(problem) => Err(anyhow!(problem)),
                None => Ok(true),
            }
        })))
    }
}

impl FormModel for AddSubmoduleDialog {
    fn form(&self) -> &Form {
        &self.form
    }

    fn form_mut(&mut self) -> &mut Form {
        &mut self.form
    }

    fn field_changed(&mut self, field: FieldId, _cx: &mut Context<Self>) {
        if field == self.url && !self.path_edited {
            let suggestion = Self::default_path(self.form.text(self.url));
            self.form.set_text(self.path, suggestion);
        } else if field == self.path {
            self.path_edited = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A link is refused whatever it leads to, as Git refuses it, and before anything there is looked at.
    #[test]
    fn the_folder_of_a_new_submodule_is_no_link_and_no_file() {
        let top = tempfile::tempdir().unwrap();
        let root = top.path().join("co");
        for folder in ["empty", "full/x"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        std::fs::write(root.join("file"), "f").unwrap();
        let problem = |relative: &str| AddSubmoduleDialog::folder_problem(&root.to_string_lossy(), relative);
        assert_eq!((problem("new"), problem("new/deeper"), problem("empty")), (None, None, None));
        assert_eq!(problem("file").unwrap(), "file is a file in this checkout. Choose a new folder.");
        assert_eq!(problem("full").unwrap(), "full is not empty. Choose a new or empty folder.");
        #[cfg(unix)]
        for (goal, name) in [("empty", "l1"), ("full", "l2"), ("none", "l3"), ("file", "l4"), ("/none/x", "l5")] {
            std::os::unix::fs::symlink(goal, root.join(name)).unwrap();
            assert_eq!(problem(name).unwrap(), format!("{name} is a link in this checkout. Choose a new folder."));
        }
        #[cfg(unix)]
        for name in ["l1/x", "l2/x", "l2/new/deeper", "l3/x", "l5/x"] {
            assert_eq!(
                problem(name).unwrap(),
                format!("{name} is behind a link in this checkout. Choose another folder.")
            );
        }
    }

    // C#: SubmoduleWorkflowTests.The_add_dialog_suggests_the_folder_from_the_url (the pure part).
    #[test]
    fn the_folder_is_suggested_from_the_urls_last_part() {
        for (url, expected) in [
            ("https://example.com/acme/web.git", "web"),
            ("https://example.com/acme/web.GIT/", "web"),
            ("git@example.com:acme/lint", "lint"),
            ("git@example.com:lint.git", "lint"),
            ("C:\\repos\\tools\\", "tools"),
            ("  https://example.com/acme/web  ", "web"),
            ("", ""),
            (".git", ""),
        ] {
            assert_eq!(AddSubmoduleDialog::default_path(url), expected, "{url}");
        }
    }
}
