//! Port of `Workflow/CherryPickDialog.cs`.
//!
//! "Cherry-pick 2 commits to feature/heat-wave": the commits in the order they are applied (oldest first), the selected
//! ones left out because the branch has them, how each copy is traced back, the options behind a collapsed "Options"
//! link, the exact command line, and Cancel and the primary button.
//!
//! Recording the source (`-x`) is on in every new dialog: turning it off is the deliberate extra step, it shows why
//! that is risky, and it is never remembered. Uncommitted changes are offered the stash, as switching branches does.

use gpui::{App, Context, EventEmitter};
use sgd_core::{CherryPickOptions, Commit};

use super::{CherryPickPlan, group};
use crate::dialogs::{DialogEvent, DialogModel, DialogState};

/// One numbered row of the dialog: "1  Log the sensor that timed out  2b6e0c95 · Sam Lee" (C#: `PickedCommit`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickedCommit {
    pub number: usize,
    pub id: String,
    pub short_id: String,
    pub subject: String,
    pub author: String,
}

impl PickedCommit {
    pub fn meta(&self) -> String {
        format!("{} · {}", self.short_id, self.author)
    }

    pub fn accessible_name(&self) -> String {
        format!("{}. {}, {}, {}", self.number, self.subject, self.short_id, self.author)
    }
}

/// The parent a merge commit is compared with (`-m n`): "Parent 1 · Release 1.4.0" (C#: `MergeParentChoice`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeParentChoice {
    pub number: u32,
    pub label: String,
}

/// C#: `CherryPickDialog`.
pub struct CherryPickDialog {
    state: DialogState,
    pub plan: CherryPickPlan,
    /// The commits in the order Git applies them, numbered from 1.
    pub commits: Vec<PickedCommit>,
    merges: Vec<Commit>,
    record_origin: bool,
    no_commit: bool,
    options_expanded: bool,
    selected_parent: Option<MergeParentChoice>,
    parent_choices: Vec<MergeParentChoice>,
    /// Uncommitted changed files in the checkout (untracked ones count), from the last status.
    pub changed_files: usize,
    /// Some of them are staged: Git refuses to commit a cherry-pick over them.
    pub has_staged: bool,
}

impl CherryPickDialog {
    pub const RECORD_HINT: &'static str = "Adds “(cherry picked from commit …)” to each message. Recommended.";
    pub const NO_COMMIT_HINT: &'static str = "Leaves them in Staged so you can edit before committing.";
    pub const NO_MERGE_NOTE: &'static str = "Merge commits: none selected, so no parent to choose.";

    pub fn new(plan: CherryPickPlan, changed_files: usize, has_staged: bool) -> Self {
        let mut state = DialogState::new(format!("Cherry-pick {} to {}", plan.count_text(), plan.target));
        state.width = 600.0;
        state.subtitle = Some(
            if plan.oldest_first.len() == 1 {
                format!("From {} · applied as a new commit", plan.source)
            } else {
                format!("From {} · applied oldest first, each as a new commit", plan.source)
            }
            .into(),
        );
        let commits = plan
            .oldest_first
            .iter()
            .enumerate()
            .map(|(index, commit)| PickedCommit {
                number: index + 1,
                id: commit.id.clone(),
                short_id: commit.short_id().to_string(),
                subject: if commit.subject.is_empty() { "(no message)".to_string() } else { commit.subject.clone() },
                author: commit.author.clone(),
            })
            .collect();
        let merges: Vec<Commit> = plan.oldest_first.iter().filter(|commit| commit.parents.len() > 1).cloned().collect();
        let parents = merges.iter().map(|commit| commit.parents.len()).max().unwrap_or(0);
        let mut dialog = Self {
            state,
            plan,
            commits,
            merges,
            record_origin: true,
            no_commit: false,
            options_expanded: false,
            selected_parent: None,
            parent_choices: Vec::new(),
            changed_files,
            has_staged,
        };
        dialog.parent_choices = (1..=parents as u32)
            .map(|number| MergeParentChoice { number, label: dialog.parent_label(number, None) })
            .collect();
        dialog.selected_parent = dialog.parent_choices.first().cloned();
        dialog.refresh();
        dialog
    }

