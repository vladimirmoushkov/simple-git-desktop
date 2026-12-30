//! Port of `Header/HeaderDialogs.cs` and `SwitchWithChangesDialog` (`Header/HeaderActions.SwitchWithChanges.cs`): the
//! dialogs of the title bar's actions. Each is a GPUI entity with a `DialogState` (and a `Form` for the form dialogs);
//! the app's dialog host renders them by downcasting (`AnyDialog::downcast`) as it does the standard dialogs.
//!
//! Deviations from C#:
//! - A field that follows another (the suggested folder, the hints of "New worktree") reacts in
//!   `FormModel::field_changed`, which `dialogs::form::edit` calls for the fields the view changed (C#:
//!   `PropertyChanged` handlers). There is no `Revalidate`: validation is computed when the view renders.
//! - A dialog that waits for a check behind it (`DeleteWorktreeDialog`, `RewriteRemoteDialog`) holds a shared
//!   one-shot gate instead of a `TaskCompletionSource`.
//! - `DeleteWorktreeDialog` and `SwitchWithChangesDialog` are C# subclasses of `ConfirmationDialog`; here they carry
//!   the same `message` and `target` fields, and the host shows them with the confirmation's view.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::Path;
use std::rc::Rc;

use anyhow::anyhow;
use futures::FutureExt as _;
use futures::channel::oneshot;
use futures::future::Shared;
use gpui::{App, AppContext as _, Context, Entity, EventEmitter, SharedString, Subscription, Task};
use sgd_core::{
    BranchReference, Cancel, Git, GitAuthentication, HalfMadeWorktree, LostFiles, RemoteRewrite, RepositoryLocation,
    Worktree,
};

use super::repository_registry::{RepositoryRegistry, WorktreeRules};
use super::sync_rules::n0;
use crate::dialogs::{
    Accepting, CheckField, ChoiceField, ChoiceItem, DialogEvent, DialogModel, DialogState, FieldId, FieldKind, Form,
    FormField, FormModel, PathField, PathPickMode, TextField,
};
use crate::platform::OsFamily;
use crate::settings::{AuthenticationFields, AuthenticationFieldsChanged};
use crate::workflow::display;

macro_rules! dialog_events {
    ($type:ty) => {
        impl EventEmitter<DialogEvent> for $type {}
    };
}

/// "Speed up Git for this repository" (C#: `SpeedUpFeature.CheckLabel`).
pub const SPEED_UP_CHECK_LABEL: &str = "Speed up Git for this repository";

/// The hint under the speed-up checkbox: Linux has no file monitor daemon. C#: `SpeedUpFeature.Hint`.
pub fn speed_up_hint(os: OsFamily) -> &'static str {
    if os == OsFamily::Linux {
        "Turns on Git's untracked-files cache. Other Git tools use it too."
    } else {
        "Turns on Git's file monitor and untracked-files cache. Other Git tools use them too."
    }
}

fn short(id: &str) -> &str {
    &id[..id.len().min(8)]
}

// ------------------------------------------------------------------------------------------------ clone

/// Runs the clone (set by the caller): given the dialog, the accept's cancel token and the dialog's context, a task
/// that gives whether the dialog may close. A failure shows in the dialog (`DialogState::error`).
pub type CloneRun = Rc<dyn Fn(&CloneDialog, Cancel, &mut Context<CloneDialog>) -> Task<anyhow::Result<bool>>>;

/// "Clone repository": URL, destination folder (suggested from the URL), the authentication (the fields of the
/// repository settings), then the clone itself runs inside the dialog with its progress and Cancel (Esc or the Cancel button stop Git and remove the partly
/// cloned folder). `run` is the clone; it reports through the operation tracker as well. Last, "Speed up Git for this
/// repository", ticked unless the user's last answer was no. C#: `CloneDialog`.
pub struct CloneDialog {
    state: DialogState,
    form: Form,
    default_parent: Option<String>,
    destination_edited: bool,
    pub url: FieldId,
    pub destination: FieldId,
    pub speed_up: FieldId,
    authentication: Option<Entity<AuthenticationFields>>,
    pub run: Option<CloneRun>,
    /// The folder of the finished clone (set by `run`).
    pub cloned_path: Option<String>,
    /// What is said when that folder is opened (set with it).
    pub cloned_notice: Option<String>,
    _subscriptions: Vec<Subscription>,
}

dialog_events!(CloneDialog);

impl CloneDialog {
    /// `speed_up`: whether "Speed up Git for this repository" starts ticked (the remembered answer). `os` names what
    /// the speed-up turns on (Linux has no file monitor).
    pub fn new(
        default_parent: Option<String>,
        authentication: Option<Entity<AuthenticationFields>>,
        speed_up: bool,
        os: OsFamily,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut state = DialogState::new("Clone repository");
        state.subtitle = Some("Copy a remote repository into a new folder and open it.".into());
        state.primary_text = "Clone".into();
        let mut form = Form::new();
        let url = form.add(
            TextField::new("Repository URL")
                .placeholder("https://github.com/team/project.git")
                .required()
                .monospace()
                .validate(validate_url),
        );
        let destination = form.add(
            FormField::from(PathField::new("Destination folder", PathPickMode::Folder).required())
                .with_hint("The folder is created. It must not exist yet, or be empty."),
        );
        let mut subscriptions = Vec::new();
        if let Some(fields) = &authentication {
            form.add(FormField::authentication(fields.clone()));
            subscriptions.push(cx.observe(fields, |_, _, cx| cx.notify()));
            // (as a change of the form's other fields: `dialogs::form::edit`)
            subscriptions.push(cx.subscribe(fields, |this, _, _: &AuthenticationFieldsChanged, _| {
                this.state.error = None;
            }));
        }
        let speed_up =
            form.add(FormField::from(CheckField::new(SPEED_UP_CHECK_LABEL, speed_up)).with_hint(speed_up_hint(os)));
        Self {
            state,
            form,
            default_parent,
            destination_edited: false,
            url,
            destination,
            speed_up,
            authentication,
            run: None,
            cloned_path: None,
            cloned_notice: None,
            _subscriptions: subscriptions,
        }
    }

