//! Port of `Workflow/CherryPickActions.cs`.
//!
//! Cherry-pick: the History command (dialog, then the write), the banner's Continue, Skip and Abort, and the conflict
//! tools under the Changes lists. Every write goes through the operation tracker and re-reads the checkout after it.
//!
//! Deviations:
//! - An entity (`CherryPickActions`) instead of a static `Attach`. Command conditions read the History workflow, the
//!   banner and Changes, never this entity (a command refreshes while it is being updated).
//! - Progress is the shared `GitOperationProgress` with `may_prompt` false, so there is no sign-in hint. Large files
//!   that a pick needs can want a sign-in: the dialog opens and the same step runs again (`signin::run_asking`).
//! - "Show" selects the commits through `HistoryWorkflow::show_commits`, `WorkspaceController::set_view` (or `enter`
//!   when History is showing) and `select_pending`, in the order C#'s `ShowCommits` does them.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use gpui::{App, AppContext as _, AsyncApp, Context, Entity, SharedString, Subscription, Task, WeakEntity};
use sgd_core::{
    Cancel, CherryPickOptions, CherryPickResult, CherryPickState, CherryPickStop, ConflictSide, Git, GitError,
    LostWithPick, Progress, RepositoryLocation, WriteKind,
};

use super::{
    AfterWrite, ChangeSelection, ChangesWorkflow, CherryPickBanner, CherryPickDialog, CherryPickPlan, CherryPickRules,
    HistoryWorkflow, WorkspaceController, WorkspaceSession, WorkspaceView, group,
};
use crate::commands::{CommandHandler, CommandRegistry, changes_commands, cherry_pick_commands as ids};
use crate::dialogs::{ConfirmationDialog, DialogModel, DialogService};
use crate::header::HeaderActions;
use crate::header::{CHECKOUT_CHANGED, noted, short_notice};
use crate::operations::{
    Download, GitOperationProgress, NoticeAction, OperationError, OperationHandle, OperationOptions, OperationTracker,
};
use crate::settings::PathKeys;
use crate::shell::TitleBarViewModel;
use crate::signin::run_asking;

/// How a write ended once the tracker is done with it.
enum Outcome {
    Done {
        result: Box<CherryPickResult>,
        stashed: bool,
        /// The stash that was made.
        stash_id: Option<String>,
        /// Cancel was pressed: what was done until then stays.
        cancelled: bool,
    },
    /// Git refused before applying anything: changes would be overwritten.
    Refused(String),
}

/// What a question is about: the cherry-pick as it was read and the files it named.
type Asked = (CherryPickState, LostWithPick);

/// How many of the staged files a question names; the rest are counted.
const NAMED: usize = 5;

/// What is said above the files whose staged changes Skip or Abort throws away.
const STAGED_LOST: &str = "The staged changes of these files are removed too. They can't be brought back by the app.";

/// What is said above the files in conflict that somebody worked on, which Skip or Abort takes away.
const CONFLICTS_LOST: &str =
    "Your work in these files, which are in conflict, is removed too. It can't be brought back by the app.";

/// What is said when the files of a cherry-pick that can't be read could not be listed either.
const UNREAD_LOST: &str = "Files in conflict and staged changes are removed. What would be lost could not be read.";

/// A sentence of a question and the files it is about.
type Part = (SharedString, SharedString);

/// The sentences and lists of a question about what `lost` names: the first pair, and the second when both lists have
/// names.
fn lost_parts(lost: &LostWithPick) -> (Option<Part>, Option<Part>) {
    let part = |said: &'static str, files: &[String]| {
        (!files.is_empty()).then(|| (SharedString::from(said), SharedString::from(lost_files(files))))
    };
    let (staged, conflicts) = (part(STAGED_LOST, &lost.staged), part(CONFLICTS_LOST, &lost.in_conflict));
    match (staged, conflicts) {
        (Some(staged), conflicts) => (Some(staged), conflicts),
        (None, conflicts) => (conflicts, None),
    }
}

/// The files a question names, one a line.
pub(super) fn lost_files(files: &[String]) -> String {
    let mut lines: Vec<String> = files.iter().take(NAMED).cloned().collect();
    if files.len() > NAMED {
        lines.push(format!("and {} more", group(files.len() - NAMED)));
    }
    lines.join("\n")
}

/// Whether the write was refused because there is more to lose than the question named: it is asked again then.
fn lost_more(git: &Git, location: &RepositoryLocation, seen: &CherryPickState, named: &LostWithPick) -> bool {
    let more = |now: &[String], named: &[String]| now.iter().any(|file| !named.contains(file));
    lost_now(git, location).is_ok_and(|now| {
        now.is_some_and(|(now, lost)| {
            same_pick(&now, seen) && (more(&lost.staged, &named.staged) || more(&lost.in_conflict, &named.in_conflict))
        })
    })
}

/// The cherry-pick as it is now and the files that Skip or Abort would throw away with it.
fn lost_now(git: &Git, location: &RepositoryLocation) -> anyhow::Result<Option<(CherryPickState, LostWithPick)>> {
    let Some(state) = git.read_cherry_pick_for_show(location)? else { return Ok(None) };
    let lost = git.lost_with_pick(location, &state)?;
    Ok(Some((state, lost)))
}

/// Whether the two differ at most in what is staged and in conflict: the same cherry-pick at the same commit.
fn same_pick(a: &CherryPickState, b: &CherryPickState) -> bool {
    CherryPickState { work: None, ..a.clone() } == CherryPickState { work: None, ..b.clone() }
}

/// C#: `CherryPickActions`.
pub struct CherryPickActions {
    /// The checkout and the stash of a "Stash and cherry-pick" that stopped, while its pick is in progress.
    stranded: Option<(String, String)>,
    /// For the sign-in dialogs: the header's actions make their flow.
    title: WeakEntity<TitleBarViewModel>,
    workspace: Entity<WorkspaceController>,
    operations: Entity<OperationTracker>,
    history: Entity<HistoryWorkflow>,
    changes: Entity<ChangesWorkflow>,
    banner: Entity<CherryPickBanner>,
    commands: Entity<CommandRegistry>,
    dialogs: Entity<DialogService>,
    _subscriptions: Vec<Subscription>,
}

