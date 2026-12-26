//! Port of `Settings/SpeedUpFeature.cs`: "Speed up Git", Git's file monitor and untracked-files cache in a
//! repository's own configuration (Core's `Git::apply_speed_up`). Turned on when a repository is added to the list
//! (Add existing and Initialize silently, with Undo in the notice; Clone through its checkbox), from Repository
//! settings, and once for the repositories already in the list. Every change is a tracked operation that is not
//! exclusive: Core serializes it with the repository's other writes, and a write that waits behind it for 300 ms says
//! so in the status row. UI thread.
//!
//! Deviations: the feature is an entity (its notice buttons and tasks call back into it). The waiting watch counts
//! its 100 ms ticks instead of reading a clock, so a test moves it with the executor's clock. `Git` calls the
//! speed-up makes go through `SpeedUpGit` (tests replace it); the read the Repository settings checkbox shows is
//! `SpeedUpRead` in the settings host.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{App, AppContext as _, AsyncApp, Context, Entity, SharedString, Task};
use sgd_core::{Cancel, Git, GitSpeedUpResult, RepositoryLocation};

use super::{PathKeys, RecentRepository, SettingsStore};
use crate::operations::{NoticeAction, OperationError, OperationId, OperationOptions, OperationTracker};
use crate::platform::OsFamily;
use crate::workflow::{WorkspaceController, WorkspaceSession};

/// The Git calls the speed-up makes (tests replace them). C#: `ISpeedUpGit`.
pub trait SpeedUpGit: Send + Sync {
    fn apply(&self, git: &Git, location: &RepositoryLocation) -> anyhow::Result<GitSpeedUpResult>;
    fn remove(&self, git: &Git, location: &RepositoryLocation) -> anyhow::Result<()>;
    fn writes_waiting_behind(&self, git: &Git, location: &RepositoryLocation) -> usize;
}

/// Core's calls. C#: `CoreSpeedUpGit`.
pub struct CoreSpeedUpGit;

impl SpeedUpGit for CoreSpeedUpGit {
    fn apply(&self, git: &Git, location: &RepositoryLocation) -> anyhow::Result<GitSpeedUpResult> {
        git.apply_speed_up(location, &Cancel::new())
    }

    fn remove(&self, git: &Git, location: &RepositoryLocation) -> anyhow::Result<()> {
        git.remove_speed_up(location, &Cancel::new())
    }

    fn writes_waiting_behind(&self, git: &Git, location: &RepositoryLocation) -> usize {
        git.writes_waiting_behind(location, sgd_core::SPEED_UP_WRITE)
    }
}

/// C#: `SpeedUpFeature`.
pub struct SpeedUpFeature {
    workspace: Entity<WorkspaceController>,
    settings: Entity<SettingsStore>,
    operations: Entity<OperationTracker>,
    os: OsFamily,
    git: Arc<dyn SpeedUpGit>,
    /// The one-time offer's wait for the startup open (kept so it stops with the feature).
    offer: Task<()>,
}

impl SpeedUpFeature {
    /// The Clone dialog's checkbox.
    pub const CHECK_LABEL: &'static str = "Speed up Git for this repository";

    /// The Repository settings checkbox. What it turns on is said once, by the hint under it.
    pub const SETTING_LABEL: &'static str = "Speed up Git";

    /// How long a write waits behind a speed-up before the status row names it.
    pub const WAITING_NOTICE: Duration = Duration::from_millis(300);

    const WAITING_TICK: Duration = Duration::from_millis(100);

    pub fn new(
        workspace: Entity<WorkspaceController>,
        settings: Entity<SettingsStore>,
        operations: Entity<OperationTracker>,
        os: OsFamily,
    ) -> Self {
        Self { workspace, settings, operations, os, git: Arc::new(CoreSpeedUpGit), offer: Task::ready(()) }
    }

    /// Tests replace the Git calls.
    pub fn use_git_calls(&mut self, git: Arc<dyn SpeedUpGit>) {
        self.git = git;
    }

    pub fn os(&self) -> OsFamily {
        self.os
    }