    /// The URL as typed, trimmed.
    pub fn url_text(&self) -> String {
        self.form.text(self.url).trim().to_string()
    }

    pub fn destination_text(&self) -> String {
        self.form.text(self.destination).trim().to_string()
    }

    pub fn speed_up_checked(&self) -> bool {
        self.form.field(self.speed_up).visible && self.form.is_checked(self.speed_up)
    }

    /// Whether the dialog offers Speed up Git (not under the built-in engine).
    pub fn speed_up_offered(&self) -> bool {
        self.form.field(self.speed_up).visible
    }

    /// Takes the "Speed up Git for this repository" checkbox out of the dialog: the built-in engine has no Git program to
    /// turn the speed-ups on in.
    pub fn hide_speed_up(&mut self) {
        self.form.field_mut(self.speed_up).visible = false;
    }

    /// The chosen authentication, `None` for Git's defaults.
    pub fn authentication(&self, cx: &App) -> Option<GitAuthentication> {
        let chosen = self.authentication.as_ref().and_then(|fields| fields.read(cx).value());
        chosen.and_then(|value| value.to_core().ok())
    }

    pub fn authentication_fields(&self) -> Option<&Entity<AuthenticationFields>> {
        self.authentication.as_ref()
    }

    /// Updates the busy text while the clone runs ("Cloning orchard… 12 s").
    pub fn show_progress(&mut self, text: impl Into<SharedString>) {
        self.state.set_busy_text(Some(text.into()));
    }

    /// The suggested parent folder does not exist (checked behind the open dialog): no destination is suggested from
    /// now on. One suggested before the check ended is refused on accept ("Choose a destination inside an existing
    /// folder").
    pub fn forget_default_parent(&mut self) {
        self.default_parent = None;
    }

    fn suggest_destination(&mut self) {
        let Some(parent) = self.default_parent.clone() else { return };
        if self.destination_edited {
            return;
        }
        let Some(name) = RepositoryRegistry::repository_name_from_url(Some(self.form.text(self.url))) else { return };
        let suggestion = Path::new(&parent).join(name).to_string_lossy().into_owned();
        self.form.set_text(self.destination, suggestion);
    }

    /// Git runs in the parent folder, so it must exist.
    fn parent_problem(destination: &str) -> Option<String> {
        match std::path::absolute(destination) {
            Ok(full) => match full.parent() {
                Some(parent) if parent.is_dir() => None,
                _ => Some("Choose a destination inside an existing folder.".into()),
            },
            Err(error) => Some(error.to_string()),
        }
    }
}

impl DialogModel for CloneDialog {
    fn dialog(&self) -> &DialogState {
        &self.state
    }

    fn dialog_mut(&mut self) -> &mut DialogState {
        &mut self.state
    }

    fn can_accept(&self, cx: &App) -> bool {
        self.form_can_accept(cx)
    }

    fn on_accepting(&mut self, cancel: &Cancel, cx: &mut Context<Self>) -> Accepting {
        let destination = self.destination_text();
        self.state.set_busy_text(Some("Checking the destination…".into()));
        let check = self.authentication.as_ref().map(|fields| fields.update(cx, |fields, cx| fields.check(cancel, cx)));
        let cancel = cancel.clone();
        Accepting::Wait(cx.spawn(async move |this, cx| {
            let problem = cx
                .background_spawn(crate::threading::caught(async move {
                    WorktreeRules::new_folder_problem(&destination).or_else(|| Self::parent_problem(&destination))
                }))
                .await?;
            if let Some(problem) = problem {
                return Err(anyhow!(problem));
            }
            if let Some(check) = check
                && let Some(problem) = check.await?
            {
                return Err(anyhow!(problem));
            }
            let run = this.update(cx, |dialog, cx| dialog.run.clone().map(|run| run(dialog, cancel, cx)))?;
            match run {
                Some(task) => task.await,
                None => Ok(true),
            }
        }))
    }
}

impl FormModel for CloneDialog {
    fn form(&self) -> &Form {
        &self.form
    }

    fn form_mut(&mut self) -> &mut Form {
        &mut self.form
    }

    /// The authentication does not fit the address, or its key file is missing (the reason stands under its fields).
    fn validate(&self, cx: &App) -> Option<String> {
        self.authentication.as_ref().and_then(|fields| fields.read(cx).validation_error())
    }

    fn field_changed(&mut self, field: FieldId, cx: &mut Context<Self>) {
        if field == self.url {
            let url = self.url_text();
            if let Some(fields) = &self.authentication {
                fields.update(cx, |fields, cx| fields.set_url(url, cx));
            }
            self.suggest_destination();
        } else if field == self.destination {
            self.destination_edited = true;
        }
    }
}

fn validate_url(text: &str) -> Option<String> {
    let url = text.trim();
    if sgd_core::address_has_no_host(url) {
        return Some("Add the host name, such as https://example.com/team/project.git.".into());
    }
    if let Ok(uri) = url::Url::parse(url)
        && matches!(uri.scheme(), "http" | "https")
        && (uri.password().is_some() || uri.query().is_some_and(|query| !query.is_empty()))
    {
        let password = uri.password().is_some();
        return Some(sgd_core::address_with_a_secret(password).into());
    }
    None
}

// ------------------------------------------------------------------------------------------------ new worktree