const BANNER_COMMANDS: [&str; 6] =
    [ids::CONTINUE, ids::SKIP, ids::ABORT, ids::USE_OURS, ids::USE_THEIRS, ids::MARK_RESOLVED];

impl CherryPickActions {
    /// The message of the stash "Stash and cherry-pick" makes.
    pub fn stash_message(plan: &CherryPickPlan) -> String {
        format!("Before cherry-picking {} from {}", plan.count_text(), plan.source)
    }

    /// What the person is told when the cherry-pick fails after "Stash and cherry-pick" stashed their changes: whether
    /// Git refused it, or this app declines it by name, or another program holds a lock, the changes are in the stash.
    /// The explanation first, the reason after a blank line: the status row shows the first paragraph.
    pub fn after_stash(error: anyhow::Error, stash_message: &str) -> anyhow::Error {
        match error.downcast_ref::<GitError>() {
            Some(git_error) => anyhow::Error::new(GitError {
                message: format!(
                    "Could not cherry-pick. Your changes are safe in the stash “{stash_message}”.\n\n{}",
                    git_error.message
                ),
                exit_code: git_error.exit_code,
            }),
            None => anyhow::anyhow!(
                "The cherry-pick was not done. Your changes are safe in the stash “{stash_message}”.\n\n{error}"
            ),
        }
    }

    /// Git refused because changes would be overwritten: the same words for staged changes ("your local changes would be
    /// overwritten by cherry-pick"), modified files and untracked files in the way (Git 2.39 too).
    pub fn would_be_overwritten(message: &str) -> bool {
        message.to_lowercase().contains("would be overwritten")
    }

    /// The files Git lists (tab-indented lines) when it refuses to overwrite them. C#: `HeaderActions.OverwrittenFiles`.
    pub fn overwritten_files(message: &str) -> Vec<String> {
        let mut files: Vec<String> = Vec::new();
        for line in message.replace("\r\n", "\n").replace('\r', "\n").split('\n') {
            if line.starts_with('\t') && !line.trim().is_empty() {
                let line = line.trim().to_string();
                if !files.contains(&line) {
                    files.push(line);
                }
            }
        }
        files
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        workspace: Entity<WorkspaceController>,
        operations: Entity<OperationTracker>,
        banner: Entity<CherryPickBanner>,
        commands: Entity<CommandRegistry>,
        dialogs: Entity<DialogService>,
        title: WeakEntity<TitleBarViewModel>,
        cx: &mut Context<Self>,
    ) -> Self {
        let history = workspace.read(cx).history().clone();
        let changes = workspace.read(cx).changes().clone();
        let compare = workspace.read(cx).compare().clone();
        let subscriptions = vec![
            cx.observe(&history, |this, _, cx| this.refresh_start(cx)),
            cx.observe(&compare, |this, _, cx| this.refresh_start(cx)),
            cx.subscribe(&banner, |this, _, _, cx| this.refresh_banner(cx)),
            cx.subscribe(&changes, |this, _, _, cx| this.refresh_banner(cx)),
        ];
        let this = Self {
            stranded: None,
            title,
            workspace,
            operations,
            history,
            changes,
            banner,
            commands,
            dialogs,
            _subscriptions: subscriptions,
        };
        this.attach(cx);
        this.refresh_start(cx);
        this.refresh_banner(cx);
        this
    }

    fn refresh_start(&self, cx: &mut Context<Self>) {
        let history = self.history.read(cx);
        let label = history.cherry_pick_label();
        let other = history.is_other_branch();
        let description = if history.cherry_pick().allowed {
            history.cherry_pick().reason.clone()
        } else {
            CherryPickRules::DESCRIPTION.to_string()
        };
        self.commands.update(cx, |commands, cx| {
            commands.set_label(ids::START, &label, cx);
            // The menu offers it on another branch's history; the shortcut works everywhere and says why it can't.
            commands.set_visible(ids::START, other, cx);
            commands.set_description(ids::START, &description, cx);
            commands.refresh(ids::START, cx);
        });
    }

    fn refresh_banner(&self, cx: &mut Context<Self>) {
        let (ours, theirs) = {
            let banner = self.banner.read(cx);
            (banner.use_ours_text(), banner.use_theirs_text())
        };
        self.commands.update(cx, |commands, cx| {
            commands.set_label(ids::USE_OURS, &ours, cx);
            commands.set_label(ids::USE_THEIRS, &theirs, cx);
            for id in BANNER_COMMANDS {
                commands.refresh(id, cx);
            }
        });
    }

    fn show_shortened(
        &self,
        notice: String,
        actions: Vec<NoticeAction>,
        short: Option<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.show_notice(notice.clone(), actions, cx);
        if let Some(short) = short {
            self.operations.update(cx, |tracker, cx| tracker.shorten_notice(&notice, short, cx));
        }
    }

    fn show_notice(&self, notice: String, actions: Vec<NoticeAction>, cx: &mut Context<Self>) {
        self.operations.update(cx, |tracker, cx| tracker.show_notice(Some(SharedString::from(notice)), actions, cx));
    }

    // ------------------------------------------------------------------ start