    /// "1 selected commit is already on feature/x and is left out: “Subject”." None when none was.
    pub fn already_there_note(&self) -> Option<String> {
        let there = &self.plan.already_there;
        match there.len() {
            0 => None,
            1 => Some(format!(
                "1 selected commit is already on {} and is left out: “{}”.",
                self.plan.target, there[0].subject
            )),
            count => {
                Some(format!("{} selected commits are already on {} and are left out.", group(count), self.plan.target))
            }
        }
    }

    pub fn has_already_there(&self) -> bool {
        !self.plan.already_there.is_empty()
    }

    /// The line under the list: how each copy can be traced back, or that it can't.
    pub fn trace_text(&self) -> String {
        if self.no_commit {
            "The changes go to Staged without a commit; you write the commit message.".to_string()
        } else if self.record_origin {
            format!(
                "Each new commit ends with “(cherry picked from commit {}…)”, so it can be traced back.",
                self.commits[0].short_id
            )
        } else {
            "The new commits will not say where they came from.".to_string()
        }
    }

    /// The options are shown (the link reads "Options" with a chevron that turns).
    pub fn options_expanded(&self) -> bool {
        self.options_expanded
    }

    pub fn set_options_expanded(&mut self, value: bool, cx: &mut Context<Self>) {
        if self.options_expanded != value {
            self.options_expanded = value;
            cx.notify();
        }
    }