/// "New worktree" (design/lab mock): branch, start point, folder, and an option to lock it. C#:
/// `NewWorktreeDialog`.
pub struct NewWorktreeDialog {
    state: DialogState,
    form: Form,
    branches: Rc<RefCell<Vec<BranchReference>>>,
    main_path: String,
    repository_name: String,
    folder_edited: bool,
    pub branch: FieldId,
    pub start_point: FieldId,
    pub folder: FieldId,
    pub lock: FieldId,
}

dialog_events!(NewWorktreeDialog);

impl NewWorktreeDialog {
    /// `start_points`: in order, the current branch (or HEAD) first, then other branches.
    pub fn new(
        repository_name: &str,
        main_path: &str,
        branches: Vec<BranchReference>,
        start_points: &[String],
        initial_branch: Option<&str>,
    ) -> Self {
        let branches = Rc::new(RefCell::new(branches));
        let mut state = DialogState::new("New worktree");
        state.subtitle = Some(format!("A second checkout of {repository_name} on its own branch.").into());
        state.primary_text = "Create worktree".into();
        let mut form = Form::new();
        let validating = branches.clone();
        let branch = form.add(
            FormField::from(
                TextField::new("Branch")
                    .text(initial_branch.unwrap_or(""))
                    .placeholder("feature/name")
                    .required()
                    .validate(move |text| {
                        let text = text.trim();
                        if validating.borrow().iter().any(|branch| branch.name == text) {
                            None
                        } else {
                            RepositoryRegistry::branch_name_problem(Some(text))
                        }
                    }),
            )
            .with_hint("An existing local branch, or a new branch created from the start point."),
        );
        let start_point = form.add(ChoiceField::new("Start from", start_point_items(start_points)));
        let folder = form.add(
            FormField::from(PathField::new("Folder", PathPickMode::Folder).required())
                .with_hint("The folder is created. It must not exist yet."),
        );
        let lock = form.add(CheckField::new("Lock the worktree after creating it", false));
        let mut this = Self {
            state,
            form,
            branches,
            main_path: main_path.to_string(),
            repository_name: repository_name.to_string(),
            folder_edited: false,
            branch,
            start_point,
            folder,
            lock,
        };
        this.on_branch_changed();
        this
    }

    /// The branch name as typed, trimmed.
    pub fn branch_text(&self) -> String {
        self.form.text(self.branch).trim().to_string()
    }

    pub fn folder_text(&self) -> String {
        self.form.text(self.folder).trim().to_string()
    }

    /// The chosen start point.
    pub fn start_point_text(&self) -> Option<String> {
        self.form.selected(self.start_point).map(|item| item.key.to_string())
    }

    pub fn lock_checked(&self) -> bool {
        self.form.is_checked(self.lock)
    }

    /// The typed branch already exists locally.
    pub fn existing(&self) -> Option<BranchReference> {
        let name = self.branch_text();
        self.branches.borrow().iter().find(|branch| branch.name == name).cloned()
    }

    /// The typed branch is checked out in a worktree: accepting opens that worktree instead.
    pub fn occupied_by(&self) -> Option<String> {
        self.existing().and_then(|branch| branch.worktree_path).map(|path| display(&path))
    }

    /// The branches and start points as read behind the open dialog (it opened with the cached ones).
    pub fn update_branches(&mut self, branches: Vec<BranchReference>, start_points: &[String], cx: &mut Context<Self>) {
        *self.branches.borrow_mut() = branches;
        self.form.set_items(self.start_point, start_point_items(start_points));
        self.on_branch_changed();
        cx.notify();
    }

    fn on_branch_changed(&mut self) {
        let name = self.branch_text();
        let existing = self.existing();
        let occupied = self.occupied_by();
        {
            let start = self.form.field_mut(self.start_point);
            start.enabled = existing.is_none();
            start.hint =
                existing.as_ref().map(|existing| format!("Uses the existing branch {}.", existing.name).into());
        }
        if let (Some(existing), Some(occupied)) = (&existing, &occupied) {
            self.state.primary_text = "Open worktree".into();
            self.form.field_mut(self.folder).enabled = false;
            self.form.field_mut(self.lock).enabled = false;
            self.form.field_mut(self.branch).hint = Some(
                format!("{} is already checked out in {occupied}. Open that worktree instead.", existing.name).into(),
            );
        } else {
            self.state.primary_text = "Create worktree".into();
            self.form.field_mut(self.folder).enabled = true;
            self.form.field_mut(self.lock).enabled = true;
            self.form.field_mut(self.branch).hint = Some(
                if existing.is_some() {
                    "An existing local branch."
                } else {
                    "A new branch created from the start point."
                }
                .into(),
            );
        }
        if !self.folder_edited && !name.is_empty() {
            let suggestion = RepositoryRegistry::suggest_worktree_folder(&self.main_path, &self.repository_name, &name);
            self.form.set_text(self.folder, suggestion);
        }
    }
}

fn start_point_items(start_points: &[String]) -> Vec<ChoiceItem> {
    start_points.iter().map(|name| ChoiceItem::text(name.clone())).collect()
}

impl DialogModel for NewWorktreeDialog {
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
        if self.occupied_by().is_some() {
            return Accepting::Close;
        }
        let folder = self.folder_text();
        Accepting::Wait(cx.background_spawn(crate::threading::guarded_read(async move {
            match WorktreeRules::new_folder_problem(&folder) {
                Some(problem) => Err(anyhow!(problem)),
                None => Ok(true),
            }
        })))
    }
}

impl FormModel for NewWorktreeDialog {
    fn form(&self) -> &Form {
        &self.form
    }

    fn form_mut(&mut self) -> &mut Form {
        &mut self.form
    }

    fn field_changed(&mut self, field: FieldId, _cx: &mut Context<Self>) {
        if field == self.branch {
            self.on_branch_changed();
        } else if field == self.folder {
            self.folder_edited = true;
        }
    }
}

// ------------------------------------------------------------------------------------------------ move, lock