    /// The hint under the checkbox: Linux has no file monitor daemon.
    pub fn hint(os: OsFamily) -> &'static str {
        super::speed_up_hint(os)
    }

    /// The checkbox's default: the last answer given when adding a repository (yes until one is given).
    pub fn default_choice(&self, cx: &App) -> bool {
        self.settings.read(cx).current().speed_up_git.unwrap_or(true)
    }

    /// Remembers an answer given when adding a repository (the Clone checkbox, Undo after a silent add).
    pub fn remember_choice(&self, speed_up: bool, cx: &mut App) {
        if self.settings.read(cx).current().speed_up_git != Some(speed_up) {
            self.settings
                .update(cx, |store, cx| store.update_in(cx, |settings| settings.speed_up_git = Some(speed_up)));
        }
    }

    // ------------------------------------------------------------------ one repository

    /// A repository new to the list has opened. `silent` (Add existing, Initialize): applies when the remembered
    /// answer is yes and offers Undo; otherwise (Clone) the user ticked the checkbox. A bare repository has no
    /// working files and is left alone.
    pub fn after_added(&mut self, session: &WorkspaceSession, silent: bool, cx: &mut Context<Self>) -> Task<bool> {
        // The built-in engine cannot turn Git's speed-ups on (a Git program does): nothing is tried, so an add never
        // fails for it.
        if session.git.is_native() || session.location.is_bare || silent && !self.default_choice(cx) {
            return Task::ready(false);
        }
        self.turn_on(session.git.clone(), session.location.clone(), session.repository_name.clone(), silent, cx)
    }

    /// Turns the speed-ups on (Repository settings, or after an add with `offer_undo`).
    pub fn turn_on(
        &mut self,
        git: Git,
        location: RepositoryLocation,
        caption: String,
        offer_undo: bool,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        let Some(handle) = self
            .operations
            .update(cx, |tracker, cx| tracker.start(format!("Speeding up Git for {caption}…"), Self::tracked(), cx))
            .ok()
        else {
            return Task::ready(false);
        };
        let id = handle.id();
        let watch = WaitingWatch::start(&self.operations, &self.git, &git, &location, &caption, cx);
        let calls = self.git.clone();
        let job = cx.background_spawn({
            let (git, location) = (git.clone(), location.clone());
            crate::threading::guarded(async move { calls.apply(&git, &location) })
        });
        let operations = self.operations.clone();
        cx.spawn(async move |this, cx| {
            let result = job.await;
            cx.update(|cx| {
                watch.end(cx);
            });
            match result {
                Ok(result) if !result.file_monitor && !result.untracked_cache => {
                    operations.update(cx, |tracker, cx| {
                        tracker.complete(
                            id,
                            Some(format!("Git speed-ups are not available for {caption}").into()),
                            Vec::new(),
                            cx,
                        )
                    });
                    true
                }
                Ok(_) => {
                    let actions = if offer_undo {
                        let undo = this.clone();
                        let tooltip = format!("Turn Git's speed-ups off again for {caption}");
                        let caption = caption.clone();
                        vec![
                            NoticeAction::new("Undo", move |_, cx| {
                                let (git, location, caption) = (git.clone(), location.clone(), caption.clone());
                                let undo = undo.clone();
                                // The tracker is leased while it runs a notice button: the work starts after it.
                                cx.defer(move |cx| {
                                    undo.update(cx, |feature, cx| feature.undo(git, location, caption, cx)).ok();
                                });
                            })
                            .with_tooltip(tooltip),
                        ]
                    } else {
                        Vec::new()
                    };
                    operations.update(cx, |tracker, cx| {
                        tracker.complete(id, Some(format!("Git speed-ups turned on for {caption}").into()), actions, cx)
                    });
                    true
                }
                Err(error) => {
                    operations.update(cx, |tracker, cx| tracker.fail_with(id, &error, cx));
                    false
                }
            }
        })
    }

    /// Turns the speed-ups off: the keys go from the repository's configuration and its daemons stop.
    pub fn turn_off(
        &mut self,
        git: Git,
        location: RepositoryLocation,
        caption: String,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        let Some(handle) = self
            .operations
            .update(cx, |tracker, cx| {
                tracker.start(format!("Turning off Git speed-ups for {caption}…"), Self::tracked(), cx)
            })
            .ok()
        else {
            return Task::ready(false);
        };
        let id = handle.id();
        let watch = WaitingWatch::start(&self.operations, &self.git, &git, &location, &caption, cx);
        let calls = self.git.clone();
        let job = cx.background_spawn(crate::threading::guarded(async move { calls.remove(&git, &location) }));
        let operations = self.operations.clone();
        cx.spawn(async move |_, cx| {
            let result = job.await;
            cx.update(|cx| watch.end(cx));
            match result {
                Ok(()) => {
                    operations.update(cx, |tracker, cx| {
                        tracker.complete(
                            id,
                            Some(format!("Git speed-ups turned off for {caption}").into()),
                            Vec::new(),
                            cx,
                        )
                    });
                    true
                }
                Err(error) => {
                    operations.update(cx, |tracker, cx| tracker.fail_with(id, &error, cx));
                    false
                }
            }
        })
    }

    /// Undo after a silent add: off again, and the next add asks with the box unticked.
    fn undo(&mut self, git: Git, location: RepositoryLocation, caption: String, cx: &mut Context<Self>) {
        self.remember_choice(false, cx);
        self.turn_off(git, location, caption, cx).detach();
    }

    /// A user-visible operation that is not exclusive: commands stay enabled; Core serializes the writes.
    fn tracked() -> OperationOptions {
        OperationOptions { can_cancel: false, beside: None, exclusive: false, background: false }
    }

    // ------------------------------------------------------------------ the repositories already in the list

    /// The first start of this version, with a command Git only (never under the built-in engine): when the list (as loaded) has repositories whose folders exist, asks once in
    /// the status row, after the startup open, "Speed up Git for N repositories in your list?" with Speed up and Not
    /// now. It never asks again, whatever the answer; an empty list is never asked about.
    pub fn offer_once(&mut self, listed: Vec<RecentRepository>, cx: &mut Context<Self>) {
        // Speed up Git turns on Git's own file monitor and cache, which the built-in engine cannot do: the offer could
        // only fail, so it is not made and the one-time flag stays unused for the day a Git program is used again.
        if self.workspace.read(cx).git().is_native() {
            return;
        }
        if self.settings.read(cx).current().speed_up_git_offered {
            return;
        }
        let existing = cx.background_spawn(crate::threading::caught(async move {
            listed
                .into_iter()
                .filter(|entry| {
                    std::path::Path::new(&entry.checkout_path).is_dir()
                        || std::path::Path::new(&entry.main_path).is_dir()
                })
                .collect::<Vec<_>>()
        }));
        let (workspace, settings, operations, os) =
            (self.workspace.clone(), self.settings.clone(), self.operations.clone(), self.os);
        self.offer = cx.spawn(async move |this, cx| {
            // A look at the folders that panicked is not "no repository": nothing is offered, the one-time flag stays
            // unused for the next start, and the error shows.
            let existing = match existing.await {
                Ok(existing) => existing,
                Err(error) => {
                    operations.update(cx, |tracker, cx| {
                        tracker.report_error(error.operation_error(Some("Speed up Git")), cx)
                    });
                    return;
                }
            };
            if !existing.is_empty() {
                not_opening(&workspace, cx).await;
            }
            if settings.read_with(cx, |store, _| store.current().speed_up_git_offered) {
                return;
            }
            settings.update(cx, |store, cx| store.update_in(cx, |settings| settings.speed_up_git_offered = true));
            if existing.is_empty() {
                return;
            }
            let all = this.clone();
            let entries = existing.clone();
            let tooltip = if os == OsFamily::Linux {
                "Turn on Git's untracked-files cache in each repository"
            } else {
                "Turn on Git's file monitor and untracked-files cache in each repository"
            };
            let actions = vec![
                NoticeAction::new("Speed up", move |_, cx| {
                    let (entries, all) = (entries.clone(), all.clone());
                    // The tracker is leased while it runs a notice button: the work starts after it.
                    cx.defer(move |cx| {
                        all.update(cx, |feature, cx| feature.speed_up_all(entries, cx)).ok();
                    });
                })
                .with_tooltip(tooltip),
                NoticeAction::new("Not now", |_, _| {})
                    .with_tooltip("Keep Git as it is. Repository settings can turn it on later."),
            ];
            let text = format!("Speed up Git for {} in your list?", count(existing.len()));
            operations.update(cx, |tracker, cx| tracker.show_notice(Some(text.into()), actions, cx));
        });
    }

    /// Speeds up Git for each listed repository, one at a time, with progress in the status row; missing folders and
    /// bare repositories are skipped. Cancel stops before the next repository. Failures are collected into one error.
    pub fn speed_up_all(&mut self, entries: Vec<RecentRepository>, cx: &mut Context<Self>) {
        let total = entries.len();
        let started = self.operations.update(cx, |tracker, cx| {
            tracker.start(format!("Speeding up Git for {}…", count(total)), OperationOptions::default(), cx)
        });
        let Ok(handle) = started else { return };
        let id = handle.id();
        let shared = self.workspace.read(cx).git();
        let (workspace, operations, calls) = (self.workspace.clone(), self.operations.clone(), self.git.clone());
        cx.spawn(async move |_, cx| {
            let (mut done, mut missing, mut bare) = (0usize, 0usize, 0usize);
            let mut failures: Vec<(String, String)> = Vec::new();
            for (index, entry) in entries.iter().enumerate() {
                if handle.is_cancelled() {
                    break;
                }
                handle.report(
                    Some(&format!("Speeding up Git · {} of {total} · {}…", index + 1, entry.caption())),
                    Some(index as f64 / total as f64),
                );
                let probe = entry.clone();
                let path = cx
                    .background_spawn(crate::threading::caught(async move {
                        if std::path::Path::new(&probe.checkout_path).is_dir() {
                            Some(probe.checkout_path)
                        } else if std::path::Path::new(&probe.main_path).is_dir() {
                            Some(probe.main_path)
                        } else {
                            None
                        }
                    }))
                    .await;
                let path = match path {
                    Ok(path) => path,
                    // A look at the folders that panicked is not "folder missing": the repository is a failure.
                    Err(error) => {
                        failures.push((entry.caption(), error.to_string()));
                        continue;
                    }
                };
                let Some(path) = path else {
                    missing += 1;
                    continue;
                };
                // The open repository's own Git instance, so its writes and this one share the write lock.
                let open = workspace.read_with(cx, |workspace, _| {
                    workspace
                        .session()
                        .filter(|session| {
                            PathKeys::same(
                                Some(&session.location.common_directory.to_string_lossy()),
                                Some(&entry.common_directory),
                            )
                        })
                        .map(|session| (session.git.clone(), session.location.clone()))
                });
                let (git, location) = match open {
                    Some(open) => open,
                    None => {
                        let git = shared.clone();
                        let opened = cx
                            .background_spawn(crate::threading::guarded_read(async move {
                                git.open(std::path::Path::new(&path))
                            }))
                            .await;
                        match opened {
                            Ok(location) => (shared.clone(), location),
                            Err(error) => {
                                failures.push((entry.caption(), error.to_string()));
                                continue;
                            }
                        }
                    }
                };
                if location.is_bare {
                    bare += 1;
                    continue;
                }
                let watch =
                    cx.update(|cx| WaitingWatch::start(&operations, &calls, &git, &location, &entry.caption(), cx));
                let apply = calls.clone();
                let result =
                    cx.background_spawn(crate::threading::guarded(async move { apply.apply(&git, &location) })).await;
                cx.update(|cx| watch.end(cx));
                match result {
                    Ok(_) => done += 1,
                    Err(error) => failures.push((entry.caption(), error.to_string())),
                }
            }
            if !failures.is_empty() {
                let details = failures
                    .iter()
                    .map(|(caption, error)| format!("{caption}: {}", error.trim()))
                    .collect::<Vec<_>>()
                    .join("\n\n");
                let error = OperationError {
                    summary: format!("Git speed-ups could not be turned on for {} of {}", failures.len(), count(total)),
                    details,
                    operation: Some("Speed up Git".into()),
                };
                operations.update(cx, |tracker, cx| tracker.fail(id, error, cx));
                return;
            }
            if handle.is_cancelled() {
                operations.update(cx, |tracker, cx| tracker.cancelled(id, cx));
                return;
            }
            let mut notice = format!("Git speed-ups turned on for {}", count(done));
            if missing > 0 {
                notice += &if missing == 1 {
                    " · 1 folder missing".to_string()
                } else {
                    format!(" · {missing} folders missing")
                };
            }
            if bare > 0 {
                notice += &if bare == 1 {
                    " · 1 bare repository skipped".to_string()
                } else {
                    format!(" · {bare} bare repositories skipped")
                };
            }
            operations.update(cx, |tracker, cx| tracker.complete(id, Some(notice.into()), Vec::new(), cx));
        })
        .detach();
    }
}