    /// "Options", or "Options (source not recorded)" while -x is off and the options are collapsed.
    pub fn options_label(&self) -> &'static str {
        if !self.options_expanded && !self.record_origin { "Options (source not recorded)" } else { "Options" }
    }

    /// `-x`: on in every new dialog.
    pub fn record_origin(&self) -> bool {
        self.record_origin
    }

    pub fn set_record_origin(&mut self, value: bool, cx: &mut Context<Self>) {
        if self.record_origin != value {
            self.record_origin = value;
            self.refresh();
            cx.notify();
        }
    }

    pub fn show_record_warning(&self) -> bool {
        !self.record_origin
    }

    pub fn record_warning(&self) -> String {
        format!(
            "Nothing will link the copies to the originals, so a later merge of {} can bring the same change twice and History \
             can't show where it came from. Turn this off only when the originals are never published.",
            self.plan.source
        )
    }

    /// `--no-commit`: the changes are staged, nothing is committed.
    pub fn no_commit(&self) -> bool {
        self.no_commit
    }

    pub fn set_no_commit(&mut self, value: bool, cx: &mut Context<Self>) {
        if self.no_commit != value {
            self.no_commit = value;
            self.refresh();
            cx.notify();
        }
    }

    /// A merge commit is selected: its parent is chosen (`-m`, the first parent by default).
    pub fn has_merge(&self) -> bool {
        !self.merges.is_empty()
    }

    pub fn parent_choices(&self) -> &[MergeParentChoice] {
        &self.parent_choices
    }

    pub fn selected_parent(&self) -> Option<&MergeParentChoice> {
        self.selected_parent.as_ref()
    }

    /// Chooses a parent by its number (C#: setting `SelectedParent`; an unknown number is not a choice).
    pub fn set_selected_parent(&mut self, number: u32, cx: &mut Context<Self>) {
        let Some(choice) = self.parent_choices.iter().find(|choice| choice.number == number).cloned() else { return };
        if self.selected_parent.as_ref() != Some(&choice) {
            self.selected_parent = Some(choice);
            self.refresh();
            cx.notify();
        }
    }

    /// "Compare each merge commit with" (one merge) or the same for several, above the parent choice.
    pub fn parent_prompt(&self) -> String {
        if self.merges.len() == 1 {
            format!("{} is a merge commit. Apply its changes compared with:", self.merges[0].short_id())
        } else {
            format!("{} merge commits are selected. Apply each one's changes compared with:", group(self.merges.len()))
        }
    }

    /// A parent other than the first applies to every commit, and ordinary commits have only one.
    pub fn parent_problem(&self) -> Option<String> {
        let parent = self.selected_parent.as_ref().filter(|parent| parent.number > 1)?;
        self.plan.oldest_first.iter().any(|commit| (commit.parents.len() as u32) < parent.number).then(|| {
            format!(
                "Parent {} applies to every commit, and not every selected commit has one. Cherry-pick the merge commit on its own.",
                parent.number
            )
        })
    }

    pub fn has_parent_problem(&self) -> bool {
        self.parent_problem().is_some()
    }

    // ------------------------------------------------------------------ uncommitted changes

    pub fn has_changes(&self) -> bool {
        self.changed_files > 0
    }

    /// The changes can stay (the "Keep changes" button): Git refuses to commit a cherry-pick over staged changes.
    pub fn can_keep_changes(&self) -> bool {
        self.has_changes() && (!self.has_staged || self.no_commit)
    }

    /// What happens to the uncommitted changes, above the command line; None for a clean checkout.
    pub fn changes_note(&self) -> Option<String> {
        if !self.has_changes() {
            return None;
        }
        let target = &self.plan.target;
        let files = self.files_text();
        let them = self.them();
        Some(if self.can_keep_changes() {
            format!(
                "{files} uncommitted on {target}. Stash {them} so the cherry-pick starts clean, or keep {them} if the commits don't touch {them}."
            )
        } else if self.changed_files == 1 {
            format!(
                "{files} uncommitted on {target}, staged. Git cherry-picks only over a clean index, so it is stashed first."
            )
        } else {
            format!(
                "{files} uncommitted on {target}, some of them staged. Git cherry-picks only over a clean index, so they are stashed first."
            )
        })
    }

    fn them(&self) -> &'static str {
        if self.changed_files == 1 { "it" } else { "them" }
    }

    fn files_text(&self) -> String {
        if self.changed_files == 1 {
            "1 changed file".to_string()
        } else {
            format!("{} changed files", group(self.changed_files))
        }
    }

    /// Accepted with the primary button while there were changes: stash them first.
    pub fn stash_first(&self) -> bool {
        self.has_changes() && !self.state.chose_secondary()
    }

    // ------------------------------------------------------------------ the command

    pub fn options(&self) -> CherryPickOptions {
        CherryPickOptions {
            record_origin: self.record_origin,
            no_commit: self.no_commit,
            mainline: self.has_merge().then(|| self.selected_parent.as_ref().map_or(1, |parent| parent.number)),
        }
    }

    /// The exact command, with 8-character IDs: `git cherry-pick -x 2b6e0c95 7f3a9b21`.
    pub fn command_line(&self) -> String {
        let mut parts: Vec<String> = vec!["git".into(), "cherry-pick".into()];
        parts.extend(self.options().arguments());
        parts.extend(self.commits.iter().map(|commit| commit.short_id.clone()));
        parts.join(" ")
    }

    /// The subjects of the first merge commit's parents arrived (the choices name them).
    pub fn parents_loaded(&mut self, subjects: &[String], cx: &mut Context<Self>) {
        let selected = self.selected_parent.as_ref().map_or(1, |parent| parent.number);
        let choices: Vec<MergeParentChoice> = self
            .parent_choices
            .iter()
            .map(|choice| MergeParentChoice {
                number: choice.number,
                label: self.parent_label(choice.number, subjects.get(choice.number as usize - 1).map(String::as_str)),
            })
            .collect();
        self.selected_parent = choices.iter().find(|choice| choice.number == selected).cloned();
        self.parent_choices = choices;
        cx.notify();
    }

    fn parent_label(&self, number: u32, subject: Option<&str>) -> String {
        let first = self.merges.first().and_then(|merge| merge.parents.get(number as usize - 1));
        let name = if number == 1 { "Parent 1 (mainline)".to_string() } else { format!("Parent {number}") };
        match (subject.filter(|subject| !subject.is_empty()), first) {
            (Some(subject), _) => format!("{name} · {subject}"),
            (None, Some(first)) => format!("{name} · {}", &first[..first.len().min(8)]),
            (None, None) => name,
        }
    }

    fn refresh(&mut self) {
        let count = self.plan.count_text();
        let verb = if self.no_commit { "Stage" } else { "Cherry-pick" };
        self.state.primary_text = if self.has_changes() {
            format!("Stash and {} {count}", verb.to_lowercase())
        } else {
            format!("{verb} {count}")
        }
        .into();
        self.state.secondary_text = self.can_keep_changes().then(|| "Keep changes".into());
    }
}

impl EventEmitter<DialogEvent> for CherryPickDialog {}

impl DialogModel for CherryPickDialog {
    fn dialog(&self) -> &DialogState {
        &self.state
    }

    fn dialog_mut(&mut self) -> &mut DialogState {
        &mut self.state
    }

    fn can_accept(&self, _cx: &App) -> bool {
        !self.state.is_busy() && !self.has_parent_problem()
    }
}