/// "Move worktree": a new folder, or a parent folder to move it into (R32 rule). For a Missing worktree: the folder where it
/// is now ([`MoveWorktreeDialog::of_missing`]). C#: `MoveWorktreeDialog`.
pub struct MoveWorktreeDialog {
    state: DialogState,
    form: Form,
    tree: Worktree,
    /// Who looks for the folder of a Missing worktree.
    missing_in: Option<(Git, RepositoryLocation)>,
    pub target: FieldId,
    /// The resolved destination, set when the dialog is accepted.
    pub destination: Option<std::path::PathBuf>,
}

dialog_events!(MoveWorktreeDialog);

impl MoveWorktreeDialog {
    pub fn new(tree: Worktree) -> Self {
        Self::asking(tree, None)
    }

    /// The folder of `tree` is not at its place: the dialog asks where it is now, and takes no other folder.
    pub fn of_missing(tree: Worktree, git: Git, location: RepositoryLocation) -> Self {
        Self::asking(tree, Some((git, location)))
    }

    fn asking(tree: Worktree, missing_in: Option<(Git, RepositoryLocation)>) -> Self {
        let (place, label, hint) = match missing_in {
            None => ("Current folder", "New folder", "Choose a parent folder or type the new checkout path."),
            Some(_) => (
                "Not found",
                "Folder where it is now",
                "If the folder was moved, choose it here. Its files stay as they are.",
            ),
        };
        let mut state = DialogState::new(format!("Move worktree {}", tree.name()));
        state.subtitle = Some(format!("{place}: {}", display(&tree.path)).into());
        state.primary_text = "Move".into();
        let mut form = Form::new();
        let parent = tree.path.parent().map(display).unwrap_or_default();
        let target = form
            .add(FormField::from(PathField::new(label, PathPickMode::Folder).text(parent).required()).with_hint(hint));
        Self { state, form, tree, missing_in, target, destination: None }
    }

    pub fn tree(&self) -> &Worktree {
        &self.tree
    }
}

impl DialogModel for MoveWorktreeDialog {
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
        let input = self.form.text(self.target).to_string();
        let (tree, missing_in) = (self.tree.clone(), self.missing_in.clone());
        Accepting::Wait(cx.spawn(async move |this, cx| {
            let resolved = cx.background_spawn(crate::threading::caught(async move {
                match missing_in {
                    Some((git, location)) => WorktreeRules::found_folder(&git, &location, &tree, &input),
                    None => Ok(WorktreeRules::move_destination(&tree, &input)?),
                }
            }));
            let destination = resolved.await??;
            this.update(cx, |dialog, _| dialog.destination = Some(destination))?;
            Ok(true)
        }))
    }
}

impl FormModel for MoveWorktreeDialog {
    fn form(&self) -> &Form {
        &self.form
    }

    fn form_mut(&mut self) -> &mut Form {
        &mut self.form
    }
}

/// "Lock worktree" with an optional reason (R32). C#: `LockWorktreeDialog`.
pub struct LockWorktreeDialog {
    state: DialogState,
    form: Form,
    pub reason: FieldId,
}

dialog_events!(LockWorktreeDialog);

impl LockWorktreeDialog {
    pub fn new(tree: &Worktree) -> Self {
        let mut state = DialogState::new(format!("Lock worktree {}", tree.name()));
        state.subtitle = Some(display(&tree.path).into());
        state.primary_text = "Lock".into();
        let mut form = Form::new();
        let reason = form.add(
            FormField::from(TextField::new("Reason (optional)").placeholder("On a removable drive"))
                .with_hint("A locked worktree is not pruned, moved or deleted."),
        );
        Self { state, form, reason }
    }

    pub fn reason_text(&self) -> String {
        self.form.text(self.reason).trim().to_string()
    }
}

impl DialogModel for LockWorktreeDialog {
    fn dialog(&self) -> &DialogState {
        &self.state
    }

    fn dialog_mut(&mut self) -> &mut DialogState {
        &mut self.state
    }

    fn can_accept(&self, cx: &App) -> bool {
        self.form_can_accept(cx)
    }
}

impl FormModel for LockWorktreeDialog {
    fn form(&self) -> &Form {
        &self.form
    }

    fn form_mut(&mut self) -> &mut Form {
        &mut self.form
    }
}

// ------------------------------------------------------------------------------- what is left of a stopped making

/// The files a question names one by one; the rest are a number.
const FILES_NAMED: usize = 5;

/// "Remove what is left of <name>?": names the folder, the branch that stays and the files that would be lost, which are
/// read behind the open dialog. Where nobody can tell whether another program still makes the worktree, the person has
/// to say that none does. Destructive: Cancel is the default.
pub struct RemoveLeftDialog {
    state: DialogState,
    form: Form,
    lost: FieldId,
    /// "No other program is still creating this worktree", where that is a question.
    pub nobody: Option<FieldId>,
    files: Option<LostFiles>,
}

dialog_events!(RemoveLeftDialog);

impl RemoveLeftDialog {
    pub fn new(half: &HalfMadeWorktree) -> Self {
        let name = half.folder.as_deref().and_then(|folder| folder.file_name());
        let name = name.map_or_else(|| half.id.clone(), |name| name.to_string_lossy().into_owned());
        let mut state = DialogState::new(format!("Remove what is left of {name}?"));
        state.subtitle = Some(match &half.folder {
            Some(folder) => display(folder).into(),
            None => "Where its folder is was not recorded.".into(),
        });
        state.primary_text = "Remove".into();
        state.destructive = true;
        state.width = 480.0;
        let mut form = Form::new();
        let kept = half.branch.as_ref().map(|branch| format!(" The branch {branch} stays.")).unwrap_or_default();
        form.add(FormField::note(format!("Creating this worktree was interrupted.{kept}")));
        let lost = form.add(FormField::note(""));
        form.field_mut(lost).visible = false;
        let nobody = (!half.is_abandoned).then(|| {
            form.add(FormField::from(CheckField::new("No other program is still creating this worktree", false)))
        });
        Self { state, form, lost, nobody, files: None }
    }