    pub fn start(&mut self, cx: &mut Context<Self>) -> Task<()> {
        let Some(session) = self.workspace.read(cx).session().cloned() else { return Task::ready(()) };
        let history = self.history.read(cx);
        let Some(plan) = history.cherry_pick_plan().cloned().filter(|_| history.cherry_pick().allowed) else {
            return Task::ready(());
        };
        // Opens at once on what History holds; a merge commit's parents are named behind it.
        let changes = &session.status.changes;
        let dialog =
            cx.new(|_| CherryPickDialog::new(plan.clone(), changes.len(), changes.iter().any(|c| c.is_staged())));
        let shown = self.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog.clone(), cx));
        if let Some(merge) = plan.oldest_first.iter().find(|commit| commit.parents.len() > 1) {
            let (git, location, parents) = (session.git.clone(), session.location.clone(), merge.parents.clone());
            dialog.update(cx, |dialog, cx| {
                drop(dialog.load_behind(
                    "Reading the merge commit's parents…",
                    move |cancel: Cancel| async move { git.read_messages(&location, &parents, &cancel) },
                    |dialog, messages, cx| {
                        let subjects: Vec<String> = messages
                            .iter()
                            .map(|message| message.split('\n').next().unwrap_or("").trim().to_string())
                            .collect();
                        dialog.parents_loaded(&subjects, cx);
                    },
                    |_, _, _| {},
                    cx,
                ));
            });
        }
        cx.spawn(async move |this, cx| {
            if !shown.await {
                return;
            }
            let (options, stash) = dialog.read_with(cx, |dialog, _| (dialog.options(), dialog.stash_first()));
            let run = this
                .update(cx, |this, cx| {
                    if !this.still_the_same(&session, &plan, cx) {
                        return None;
                    }
                    let current = this.workspace.read(cx).session().cloned()?;
                    Some(this.run(current, plan, options, stash, cx))
                })
                .ok()
                .flatten();
            if let Some(run) = run {
                run.await;
            }
        })
    }

    /// After a dialog: the same checkout at the same HEAD, nothing in progress and nothing writing; reports why not.
    fn still_the_same(&self, before: &WorkspaceSession, plan: &CherryPickPlan, cx: &mut Context<Self>) -> bool {
        let same = self.workspace.read(cx).session().is_some_and(|now| {
            PathKeys::same(Some(&now.checkout_path()), Some(&before.checkout_path()))
                && now.status.head.as_deref() == Some(plan.expected_head.as_str())
                && now.status.operation.is_none()
        }) && !self.operations.read(cx).is_writing();
        if !same {
            self.operations.update(cx, |tracker, cx| {
                tracker.report_error(
                    OperationError {
                        summary: "The checkout changed. Select the commits again to cherry-pick them.".into(),
                        details:
                            "HEAD, the checkout or a running operation changed while the cherry-pick dialog was open."
                                .into(),
                        operation: Some("Cherry-pick".into()),
                    },
                    cx,
                )
            });
        }
        same
    }

    fn run(
        &mut self,
        session: Rc<WorkspaceSession>,
        plan: CherryPickPlan,
        options: CherryPickOptions,
        stash: bool,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        let count = plan.count_text();
        let text = if options.no_commit {
            format!("Staging the changes of {count} from {}…", plan.source)
        } else {
            format!("Cherry-picking {count} to {}…", plan.target)
        };
        let message = Self::stash_message(&plan);
        let operation_text =
            if stash { "Stashing changes before the cherry-pick…".to_string() } else { text.clone() };
        self.stranded = None;
        let (git, location, ids) = (session.git.clone(), session.location.clone(), plan.ids());
        let clock = self.workspace.read(cx).clock().clone();
        let work_options = options;
        // the stash, when the pick did not happen and the changes stayed in it
        let kept: Arc<Mutex<Option<String>>> = Arc::default();
        let attempt = {
            let kept = kept.clone();
            let git = git.clone();
            move |handle: OperationHandle| {
                let mut stashed = false;
                let mut left = Vec::new();
                // the stash and the checkout as it left it: what a pick that changes nothing gives back
                let mut made = None;
                let mut stash_id = None;
                handle.downloads_for(Some(if stash { Download::Stashed } else { Download::Pick }));
                if stash {
                    let progress =
                        GitOperationProgress::new(&*clock, handle.clone(), "Stashing changes", false, false, None);
                    let report = |value: Progress| progress.report(value);
                    let pushed =
                        git.stash_with_progress(&location, Some(&message), true, Some(&report), handle.cancel())?;
                    handle.offer_cancel();
                    (stashed, left) = (pushed.created, pushed.notices());
                    stash_id = pushed.id.clone();
                    made = pushed.id.clone().zip(pushed.id.as_ref().and_then(|_| git.status(&location).ok()));
                    handle.report(Some(&text), None);
                }
                let progress =
                    GitOperationProgress::new(&*clock, handle.clone(), text.trim_end_matches('…'), true, false, None);
                let report = |value: Progress| progress.report(value);
                match git.cherry_pick(&location, &ids, &work_options, Some(&report), handle.cancel()) {
                    Ok(mut result) => {
                        result.notices.splice(0..0, left);
                        let cancelled = handle.cancel().is_cancelled();
                        Ok(Outcome::Done { result: Box::new(result), stashed, stash_id, cancelled })
                    }
                    // Stopped after the changes were stashed: they come back where nothing else was changed (with a
                    // Cancel of their own), and else the person hears where they are.
                    Err(error) if stashed => {
                        let back = made.is_some_and(|(id, clean)| {
                            HeaderActions::bring_changes_back(&*clock, &handle, &git, &location, &id, &clean)
                        });
                        if !back {
                            *kept.lock().expect("the stash is not poisoned") = stash_id.clone();
                        }
                        if back {
                            handle.say_when_cancelled("Cherry-pick cancelled. Your changes are back.");
                            Err(error)
                        } else if sgd_core::is_cancelled(&error) {
                            handle.say_when_cancelled(&format!("Cancelled. Your changes are in the stash “{message}”"));
                            Err(error)
                        } else {
                            Err(Self::after_stash(error, &message))
                        }
                    }
                    Err(error) => match error.downcast_ref::<GitError>() {
                        Some(git_error) if Self::would_be_overwritten(&git_error.message) => {
                            Ok(Outcome::Refused(git_error.message.clone()))
                        }
                        _ => {
                            handle.say_when_cancelled("Cherry-pick cancelled. Nothing was changed.");
                            Err(error)
                        }
                    },
                }
            }
        };
        let run = self.run_write(&session, operation_text, Arc::new(attempt), cx);
        cx.spawn(async move |this, cx| {
            let outcome = run.await;
            let next = this
                .update(cx, |this, cx| {
                    this.workspace.update(cx, |workspace, cx| workspace.refresh(true, cx));
                    match outcome {
                        Some(Outcome::Refused(refused)) => Some(this.offer_stash(session, plan, options, refused, cx)),
                        Some(Outcome::Done { result, stashed, stash_id, cancelled }) => {
                            let stash = stashed.then(|| Self::stash_message(&plan));
                            // (a stopped run names what it picked in its state)
                            let done = result.state.as_ref().map_or(result.created.len(), |state| state.applied.len());
                            let all = plan.oldest_first.len();
                            let after = (done > 0 && done < all).then(|| {
                                let how = if cancelled { "Cancelled" } else { "The cherry-pick stopped" };
                                format!("{how} after {done} of {all} commits")
                            });
                            let stopped = after.as_deref();
                            this.report(&result, &plan.target, options.no_commit, stash.as_deref(), stopped, cx);
                            // Changes left in the stash by a pick that stopped come back once no pick is in the way:
                            // at once, or when this one has been continued to its end, skipped or aborted.
                            if let Some(id) = stash_id.filter(|_| result.stop.is_some()) {
                                if result.state.is_some() {
                                    this.stranded = Some((session.checkout_path(), id));
                                } else if result.conflicted_paths.is_empty() {
                                    this.offer_changes_back(&session, &id, cx);
                                }
                            }
                            None
                        }
                        None => {
                            if let Some(id) = kept.lock().expect("the stash is not poisoned").take() {
                                this.offer_changes_back(&session, &id, cx);
                            }
                            None
                        }
                    }
                })
                .ok()
                .flatten();
            if let Some(next) = next {
                next.await;
            }
        })
    }

    /// "Bring them back" beside what the status row says now, when the stash `id` is still there. The header's actions
    /// apply it, as after a switch. The stashes are read first, so another message may have come: that one gets no button.
    fn offer_changes_back(&mut self, session: &Rc<WorkspaceSession>, id: &str, cx: &mut Context<Self>) {
        let Some(actions) = self.title.upgrade().and_then(|title| title.read(cx).actions().cloned()) else { return };
        let (session, id, operations) = (session.clone(), id.to_string(), self.operations.clone());
        let said = operations.read(cx).said();
        let (git, location) = (session.git.clone(), session.location.clone());
        let read = cx.background_spawn(crate::threading::guarded_read(async move { git.stashes(&location) }));
        cx.spawn(async move |_, cx| {
            let Some(entry) = read.await.unwrap_or_default().into_iter().find(|stash| stash.id == id) else { return };
            cx.update(|cx| {
                if operations.read(cx).said() == said {
                    actions.update(cx, |actions, cx| actions.offer_changes_back(session, entry, cx));
                }
            });
        })
        .detach();
    }

    /// The pick in `session` is over: what it left in a stash can come back.
    fn offer_stranded(&mut self, session: &Rc<WorkspaceSession>, cx: &mut Context<Self>) {
        let here = |(path, _): &(String, String)| PathKeys::same(Some(path), Some(&session.checkout_path()));
        if self.stranded.as_ref().is_some_and(here)
            && let Some((_, id)) = self.stranded.take()
        {
            self.offer_changes_back(session, &id, cx);
        }
    }

    /// One write through the tracker that asks for a sign-in when large files need one, and then runs again. `None`: it
    /// failed or was cancelled, which the status row says.
    fn run_write<T: Send + 'static>(
        &mut self,
        session: &Rc<WorkspaceSession>,
        text: String,
        attempt: Arc<dyn Fn(OperationHandle) -> anyhow::Result<T> + Send + Sync>,
        cx: &mut Context<Self>,
    ) -> Task<Option<T>> {
        let tracker = self.operations.clone();
        let started = tracker.update(cx, |tracker, cx| {
            let started = tracker.start(text.clone(), OperationOptions::WRITE, cx);
            if let Err(error) = &started {
                tracker.report_error(OperationError::from_error(error, Some(&text)), cx);
            }
            started
        });
        let Ok(handle) = started else { return Task::ready(None) };
        let flow = self
            .title
            .upgrade()
            .and_then(|title| title.read(cx).actions().cloned())
            .map(|actions| actions.read(cx).sign_in_flow(&session.git));
        let checkout = session.checkout_path();
        cx.spawn(async move |this, cx| {
            let still_valid = {
                let this = this.clone();
                move |cx: &mut AsyncApp| {
                    this.update(cx, |this, cx| {
                        let now = this.workspace.read(cx).session();
                        now.is_some_and(|now| PathKeys::same(Some(&now.checkout_path()), Some(&checkout)))
                    })
                    .unwrap_or(false)
                }
            };
            let asked = run_asking(flow, tracker, handle, None, &still_valid, attempt, cx).await;
            this.update(cx, |this, cx| {
                if asked.checkout_changed {
                    this.show_notice(CHECKOUT_CHANGED.to_string(), Vec::new(), cx);
                } else if let Some(warning) = asked.warning {
                    this.show_notice(warning, Vec::new(), cx);
                }
            })
            .ok();
            asked.value
        })
    }

    /// Git refused because local changes or untracked files would be overwritten: offer to stash them and go on.
    fn offer_stash(
        &mut self,
        session: Rc<WorkspaceSession>,
        plan: CherryPickPlan,
        options: CherryPickOptions,
        refused: String,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        let files = Self::overwritten_files(&refused);
        let message = format!(
            "{} changes the cherry-pick would overwrite. Stash the changes so the cherry-pick starts clean, or cancel and keep them.",
            match files.len() {
                1 => "This file has",
                0 => "This checkout has",
                _ => "These files have",
            }
        );
        let target = if files.is_empty() { OperationError::headline(&refused) } else { files.join("\n") };
        let offer = cx.new(|_| {
            ConfirmationDialog::new(
                format!("Could not cherry-pick to {}", plan.target),
                message,
                Some(target.into()),
                "Stash and cherry-pick",
                false,
            )
        });
        let shown = self.dialogs.update(cx, |dialogs, cx| dialogs.show(offer, cx));
        cx.spawn(async move |this, cx| {
            if !shown.await {
                return;
            }
            let run = this
                .update(cx, |this, cx| {
                    if !this.still_the_same(&session, &plan, cx) {
                        return None;
                    }
                    let current = this.workspace.read(cx).session().cloned()?;
                    Some(this.run(current, plan, options, true, cx))
                })
                .ok()
                .flatten();
            if let Some(run) = run {
                run.await;
            }
        })
    }

    /// The success notice's quiet Show button: this checkout's History with the new commits selected. It does nothing
    /// once another checkout is open (the commits are not in its history).
    fn show_action(&self, created: &[String], cx: &App) -> NoticeAction {
        let checkout = self.workspace.read(cx).session().map(|session| session.checkout_path());
        let (workspace, history) = (self.workspace.clone(), self.history.clone());
        let created: Vec<String> = created.to_vec();
        let tooltip = if created.len() == 1 {
            "Select the new commit in History".to_string()
        } else {
            format!("Select the {} new commits in History", created.len())
        };
        // The button runs inside the tracker's own update (it clears the notice first), and showing History starts
        // reads that use the tracker: the work is deferred to the end of that update.
        NoticeAction::new("Show", move |_, cx| {
            let (workspace, history, created, checkout) =
                (workspace.clone(), history.clone(), created.clone(), checkout.clone());
            cx.defer(move |cx| {
                let same = workspace
                    .read(cx)
                    .session()
                    .is_some_and(|session| PathKeys::same(Some(&session.checkout_path()), checkout.as_deref()));
                if !same {
                    return;
                }
                // (the page "Compare branches" or "Find in files" would cover the rows)
                let compare = workspace.read(cx).compare().clone();
                compare.update(cx, |compare, cx| compare.close(cx));
                let find = workspace.read(cx).find().clone();
                find.update(cx, |find, cx| find.close(cx));
                if !history.update(cx, |history, cx| history.show_commits(&created, cx)) {
                    return;
                }
                if workspace.read(cx).view() != WorkspaceView::History {
                    workspace.update(cx, |workspace, cx| workspace.set_view(WorkspaceView::History, cx));
                } else {
                    history.update(cx, |history, cx| history.enter(cx));
                }
                history.update(cx, |history, cx| history.select_pending(cx));
            });
        })
        .with_tooltip(tooltip)
    }

    /// The status row after a cherry-pick write: what was done, or where it stopped (the banner has the rest).
    fn report(
        &mut self,
        result: &CherryPickResult,
        target: &str,
        no_commit: bool,
        stash: Option<&str>,
        // "… after 2 of 5 commits", when it stopped between them
        after: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let suffix = if stash.is_some() { " · changes stashed" } else { "" };
        // as a merge or a switch: the files the built-in engine left as they are, said beside the result
        let said = |text: String| {
            let text = format!("{text}{suffix}");
            if result.notices.is_empty() { text } else { noted(&text, &result.notices) }
        };
        // and in a row without room for that: the conflicts, else the files left, else how many commits
        let short = |conflicts: usize, picked: usize| short_notice(conflicts, picked, &result.notices);
        if result.completed() {
            let created = &result.created;
            let text = if no_commit {
                "Staged the changes to commit".to_string()
            } else if created.is_empty() {
                "Cherry-pick finished; nothing new was committed".to_string()
            } else {
                format!("Cherry-picked {} to {target}", CherryPickRules::commits(created.len()))
            };
            let actions =
                if no_commit || created.is_empty() { Vec::new() } else { vec![self.show_action(created, cx)] };
            let picked = if no_commit { 0 } else { created.len() };
            self.show_shortened(said(text), actions, short(0, picked), cx);
            return;
        }
        match result.stop {
            Some(CherryPickStop::Conflicts) => {
                let count = result.conflicted_paths.len();
                let files = if count == 1 { "1 file has".to_string() } else { format!("{} files have", group(count)) };
                let notice = said(format!("Cherry-pick stopped: {files} conflicts"));
                self.show_shortened(notice, Vec::new(), short(count, 0), cx);
                // The conflicts and their tools are in Changes.
                self.workspace.update(cx, |workspace, cx| workspace.set_view(WorkspaceView::Changes, cx));
            }
            Some(CherryPickStop::Empty) => {
                self.show_notice(said(format!("Cherry-pick stopped: {target} already has this change")), Vec::new(), cx)
            }
            _ => {
                // the changes went to the stash first: whatever stopped the pick, they are there
                let text = match stash {
                    Some(stash) => format!(
                        "{}. Your changes are safe in the stash “{stash}”.\n\n{}",
                        after.unwrap_or("The cherry-pick stopped"),
                        result.message
                    ),
                    None => match after {
                        Some(after) => format!("{after}.\n\n{}", result.message),
                        None => result.message.clone(),
                    },
                };
                let error = OperationError::from_text(&text, Some("Cherry-pick"));
                self.operations.update(cx, |tracker, cx| tracker.report_error(error, cx));
            }
        }
    }

    // ------------------------------------------------------------------ continue, skip, abort

    pub fn step(&mut self, skip: bool, cx: &mut Context<Self>) -> Task<()> {
        if skip {
            return self.skip(cx);
        }
        let Some(session) = self.workspace.read(cx).session().cloned() else { return Task::ready(()) };
        let banner = self.banner.read(cx);
        let Some(seen) = banner.state().cloned().filter(|_| banner.is_visible()) else { return Task::ready(()) };
        self.go_on(session, seen, None, cx)
    }

    /// Skip asks only when work of the person's would go with the commit: what it is is read first.
    fn skip(&mut self, cx: &mut Context<Self>) -> Task<()> {
        let Some(session) = self.workspace.read(cx).session().cloned() else { return Task::ready(()) };
        let banner = self.banner.read(cx);
        // What was on the screen at the click: a cherry-pick that stands elsewhere now is left alone.
        let Some(seen) = banner.state().cloned().filter(|_| banner.is_visible()) else { return Task::ready(()) };
        let (git, location) = (session.git.clone(), session.location.clone());
        let read = OperationTracker::run(
            &self.operations,
            "Reading what would be lost…",
            OperationOptions::READ,
            None,
            cx,
            move |_| async move { lost_now(&git, &location) },
        );
        cx.spawn(async move |this, cx| {
            let Some(loaded) = read.await else { return };
            // Another cherry-pick than the one on the screen is not asked about: the step refuses it.
            let (seen, lost) = match loaded {
                Some((now, lost)) if same_pick(&now, &seen) => (now, lost),
                _ => (seen, LostWithPick::default()),
            };
            let shown = match lost_parts(&lost) {
                (Some((said, files)), also) => Some(this.update(cx, |this, cx| {
                    let dialog = cx.new(|_| {
                        let mut dialog =
                            ConfirmationDialog::new("Skip this commit?", said, Some(files), "Skip commit", true);
                        dialog.also = also;
                        dialog
                    });
                    this.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog, cx))
                })),
                (None, _) => None,
            };
            match shown {
                Some(Ok(shown)) => {
                    if !shown.await {
                        return;
                    }
                }
                Some(Err(_)) => return,
                None => {}
            }
            let run = this
                .update(cx, |this, cx| {
                    let current = this.current_checkout(&session, cx)?;
                    Some(this.go_on(current, seen, Some(lost), cx))
                })
                .ok()
                .flatten();
            if let Some(run) = run {
                run.await;
            }
        })
    }

    /// After a dialog: the session of the same checkout with nothing writing; says why not.
    fn current_checkout(&self, before: &WorkspaceSession, cx: &mut Context<Self>) -> Option<Rc<WorkspaceSession>> {
        let current = self.workspace.read(cx).session().cloned();
        let same = current
            .as_ref()
            .is_some_and(|current| PathKeys::same(Some(&current.checkout_path()), Some(&before.checkout_path())));
        let current = current.filter(|_| same && !self.operations.read(cx).is_writing());
        if current.is_none() {
            self.show_notice(CHECKOUT_CHANGED.to_string(), Vec::new(), cx);
        }
        current
    }

    /// Continue, or with `lost` (the files the question named, none if it was not asked) Skip.
    fn go_on(
        &mut self,
        session: Rc<WorkspaceSession>,
        seen: CherryPickState,
        lost: Option<LostWithPick>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        let skip = lost.is_some();
        let target = self.banner.read(cx).target();
        let no_commit = seen.no_commit;
        let text = if skip { "Skipping the commit…" } else { "Continuing the cherry-pick…" };
        let (git, location) = (session.git.clone(), session.location.clone());
        let clock = self.workspace.read(cx).clock().clone();
        let cancelled = if skip { "Skip" } else { "Continue" };
        let attempt = move |handle: OperationHandle| {
            let progress =
                GitOperationProgress::new(&*clock, handle.clone(), text.trim_end_matches('…'), true, false, None);
            let report = |value: Progress| progress.report(value);
            let step = match &lost {
                None => git.continue_cherry_pick_as_seen(&location, &seen, Some(&report), handle.cancel()).map(Some),
                Some(named) => match git.skip_cherry_pick_as_seen(&location, &seen, Some(&report), handle.cancel()) {
                    Err(_) if lost_more(&git, &location, &seen, named) => Ok(None),
                    result => result.map(Some),
                },
            };
            if step.is_err() {
                // said only after a Cancel, of the download or of a question
                handle.say_when_cancelled(&format!("{cancelled} cancelled. Nothing was changed."));
            }
            step
        };
        let run = self.run_write(&session, text.to_string(), Arc::new(attempt), cx);
        cx.spawn(async move |this, cx| {
            let result = run.await;
            let again = this
                .update(cx, |this, cx| {
                    this.workspace.update(cx, |workspace, cx| workspace.refresh(true, cx));
                    match result {
                        Some(Some(result)) => {
                            this.report(&result, &target, no_commit, None, None, cx);
                            if result.state.is_none() && result.conflicted_paths.is_empty() {
                                this.offer_stranded(&session, cx);
                            }
                        }
                        // More is staged than the question named: it is asked again, with the list as it is now.
                        Some(None) if skip => return Some(this.skip(cx)),
                        _ => {}
                    }
                    None
                })
                .ok()
                .flatten();
            if let Some(again) = again {
                again.await;
            }
        })
    }

    pub fn abort(&mut self, cx: &mut Context<Self>) -> Task<()> {
        let Some(session) = self.workspace.read(cx).session().cloned() else { return Task::ready(()) };
        let banner = self.banner.read(cx);
        if banner.state().is_none() || !banner.is_visible() {
            return Task::ready(());
        }
        let message = banner.abort_message();
        let confirm =
            cx.new(|_| ConfirmationDialog::new("Abort the cherry-pick?", message, None, "Abort cherry-pick", true));
        // What the question is about is read as it opens, not what the banner read earlier: the abort is of that or of
        // nothing. The action waits for it.
        let seen: Rc<RefCell<Option<Asked>>> = Rc::default();
        let (read, gone) = (seen.clone(), self.banner.clone());
        confirm.update(cx, |dialog, cx| {
            dialog.waiting = true;
            let (git, location) = (session.git.clone(), session.location.clone());
            let _handled = dialog.load_behind(
                "",
                move |_| async move {
                    let Some(state) = git.read_cherry_pick_for_show(&location)? else { return Ok(None) };
                    // A state that cannot be read may not let the files be listed: the question says so then.
                    let lost = match git.lost_with_pick(&location, &state) {
                        Ok(lost) => Some(lost),
                        Err(_) if state.unread.is_some() => None,
                        Err(error) => return Err(error),
                    };
                    Ok(Some((state, lost)))
                },
                move |dialog, loaded, cx| {
                    match loaded {
                        Some((state, lost)) => {
                            let message = gone.read(cx).abort_message_for(Some(&state));
                            let unread = lost.is_none();
                            let lost = lost.unwrap_or_default();
                            let (first, also) = lost_parts(&lost);
                            dialog.message = match first {
                                Some((said, files)) => {
                                    dialog.target = Some(files);
                                    format!("{message} {said}").into()
                                }
                                None if unread => format!("{message} {UNREAD_LOST}").into(),
                                None => message.into(),
                            };
                            dialog.also = also;
                            dialog.waiting = false;
                            *read.borrow_mut() = Some((state, lost));
                        }
                        None => dialog.message = "No cherry-pick is in progress any more.".into(),
                    }
                    cx.notify();
                },
                |dialog, error, cx| {
                    dialog.message = OperationError::from_error(&error, None).summary.into();
                    cx.notify();
                },
                cx,
            );
        });
        let shown = self.dialogs.update(cx, |dialogs, cx| dialogs.show(confirm, cx));
        cx.spawn(async move |this, cx| {
            if !shown.await {
                return;
            }
            let Some((seen, named)) = seen.borrow_mut().take() else { return };
            let run = this
                .update(cx, |this, cx| {
                    let current = this.current_checkout(&session, cx)?;
                    let notice =
                        format!("Cherry-pick aborted · {} is back where it was", this.banner.read(cx).target());
                    let (git, location) = (current.git.clone(), current.location.clone());
                    let clock = this.workspace.read(cx).clock().clone();
                    let text = "Aborting the cherry-pick…";
                    // (large files that have to come from the server first show how far they are, with Cancel)
                    let attempt = move |handle: OperationHandle| {
                        let subject = text.trim_end_matches('…');
                        let progress = GitOperationProgress::new(&*clock, handle.clone(), subject, true, false, None);
                        let report = |value: Progress| progress.report(value);
                        match git.abort_cherry_pick_as_seen(&location, &seen, Some(&report), handle.cancel()) {
                            Err(_) if !handle.cancel().is_cancelled() && lost_more(&git, &location, &seen, &named) => {
                                Ok(None)
                            }
                            result => {
                                if result.is_err() {
                                    handle.say_when_cancelled("Abort cancelled. Nothing was changed.");
                                }
                                result.map(|notes| Some((notes, notice)))
                            }
                        }
                    };
                    let run = OperationTracker::run(
                        &this.operations,
                        text,
                        OperationOptions::UNCANCELLABLE_WRITE,
                        None,
                        cx,
                        move |handle| async move { attempt(handle) },
                    );
                    Some((current, run))
                })
                .ok()
                .flatten();
            if let Some((current, run)) = run {
                let done = run.await;
                let again = this
                    .update(cx, |this, cx| {
                        this.workspace.update(cx, |workspace, cx| workspace.refresh(true, cx));
                        match done {
                            Some(Some((notes, notice))) => {
                                let text = if notes.is_empty() { notice } else { noted("Cherry-pick aborted", &notes) };
                                this.show_notice(text, Vec::new(), cx);
                                this.offer_stranded(&current, cx);
                            }
                            Some(None) => return Some(this.abort(cx)),
                            None => {}
                        }
                        None
                    })
                    .ok()
                    .flatten();
                if let Some(again) = again {
                    again.await;
                }
            }
        })
    }

    // ------------------------------------------------------------------ conflict tools

    pub fn take_side(&mut self, side: ConflictSide, cx: &mut Context<Self>) -> Task<()> {
        let Some(session) = self.workspace.read(cx).session().cloned() else { return Task::ready(()) };
        let Some(item) = self.changes.read(cx).selected().cloned().filter(|item| item.is_conflict()) else {
            return Task::ready(());
        };
        let banner = self.banner.read(cx);
        let label = if side == ConflictSide::Ours { banner.use_ours_text() } else { banner.use_theirs_text() };
        // The next conflict is selected next; with none left, the resolved file in Staged.
        let path = item.path.clone();
        // (nothing changed when the take failed or was cancelled: the file stays selected)
        let failed = Arc::new(AtomicBool::new(false));
        let (kept, taken) = (failed.clone(), path.clone());
        let select: AfterWrite = Box::new(move |unstaged, staged| {
            if kept.load(Ordering::SeqCst) {
                return ChangeSelection::single(unstaged.iter().find(|file| file.path == taken));
            }
            ChangeSelection::single(
                unstaged
                    .iter()
                    .find(|file| file.is_conflict() && file.path != path)
                    .or_else(|| staged.iter().find(|file| file.path == path))
                    .or_else(|| unstaged.first())
                    .or_else(|| staged.first()),
            )
        });
        self.changes.update(cx, |changes, _| changes.expect_after_write(select));
        let (git, location, path) = (session.git.clone(), session.location.clone(), item.path.clone());
        let resolved = format!("Resolved {}", item.name);
        let subject = format!("{label} for {}", item.name);
        let clock = self.workspace.read(cx).clock().clone();
        let text = format!("{subject}…");
        let attempt = move |handle: OperationHandle| {
            let progress = GitOperationProgress::new(&*clock, handle.clone(), &subject, false, false, None);
            let report = |value: Progress| progress.report(value);
            let result = git.take_conflict_side_with_progress(&location, &path, side, Some(&report), handle.cancel());
            if result.is_err() {
                failed.store(true, Ordering::SeqCst);
                handle.say_when_cancelled("Cancelled. Nothing was changed.");
            }
            result
        };
        let success = Some(SharedString::from(resolved.clone()));
        let run = OperationTracker::run(
            &self.operations,
            text,
            OperationOptions::UNCANCELLABLE_WRITE,
            success,
            cx,
            move |handle| async move { attempt(handle) },
        );
        cx.spawn(async move |this, cx| {
            let notes = run.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                this.workspace.update(cx, |workspace, cx| workspace.refresh(true, cx));
                if !notes.is_empty() {
                    this.show_notice(noted(&resolved, &notes), Vec::new(), cx);
                }
            })
            .ok();
        })
    }

    // ------------------------------------------------------------------ attaching

    fn attach(&self, cx: &mut Context<Self>) {
        let actions: WeakEntity<Self> = cx.weak_entity();
        let (history, banner, changes, workspace) =
            (self.history.clone(), self.banner.clone(), self.changes.clone(), self.workspace.clone());
        let commands = self.commands.clone();
        let task = |actions: &WeakEntity<Self>, run: fn(&mut Self, &mut Context<Self>) -> Task<()>| {
            let actions = actions.clone();
            CommandHandler::new(move |_, cx| {
                actions.update(cx, |this, cx| run(this, cx).detach()).ok();
            })
        };
        let mut handlers: Vec<(&str, CommandHandler)> = Vec::new();

        {
            // (the page "Compare branches" covers the commits it would act on)
            let compare = workspace.read(cx).compare().clone();
            let (when, reason) = ((history.clone(), compare.clone()), (history.clone(), compare));
            handlers.push((
                ids::START,
                task(&actions, Self::start)
                    .when(move |cx| when.0.read(cx).cherry_pick().allowed && !when.1.read(cx).is_open())
                    .disabled_reason(move |cx| {
                        Some(match reason.1.read(cx).is_open() {
                            true => "Leave “Compare branches” first".to_string(),
                            false => reason.0.read(cx).cherry_pick().reason.clone(),
                        })
                    }),
            ));
        }
        {
            let (when, reason) = (banner.clone(), banner.clone());
            handlers.push((
                ids::CONTINUE,
                CommandHandler::new({
                    let actions = actions.clone();
                    move |_, cx| {
                        actions.update(cx, |this, cx| this.step(false, cx).detach()).ok();
                    }
                })
                .when(move |cx| when.read(cx).can_continue())
                .disabled_reason(move |cx| Some(reason.read(cx).continue_reason())),
            ));
        }
        {
            let (when, reason) = (banner.clone(), banner.clone());
            handlers.push((
                ids::SKIP,
                CommandHandler::new({
                    let actions = actions.clone();
                    move |_, cx| {
                        actions.update(cx, |this, cx| this.step(true, cx).detach()).ok();
                    }
                })
                .when(move |cx| when.read(cx).end_blocked(WriteKind::SkipCherryPick).is_none())
                .disabled_reason(move |cx| reason.read(cx).end_blocked(WriteKind::SkipCherryPick)),
            ));
        }
        {
            let (when, reason) = (banner.clone(), banner.clone());
            handlers.push((
                ids::ABORT,
                task(&actions, Self::abort)
                    .when(move |cx| when.read(cx).end_blocked(WriteKind::AbortCherryPick).is_none())
                    .disabled_reason(move |cx| reason.read(cx).end_blocked(WriteKind::AbortCherryPick)),
            ));
        }

        // Conflict tools: they act on the one selected conflicted file; during a cherry-pick they name the two sides.
        let conflict_blocked = {
            let (workspace, changes) = (workspace.clone(), changes.clone());
            Rc::new(move |write: WriteKind, cx: &App| {
                let workspace = workspace.read(cx);
                if workspace.has_session() && changes.read(cx).selected_is_conflict() {
                    workspace.write_blocked(write)
                } else {
                    Some("Select a file with a conflict".to_string())
                }
            })
        };
        for (id, side) in [(ids::USE_OURS, ConflictSide::Ours), (ids::USE_THEIRS, ConflictSide::Theirs)] {
            let (when, reason) = (conflict_blocked.clone(), conflict_blocked.clone());
            handlers.push((
                id,
                CommandHandler::new({
                    let actions = actions.clone();
                    move |_, cx| {
                        actions.update(cx, |this, cx| this.take_side(side, cx).detach()).ok();
                    }
                })
                .when(move |cx| when(WriteKind::TakeConflictSide, cx).is_none())
                .disabled_reason(move |cx| reason(WriteKind::TakeConflictSide, cx)),
            ));
        }
        {
            let (when, reason) = (conflict_blocked.clone(), conflict_blocked.clone());
            let registry = commands.clone();
            handlers.push((
                ids::MARK_RESOLVED,
                CommandHandler::new(move |window, cx| {
                    CommandRegistry::execute(&registry, changes_commands::STAGE_FILE, window, cx);
                })
                .when(move |cx| when(WriteKind::Stage, cx).is_none())
                .disabled_reason(move |cx| reason(WriteKind::Stage, cx)),
            ));
        }
        self.commands.update(cx, |commands, cx| {
            for (id, handler) in handlers {
                commands.set_handler(id, handler, cx);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_overwritten_files_are_git_s_tab_indented_lines() {
        let message = "error: Your local changes to the following files would be overwritten by merge:\n\tsrc/a.txt\n\tsrc/b.txt\n\tsrc/a.txt\nPlease commit your changes or stash them before you merge.\nAborting";
        assert_eq!(CherryPickActions::overwritten_files(message), vec!["src/a.txt", "src/b.txt"]);
        assert!(CherryPickActions::overwritten_files("fatal: no").is_empty());
        assert_eq!(CherryPickActions::overwritten_files("x\r\n\t one \r\n   not indented"), vec!["one"]);
    }

    #[test]
    fn git_s_refusal_is_recognised_in_any_case() {
        assert!(CherryPickActions::would_be_overwritten(
            "error: Your local changes would be overwritten by cherry-pick."
        ));
        assert!(CherryPickActions::would_be_overwritten(
            "The following untracked working tree files would be OVERWRITTEN by merge"
        ));
        assert!(!CherryPickActions::would_be_overwritten("error: could not apply 1a2b3c4"));
    }

    #[test]
    fn the_stash_message_names_the_commits_and_their_source() {
        let plan = CherryPickPlan {
            oldest_first: Vec::new(),
            already_there: Vec::new(),
            source: "feature/x".into(),
            target: "main".into(),
            expected_head: "0".repeat(40),
        };
        assert_eq!(CherryPickActions::stash_message(&plan), "Before cherry-picking 0 commits from feature/x");
    }
}