fn count(repositories: usize) -> String {
    if repositories == 1 { "1 repository".to_string() } else { format!("{repositories} repositories") }
}

/// Resolves once the workspace is not opening a checkout (at once when it is not).
async fn not_opening(workspace: &Entity<WorkspaceController>, cx: &mut AsyncApp) {
    if !workspace.read_with(cx, |workspace, _| workspace.is_opening()) {
        return;
    }
    let (sender, receiver) = futures::channel::oneshot::channel::<()>();
    let sender = Rc::new(RefCell::new(Some(sender)));
    let subscription = cx.update(|cx| {
        let sender = sender.clone();
        cx.observe(workspace, move |workspace, cx| {
            if !workspace.read(cx).is_opening()
                && let Some(sender) = sender.borrow_mut().take()
            {
                let _ = sender.send(());
            }
        })
    });
    // The workspace may have finished between the read and the observer.
    if workspace.read_with(cx, |workspace, _| workspace.is_opening()) {
        let _ = receiver.await;
    }
    drop(subscription);
}

/// Started around every speed-up (`SpeedUpFeature`); public for the tests. While a speed-up runs: a write (commit, stage…) that has waited behind it for `WAITING_NOTICE` shows "Waiting for
/// Git speed-ups on orchard…" in the status row instead of a silent stall, and gets its own text back when the
/// speed-up ends.
pub struct WaitingWatch {
    _task: Task<()>,
    relabeled: Rc<RefCell<Vec<(OperationId, SharedString)>>>,
    operations: Entity<OperationTracker>,
    text: SharedString,
}