    /// The files that would be lost, once they are read: what the person agrees to.
    pub fn files(&self) -> Option<&LostFiles> {
        self.files.as_ref()
    }

    pub fn lost_text(&self) -> Option<String> {
        let files = self.files.as_ref()?.names();
        if files.len() == 0 {
            return Some("No file is lost with it.".to_string());
        }
        let all = files.len();
        let named: Vec<&str> = files.take(FILES_NAMED).collect();
        let rest = match all - named.len() {
            0 => String::new(),
            more => format!("\nand {} more", n0(more as i64)),
        };
        Some(format!("Lost with it, not complete or changed:\n{}{rest}", named.join("\n")))
    }

    pub fn loaded(&mut self, files: LostFiles, cx: &mut Context<Self>) {
        self.files = Some(files);
        let text = self.lost_text().unwrap_or_default();
        self.form.set_note(self.lost, text);
        self.form.field_mut(self.lost).visible = true;
        cx.notify();
    }

    /// The person said that no other program is making it.
    pub fn says_nobody_makes_it(&self) -> bool {
        self.nobody.is_some_and(|field| self.form.is_checked(field))
    }
}

impl DialogModel for RemoveLeftDialog {
    fn dialog(&self) -> &DialogState {
        &self.state
    }

    fn dialog_mut(&mut self) -> &mut DialogState {
        &mut self.state
    }

    fn can_accept(&self, cx: &App) -> bool {
        self.files.is_some() && self.nobody.is_none_or(|field| self.form.is_checked(field)) && self.form_can_accept(cx)
    }
}

impl FormModel for RemoveLeftDialog {
    fn form(&self) -> &Form {
        &self.form
    }

    fn form_mut(&mut self) -> &mut Form {
        &mut self.form
    }
}

// ------------------------------------------------------------------------------------------------ folder by path

/// "Add existing…" and "Initialize…" where the system has no folder dialog (on Linux: no desktop portal): the folder's
/// path is typed. It takes what the dialog would have given, a folder that exists.
pub struct FolderPathDialog {
    state: DialogState,
    form: Form,
    pub path: FieldId,
}

dialog_events!(FolderPathDialog);

impl FolderPathDialog {
    pub fn new(title: &str, primary: &str) -> Self {
        let mut state = DialogState::new(title);
        state.subtitle = Some("File dialogs are not available here: type the folder's path.".into());
        state.primary_text = primary.to_string().into();
        let mut form = Form::new();
        let path = form.add(TextField::new("Folder").required().monospace());
        Self { state, form, path }
    }

    pub fn path_text(&self) -> String {
        self.form.text(self.path).trim().to_string()
    }

    fn problem(path: &str) -> Option<&'static str> {
        let path = Path::new(path);
        if !path.is_absolute() {
            Some("Enter the folder's full path.")
        } else if !path.is_dir() {
            Some("There is no folder at this path.")
        } else {
            None
        }
    }
}

impl DialogModel for FolderPathDialog {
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
        let path = self.path_text();
        Accepting::Wait(cx.spawn(async move |_, cx| {
            match cx.background_spawn(crate::threading::caught(async move { Self::problem(&path) })).await? {
                Some(problem) => Err(anyhow!(problem)),
                None => Ok(true),
            }
        }))
    }
}

impl FormModel for FolderPathDialog {
    fn form(&self) -> &Form {
        &self.form
    }

    fn form_mut(&mut self) -> &mut Form {
        &mut self.form
    }
}

// ------------------------------------------------------------------------------------------------ file by path

/// "Export patch…" where the system has no save dialog: the file's path is typed. Whether a file is there already is
/// the caller's to ask.
pub struct SavePathDialog {
    state: DialogState,
    form: Form,
    pub path: FieldId,
}

dialog_events!(SavePathDialog);

impl SavePathDialog {
    pub fn new(title: &str, primary: &str, suggested: &str) -> Self {
        let mut state = DialogState::new(title);
        state.subtitle = Some("File dialogs are not available here: type the file's path.".into());
        state.primary_text = primary.to_string().into();
        state.width = 560.0;
        let mut form = Form::new();
        let path = form.add(TextField::new("File").required().monospace());
        form.set_text(path, suggested);
        Self { state, form, path }
    }

    pub fn path_text(&self) -> String {
        self.form.text(self.path).trim().to_string()
    }

    fn problem(path: &str) -> Option<&'static str> {
        let path = Path::new(path);
        if !path.is_absolute() {
            Some("Enter the file's full path.")
        } else if path.is_dir() || path.file_name().is_none() {
            Some("This is a folder: add the file's name.")
        } else if !path.parent().is_some_and(Path::is_dir) {
            Some("There is no folder for this file.")
        } else {
            None
        }
    }
}

impl DialogModel for SavePathDialog {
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
        let path = self.path_text();
        Accepting::Wait(cx.spawn(async move |_, cx| {
            match cx.background_spawn(crate::threading::caught(async move { Self::problem(&path) })).await? {
                Some(problem) => Err(anyhow!(problem)),
                None => Ok(true),
            }
        }))
    }
}

impl FormModel for SavePathDialog {
    fn form(&self) -> &Form {
        &self.form
    }

    fn form_mut(&mut self) -> &mut Form {
        &mut self.form
    }
}

// ------------------------------------------------------------------------------------------------ delete worktree

/// A gate a dialog waits on until the check behind it ends (C#: a `TaskCompletionSource`).
struct Gate {
    open: Option<oneshot::Sender<()>>,
    wait: Shared<oneshot::Receiver<()>>,
    done: bool,
}

impl Gate {
    fn new() -> Self {
        let (open, receiver) = oneshot::channel();
        Self { open: Some(open), wait: receiver.shared(), done: false }
    }

