//! Port of the read side of `Shell/TitleBarViewModel.cs`: the repository, worktree and branch chips' texts and
//! tooltips, and the worktree and branch rows of their selectors.
//!
//! Deviations: the selectors' rows are read after every open and refresh (as the proof of concept did), not when a
//! flyout opens, so a flyout draws its rows in its first frame; C#'s `SelectorViewModel`s, the sync button and card
//! (`SyncViewModel`, `SyncCardViewModel`), the remotes, the repository registry rows and `HeaderActions` are later
//! ports (header actions plug in through the repository commands' handlers).

use std::rc::Rc;
use std::sync::Arc;

use gpui::{AppContext as _, Context, Entity, SharedString, Task};
use sgd_core::{BranchReference, Worktree};

use crate::commands::{CommandRegistry, repository_commands};
use crate::settings::PathKeys;
use crate::workflow::{WorkspaceController, WorkspaceEvent, WorkspaceSession};

/// The texts the chips show (compared to decide whether to notify).
#[derive(Debug, Clone, PartialEq, Default)]
struct Texts {
    repository: SharedString,
    repository_tooltip: SharedString,
    worktree: SharedString,
    worktree_tooltip: SharedString,
    branch: SharedString,
    branch_tooltip: SharedString,
    show_branch: bool,
}

/// C#: `TitleBarViewModel` (read side).
pub struct TitleBarViewModel {
    workspace: Entity<WorkspaceController>,
    commands: Entity<CommandRegistry>,
    texts: Texts,
    worktrees: Arc<Vec<Worktree>>,
    branches: Arc<Vec<BranchReference>>,
    reading: bool,
    read_task: Option<Task<()>>,
    _subscriptions: Vec<gpui::Subscription>,
}

impl TitleBarViewModel {
    pub fn new(
        workspace: Entity<WorkspaceController>,
        commands: Entity<CommandRegistry>,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = vec![
            cx.observe(&workspace, |this, _, cx| this.update(cx)),
            cx.subscribe(&workspace, |this, workspace, event: &WorkspaceEvent, cx| match event {
                WorkspaceEvent::Opened => {
                    this.clear_lists(cx);
                    if let Some(session) = workspace.read(cx).session().cloned() {
                        this.read_lists(session, cx);
                    }
                }
                WorkspaceEvent::Refreshed { .. } => {
                    if let Some(session) = workspace.read(cx).session().cloned() {
                        this.read_lists(session, cx);
                    }
                }
                _ => {}
            }),
        ];
        let mut this = TitleBarViewModel {
            workspace,
            commands,
            texts: Texts::default(),
            worktrees: Arc::default(),
            branches: Arc::default(),
            reading: false,
            read_task: None,
            _subscriptions: subscriptions,
        };
        this.texts = this.compute(cx);
        this
    }

    pub fn repository_text(&self) -> &SharedString {
        &self.texts.repository
    }

    pub fn repository_tooltip(&self) -> &SharedString {
        &self.texts.repository_tooltip
    }

    pub fn worktree_text(&self) -> &SharedString {
        &self.texts.worktree
    }

    pub fn worktree_tooltip(&self) -> &SharedString {
        &self.texts.worktree_tooltip
    }

    pub fn branch_text(&self) -> &SharedString {
        &self.texts.branch
    }

    pub fn branch_tooltip(&self) -> &SharedString {
        &self.texts.branch_tooltip
    }

    /// The branch chip is shown for a checkout with a working tree (not for a bare repository).
    pub fn show_branch(&self) -> bool {
        self.texts.show_branch
    }

    /// The repository's worktrees (the worktree selector's rows).
    pub fn worktrees(&self) -> &Arc<Vec<Worktree>> {
        &self.worktrees
    }

    /// The repository's local branches (the branch selector's rows).
    pub fn branches(&self) -> &Arc<Vec<BranchReference>> {
        &self.branches
    }

    /// The rows are being read.
    pub fn is_reading(&self) -> bool {
        self.reading
    }

    fn update(&mut self, cx: &mut Context<Self>) {
        let texts = self.compute(cx);
        if texts != self.texts {
            self.texts = texts;
            cx.notify();
        }
    }

    fn compute(&self, cx: &gpui::App) -> Texts {
        let commands = self.commands.read(cx);
        let gesture =
            |id: &str| commands.get(id).and_then(|command| command.gesture_text().cloned()).unwrap_or_default();
        let Some(session) = self.workspace.read(cx).session() else {
            return Texts {
                repository: "Open a repository".into(),
                repository_tooltip: format!(
                    "Choose a repository ({})",
                    gesture(repository_commands::SHOW_REPOSITORIES)
                )
                .into(),
                ..Texts::default()
            };
        };
        let state = if session.location.is_bare {
            "bare repository"
        } else if PathKeys::same(Some(&session.checkout_path()), Some(&session.main_path)) {
            "main worktree"
        } else {
            "linked worktree"
        };
        let branches = gesture(repository_commands::SHOW_BRANCHES);
        let branch_tooltip = match (&session.status.operation, &session.status.upstream) {
            (Some(operation), _) => format!("{operation}. Continue in a terminal.\n{}", session.branch_name),
            (None, Some(upstream)) => {
                format!("Choose or manage a branch ({branches})\n{} → {upstream}", session.branch_name)
            }
            (None, None) => format!("Choose or manage a branch ({branches})\n{}", session.branch_name),
        };
        Texts {
            repository: session.repository_name.clone().into(),
            repository_tooltip: format!("{}\n{}", session.repository_name, session.main_path).into(),
            worktree: session.worktree_name.clone().into(),
            worktree_tooltip: format!(
                "Choose or manage a worktree ({})\n{}\n{state}",
                gesture(repository_commands::SHOW_WORKTREES),
                session.checkout_path()
            )
            .into(),
            branch: session.branch_name.clone().into(),
            branch_tooltip: branch_tooltip.into(),
            show_branch: !session.location.is_bare,
        }
    }

    fn clear_lists(&mut self, cx: &mut Context<Self>) {
        if !self.worktrees.is_empty() || !self.branches.is_empty() {
            self.worktrees = Arc::default();
            self.branches = Arc::default();
            cx.notify();
        }
    }

    /// Reads the worktrees and the branches of `session` in the background (latest wins).
    fn read_lists(&mut self, session: Rc<WorkspaceSession>, cx: &mut Context<Self>) {
        let (git, location) = (session.git.clone(), session.location.clone());
        let worktrees = cx.background_spawn({
            let (git, location) = (git.clone(), location.clone());
            async move { git.worktrees(&location) }
        });
        let branches = cx.background_spawn(async move { git.branches(&location) });
        self.reading = true;
        self.read_task = Some(cx.spawn(async move |this, cx| {
            let worktrees = worktrees.await;
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| match worktrees {
                Ok(list) if *this.worktrees != list => {
                    this.worktrees = Arc::new(list);
                    cx.notify();
                }
                Ok(_) => {}
                Err(error) => log::warn!("reading the worktrees failed: {error:#}"),
            })
            .ok();
            let branches = branches.await;
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                this.reading = false;
                match branches {
                    Ok(list) if *this.branches != list => {
                        this.branches = Arc::new(list);
                        cx.notify();
                    }
                    Ok(_) => {}
                    Err(error) => log::warn!("reading the branches failed: {error:#}"),
                }
            })
            .ok();
        }));
    }
}