impl WaitingWatch {
    pub fn start(
        operations: &Entity<OperationTracker>,
        calls: &Arc<dyn SpeedUpGit>,
        git: &Git,
        location: &RepositoryLocation,
        caption: &str,
        cx: &mut App,
    ) -> Self {
        let text: SharedString = format!("Waiting for Git speed-ups on {caption}…").into();
        let relabeled: Rc<RefCell<Vec<(OperationId, SharedString)>>> = Rc::default();
        let task = cx.spawn({
            let (operations, calls, git, location) = (operations.clone(), calls.clone(), git.clone(), location.clone());
            let (relabeled, text) = (relabeled.clone(), text.clone());
            async move |cx| {
                let mut ticks: Option<u32> = None;
                loop {
                    cx.background_executor().timer(SpeedUpFeature::WAITING_TICK).await;
                    if calls.writes_waiting_behind(&git, &location) == 0 {
                        ticks = None;
                        continue;
                    }
                    let waited = ticks.map_or(0, |ticks| ticks + 1);
                    ticks = Some(waited);
                    if SpeedUpFeature::WAITING_TICK * waited < SpeedUpFeature::WAITING_NOTICE {
                        continue;
                    }
                    cx.update(|cx| {
                        operations.update(cx, |tracker, cx| {
                            let targets: Vec<(OperationId, SharedString)> = tracker
                                .running()
                                .iter()
                                .filter(|operation| {
                                    operation.options().exclusive
                                        && operation.text() != &text
                                        && !relabeled.borrow().iter().any(|(id, _)| *id == operation.id())
                                })
                                .map(|operation| (operation.id(), operation.text().clone()))
                                .collect();
                            for (id, own) in targets {
                                relabeled.borrow_mut().push((id, own));
                                tracker.report(id, Some(&text), None, cx);
                            }
                        })
                    });
                }
            }
        });
        Self { _task: task, relabeled, operations: operations.clone(), text }
    }

    /// The speed-up ended: the relabeled writes get their own text back.
    pub fn end(self, cx: &mut App) {
        let Self { relabeled, operations, text, .. } = self;
        operations.update(cx, |tracker, cx| {
            for (id, own) in relabeled.borrow().iter() {
                if tracker.get(*id).is_some_and(|operation| operation.is_running() && operation.text() == &text) {
                    tracker.report(*id, Some(own), None, cx);
                }
            }
        });
    }
}