    fn set(&mut self) {
        self.done = true;
        if let Some(open) = self.open.take() {
            let _ = open.send(());
        }
    }
}

/// "Delete worktree orchard-hotfix?" naming the folder. It opens at once; the check that Git can delete the worktree
/// (still listed, unlocked, no uncommitted changes, and for the open worktree another checkout to go to) runs behind
/// it. A failed check shows its reason in the footer and disables Delete; accepting before the check ends waits for
/// it, so nothing is deleted unchecked. Destructive: Cancel is the default. C#: `DeleteWorktreeDialog`.
pub struct DeleteWorktreeDialog {
    state: DialogState,
    pub message: SharedString,
    pub target: Option<SharedString>,
    tree: Worktree,
    gate: Gate,
    refusal: Option<String>,
    fallback: Option<Worktree>,
}

dialog_events!(DeleteWorktreeDialog);

impl DeleteWorktreeDialog {
    pub fn new(tree: Worktree) -> Self {
        let mut state = DialogState::new(format!("Delete worktree {}?", tree.name()));
        state.primary_text = "Delete worktree".into();
        state.destructive = true;
        state.width = 480.0;
        let message = format!(
            "This folder and its files are removed. {}",
            match &tree.branch {
                Some(name) => format!("Commits on {name} stay in the repository."),
                None => "Its commits stay in the repository.".to_string(),
            }
        );
        let target = display(&tree.path);
        Self {
            state,
            message: message.into(),
            target: Some(target.into()),
            tree,
            gate: Gate::new(),
            refusal: None,
            fallback: None,
        }
    }

    pub fn tree(&self) -> &Worktree {
        &self.tree
    }

    /// The check finished (passed or refused).
    pub fn is_checked(&self) -> bool {
        self.gate.done
    }

    /// Why the worktree cannot be deleted, or `None`.
    pub fn refusal(&self) -> Option<&str> {
        self.refusal.as_deref()
    }

    /// When the open worktree is deleted: the checkout Git runs in and that opens afterwards (set by the check).
    pub fn fallback(&self) -> Option<&Worktree> {
        self.fallback.as_ref()
    }

    /// The check passed.
    pub fn passed(&mut self, fallback: Option<Worktree>, cx: &mut Context<Self>) {
        self.fallback = fallback;
        self.gate.set();
        cx.notify();
    }

    /// The check failed: the reason shows in the footer and Delete is disabled.
    pub fn refuse(&mut self, reason: impl Into<String>, cx: &mut Context<Self>) {
        let reason = reason.into();
        self.refusal = Some(reason.clone());
        self.state.error = Some(reason);
        self.gate.set();
        cx.notify();
    }
}

impl DialogModel for DeleteWorktreeDialog {
    fn dialog(&self) -> &DialogState {
        &self.state
    }

    fn dialog_mut(&mut self) -> &mut DialogState {
        &mut self.state
    }

    fn can_accept(&self, _cx: &App) -> bool {
        !self.state.is_busy() && self.refusal.is_none()
    }

    fn on_accepting(&mut self, _cancel: &Cancel, cx: &mut Context<Self>) -> Accepting {
        if !self.gate.done {
            self.state.set_busy_text(Some(format!("Checking {}…", self.tree.name()).into()));
        }
        let wait = self.gate.wait.clone();
        Accepting::Wait(cx.spawn(async move |this, cx| {
            let _ = wait.await;
            this.update(cx, |dialog, _| match dialog.refusal.clone() {
                None => Ok(true),
                Some(refusal) => {
                    dialog.state.error = Some(refusal);
                    Ok(false)
                }
            })?
        }))
    }
}

// ------------------------------------------------------------------------------------------------ branches

/// "New branch" at the current commit (R32: "The new branch starts at the selected checkout's HEAD."). C#:
/// `NewBranchDialog`.
pub struct NewBranchDialog {
    state: DialogState,
    form: Form,
    existing: Rc<RefCell<HashSet<String>>>,
    pub name: FieldId,
}

dialog_events!(NewBranchDialog);

impl NewBranchDialog {
    pub fn new(checkout_name: &str, head: Option<&str>, existing: HashSet<String>) -> Self {
        let existing = Rc::new(RefCell::new(existing));
        let mut state = DialogState::new("New branch");
        state.subtitle = Some(
            match head {
                Some(head) if head.len() >= 8 => {
                    format!("Starts at {} in {checkout_name} and switches to it.", &head[..8])
                }
                _ => format!("Starts at the current commit of {checkout_name} and switches to it."),
            }
            .into(),
        );
        state.primary_text = "Create branch".into();
        let mut form = Form::new();
        let validating = existing.clone();
        let name =
            form.add(TextField::new("Branch name").placeholder("feature/name").required().validate(move |text| {
                let text = text.trim();
                if validating.borrow().contains(text) {
                    Some(format!("A branch named {text} already exists."))
                } else {
                    RepositoryRegistry::branch_name_problem(Some(text))
                }
            }));
        Self { state, form, existing, name }
    }

    pub fn name_text(&self) -> String {
        self.form.text(self.name).trim().to_string()
    }

    /// The branch names as read behind the open dialog (it opened with the cached ones).
    pub fn update_existing(&mut self, existing: HashSet<String>, cx: &mut Context<Self>) {
        *self.existing.borrow_mut() = existing;
        cx.notify();
    }
}

impl DialogModel for NewBranchDialog {
    fn dialog(&self) -> &DialogState {
        &self.state
    }

    fn dialog_mut(&mut self) -> &mut DialogState {
        &mut self.state
    }

    fn can_accept(&self, cx: &App) -> bool {
        self.form_can_accept(cx)
    }
}

impl FormModel for NewBranchDialog {
    fn form(&self) -> &Form {
        &self.form
    }

    fn form_mut(&mut self) -> &mut Form {
        &mut self.form
    }
}

/// "Publish branch": the remote to publish to (R32: origin or the first remote; the value must be listed). C#:
/// `PublishDialog`.
pub struct PublishDialog {
    state: DialogState,
    form: Form,
    pub remote: FieldId,
}

dialog_events!(PublishDialog);

impl PublishDialog {
    pub fn new(branch: &str, remotes: &[String]) -> Self {
        let mut state = DialogState::new(format!("Publish {branch}"));
        state.subtitle = Some(format!("Push {branch} to a remote and track it from now on.").into());
        state.primary_text = "Publish".into();
        let mut form = Form::new();
        let mut field =
            ChoiceField::new("Remote", remotes.iter().map(|remote| ChoiceItem::text(remote.clone())).collect());
        if remotes.iter().any(|remote| remote == "origin") {
            field = field.selected_key("origin");
        }
        let remote = form.add(field);
        Self { state, form, remote }
    }

    /// Offers `remote` first, where it is listed (`branch.<name>.pushRemote`, `remote.pushDefault`).
    pub fn prefer(&mut self, remote: &str) {
        if self.remotes().iter().any(|listed| listed == remote) {
            self.form.select(self.remote, Some(remote));
        }
    }

    /// The chosen remote.
    pub fn selected_remote(&self) -> Option<String> {
        self.form.selected(self.remote).map(|item| item.key.to_string())
    }

    /// The listed remotes.
    pub fn remotes(&self) -> Vec<String> {
        match self.form.field(self.remote).kind() {
            FieldKind::Choice(choice) => choice.items().iter().map(|item| item.key.to_string()).collect(),
            _ => Vec::new(),
        }
    }

    /// The remotes as read behind the open dialog.
    pub fn set_remotes(&mut self, remotes: &[String], cx: &mut Context<Self>) {
        self.form.set_items(self.remote, remotes.iter().map(|remote| ChoiceItem::text(remote.clone())).collect());
        cx.notify();
    }
}

impl DialogModel for PublishDialog {
    fn dialog(&self) -> &DialogState {
        &self.state
    }

    fn dialog_mut(&mut self) -> &mut DialogState {
        &mut self.state
    }

    fn can_accept(&self, cx: &App) -> bool {
        self.form_can_accept(cx)
    }
}

impl FormModel for PublishDialog {
    fn form(&self) -> &Form {
        &self.form
    }

    fn form_mut(&mut self) -> &mut Form {
        &mut self.form
    }
}

/// "Rewrite remote branch": names the exact replacement and asks for the branch name typed exactly (ordinal), as R32.
/// The primary button stays disabled until it matches. Destructive: Enter cancels and focus starts on Cancel.
///
/// It opens at once on the branch's upstream; the rewrite (the lease pinned to the last fetched remote tip) is
/// prepared behind it (`prepared`), and the subtitle then names both commits. A preparation Git refuses shows its
/// reason in the footer and disables the button; accepting before it ends waits for it. C#: `RewriteRemoteDialog`.
pub struct RewriteRemoteDialog {
    state: DialogState,
    form: Form,
    remote_branch: Rc<RefCell<String>>,
    gate: Gate,
    refusal: Option<String>,
    rewrite: Option<RemoteRewrite>,
    pub confirmation: FieldId,
}

dialog_events!(RewriteRemoteDialog);

impl RewriteRemoteDialog {
    /// `remote`: the upstream's remote, from the status. `remote_branch`: the upstream's branch on that remote, from
    /// the status (replaced by the prepared one).
    pub fn new(remote: &str, remote_branch: &str, local_commit: &str, ahead: u32, behind: u32) -> Self {
        let remote_branch_cell = Rc::new(RefCell::new(remote_branch.to_string()));
        let mut state = DialogState::new("Rewrite remote branch");
        state.subtitle = Some(format!("Replace {remote}/{remote_branch} with {}.", short(local_commit)).into());
        state.primary_text = "Rewrite remote branch".into();
        state.destructive = true;
        let mut form = Form::new();
        let tail = "The push is refused if the remote branch moved after your last fetch.";
        let replaces = |pronoun: &str| {
            if ahead > 0 { format!(" and the {} here replace {pronoun}", plural_commits(ahead)) } else { String::new() }
        };
        let note = if behind == 1 {
            format!("The remote commit this branch does not have is discarded{}. {tail}", replaces("it"))
        } else {
            format!("The {behind} remote commits this branch does not have are discarded{}. {tail}", replaces("them"))
        };
        form.add(FormField::note(note));
        let matching = remote_branch_cell.clone();
        let confirmation = form.add(
            TextField::new("Type the remote branch name to confirm")
                .placeholder(remote_branch.to_string())
                .required()
                .monospace()
                .validate(move |text| {
                    (text != matching.borrow().as_str()).then(|| "The remote branch name did not match.".to_string())
                }),
        );
        Self {
            state,
            form,
            remote_branch: remote_branch_cell,
            gate: Gate::new(),
            refusal: None,
            rewrite: None,
            confirmation,
        }
    }

    /// A dialog that is prepared from the start (C#: the constructor taking a `RemoteRewrite`).
    pub fn with_rewrite(rewrite: RemoteRewrite, ahead: u32, behind: u32) -> Self {
        let mut this =
            Self::new(&rewrite.remote, &branch_of(&rewrite.remote_ref), &rewrite.local_commit, ahead, behind);
        this.set_prepared(rewrite);
        this
    }

    /// The remote branch the confirmation must name.
    pub fn remote_branch(&self) -> String {
        self.remote_branch.borrow().clone()
    }

    /// What the user typed to confirm (not trimmed: the match is exact).
    pub fn confirmation_text(&self) -> &str {
        self.form.text(self.confirmation)
    }

    /// The prepared rewrite, or `None` while it is prepared behind the dialog (or was refused).
    pub fn rewrite(&self) -> Option<&RemoteRewrite> {
        self.rewrite.as_ref()
    }

    /// Why Git refused to prepare the rewrite, or `None`.
    pub fn refusal(&self) -> Option<&str> {
        self.refusal.as_deref()
    }

    /// The rewrite is prepared: the subtitle names the remote commit it replaces.
    pub fn prepared(&mut self, rewrite: RemoteRewrite, cx: &mut Context<Self>) {
        self.set_prepared(rewrite);
        cx.notify();
    }

    fn set_prepared(&mut self, rewrite: RemoteRewrite) {
        *self.remote_branch.borrow_mut() = branch_of(&rewrite.remote_ref);
        self.state.subtitle = Some(
            format!(
                "Replace {}/{} at {} with {}.",
                rewrite.remote,
                self.remote_branch.borrow(),
                short(&rewrite.expected_remote_commit),
                short(&rewrite.local_commit)
            )
            .into(),
        );
        self.rewrite = Some(rewrite);
        self.gate.set();
    }

    /// Git refused to prepare it: the reason shows in the footer and the button is disabled.
    pub fn refuse(&mut self, reason: impl Into<String>, cx: &mut Context<Self>) {
        let reason = reason.into();
        self.refusal = Some(reason.clone());
        self.state.error = Some(reason);
        self.gate.set();
        cx.notify();
    }
}

impl DialogModel for RewriteRemoteDialog {
    fn dialog(&self) -> &DialogState {
        &self.state
    }

    fn dialog_mut(&mut self) -> &mut DialogState {
        &mut self.state
    }

    fn can_accept(&self, cx: &App) -> bool {
        self.form_can_accept(cx) && self.refusal.is_none()
    }

    fn on_accepting(&mut self, _cancel: &Cancel, cx: &mut Context<Self>) -> Accepting {
        if !self.gate.done {
            self.state.set_busy_text(Some("Preparing remote rewrite…".into()));
        }
        let wait = self.gate.wait.clone();
        Accepting::Wait(cx.spawn(async move |this, cx| {
            let _ = wait.await;
            this.update(cx, |dialog, _| {
                if let Some(refusal) = dialog.refusal.clone() {
                    dialog.state.error = Some(refusal);
                    return Ok(false);
                }
                // The prepared remote branch can differ from the upstream's name the dialog opened with.
                if dialog.rewrite.is_none() || dialog.confirmation_text() != dialog.remote_branch() {
                    dialog.state.error = Some("The remote branch name did not match.".into());
                    return Ok(false);
                }
                Ok(true)
            })?
        }))
    }
}

impl FormModel for RewriteRemoteDialog {
    fn form(&self) -> &Form {
        &self.form
    }

    fn form_mut(&mut self) -> &mut Form {
        &mut self.form
    }
}

fn branch_of(remote_ref: &str) -> String {
    remote_ref.strip_prefix("refs/heads/").unwrap_or(remote_ref).to_string()
}

fn plural_commits(count: u32) -> String {
    if count == 1 { "1 local commit".to_string() } else { format!("{count} local commits") }
}

// ------------------------------------------------------------------------------------------------ switch with changes

/// "Switch to feature/x with uncommitted changes?": stash them so the branch starts clean (the default), or bring them
/// along when they do not conflict. Cancel keeps everything as it is. C#: `SwitchWithChangesDialog`.
pub struct SwitchWithChangesDialog {
    state: DialogState,
    pub message: SharedString,
    pub target: Option<SharedString>,
    /// The branch to switch to.
    pub branch: String,
}

dialog_events!(SwitchWithChangesDialog);

impl SwitchWithChangesDialog {
    pub fn new(target: &str, current: &str, changed_files: usize) -> Self {
        let mut state = DialogState::new(format!("Switch to {target} with uncommitted changes?"));
        state.primary_text = "Stash and switch".into();
        state.secondary_text = Some("Bring changes".into());
        state.width = 480.0;
        let files = if changed_files == 1 {
            "1 changed file".to_string()
        } else {
            format!("{} changed files", n0(changed_files as i64))
        };
        let message = format!(
            "{files} on {current}. Stash them so {target} starts clean, or bring them along if they don't conflict."
        );
        Self { state, message: message.into(), target: None, branch: target.to_string() }
    }

    /// The user chose "Bring changes" (a plain switch).
    pub fn bring_changes(&self) -> bool {
        self.state.chose_secondary()
    }
}

impl DialogModel for SwitchWithChangesDialog {
    fn dialog(&self) -> &DialogState {
        &self.state
    }

    fn dialog_mut(&mut self) -> &mut DialogState {
        &mut self.state
    }
}

#[cfg(test)]
mod url_tests {
    use super::validate_url;

    #[test]
    fn an_address_with_a_password_or_a_query_says_what_to_leave_out() {
        let leave = "Leave the password out of the address. The app asks for it when the server does.";
        for url in ["https://ann:x@example.com/r.git", "http://ann:x@example.com/r.git?y=1"] {
            assert_eq!(validate_url(url).as_deref(), Some(leave), "{url}");
        }
        assert_eq!(
            validate_url("https://example.com/r.git?y=1").as_deref(),
            Some("Leave everything from \"?\" on out of the address.")
        );
    }

    #[test]
    fn an_address_without_a_host_is_said_so_while_it_is_typed() {
        for bare in ["https://", "http://", "https:///x.git", "https://ann@/x.git", "ssh:///x"] {
            let message = validate_url(bare).unwrap_or_default();
            assert!(message.contains("host name"), "{bare}: {message}");
        }
        assert!(validate_url("https://example.com/team/project.git").is_none());
        assert!(validate_url("git@example.com:team/project.git").is_none());
        assert!(validate_url("C:/repos/project").is_none());
    }
}
