//! The banner of a switch of branches that stopped halfway (`Git::stopped_switch`): some files already belong to the other
//! branch. It offers to finish the switch, also after the app was started again. The C# edition has none.
//!
//! The state is read behind every refresh, off the UI thread; without a record that is one look for a file.

use std::rc::Rc;

use gpui::{AppContext as _, Context, Entity, Subscription, Task};
use sgd_core::{Cancel, StoppedSwitch, WriteKind};

use super::{WorkspaceController, WorkspaceEvent, WorkspaceSession};
use crate::operations::{OperationError, OperationTracker};
use crate::settings::PathKeys;
use crate::shell::TitleBarViewModel;

/// What the banner says.
pub fn stopped_switch_text(stopped: &StoppedSwitch) -> String {
    let files = match stopped.files.as_slice() {
        [first, rest @ ..] if stopped.more || !rest.is_empty() => format!("{first} and others"),
        files => files.concat(),
    };
    match &stopped.target {
        Some(target) => format!(
            "The switch to {target} stopped halfway. Some files already belong to that branch and show as changes: {files}."
        ),
        None => format!(
            "A switch, pull or merge stopped halfway, and it isn't known which one. Files it wrote show as changes: \
             {files}. If it was a switch, switch to that branch again. Otherwise move these files out of the repository's \
             folder, then discard their changes."
        ),
    }
}

/// The button's text, where the branch is known.
pub fn finish_switch_text(target: &str) -> String {
    format!("Finish switching to {target}")
}

/// The other button's text.
pub fn go_back_text(stopped: &StoppedSwitch) -> String {
    stopped.current.as_ref().map_or("Go back".to_string(), |name| format!("Go back to {name}"))
}

pub struct StoppedSwitchBanner {
    workspace: Entity<WorkspaceController>,
    operations: Entity<OperationTracker>,
    title: Entity<TitleBarViewModel>,
    /// The switch as last read, with the checkout it was read in.
    shown: Option<(Rc<WorkspaceSession>, StoppedSwitch)>,
    seen: Option<Rc<WorkspaceSession>>,
    /// The last read's failure, so that it is said once.
    failed: Option<String>,
    generation: u64,
    read_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl StoppedSwitchBanner {
    pub fn new(
        workspace: Entity<WorkspaceController>,
        operations: Entity<OperationTracker>,
        title: Entity<TitleBarViewModel>,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = vec![
            cx.subscribe(&workspace, |this, _, event: &WorkspaceEvent, cx| {
                if matches!(event, WorkspaceEvent::Opened | WorkspaceEvent::Refreshed { .. }) {
                    this.session_changed(cx);
                }
            }),
            // A close has no event, only a notification (the session is gone).
            cx.observe(&workspace, |this, _, cx| this.session_changed(cx)),
            cx.observe(&operations, |_, _, cx| cx.notify()),
        ];
        let mut banner = Self {
            workspace,
            operations,
            title,
            shown: None,
            seen: None,
            failed: None,
            generation: 0,
            read_task: None,
            _subscriptions: subscriptions,
        };
        banner.session_changed(cx);
        banner
    }

    /// The stopped switch of the open checkout, as last read.
    pub fn stopped(&self) -> Option<&StoppedSwitch> {
        self.shown.as_ref().map(|(_, stopped)| stopped)
    }

    /// Why the button is disabled, or None.
    pub fn blocked(&self, cx: &gpui::App) -> Option<String> {
        let (session, _) = self.shown.as_ref()?;
        session.write_blocked(WriteKind::Switch).or_else(|| {
            self.operations.read(cx).is_writing().then(|| "Wait for the running Git operation to finish".to_string())
        })
    }

    /// The button.
    pub fn finish(&mut self, cx: &mut Context<Self>) {
        let target = self.stopped().and_then(|stopped| stopped.target.clone());
        let actions = self.title.read(cx).actions().cloned();
        if let (Some(target), Some(actions), None) = (target, actions, self.blocked(cx)) {
            actions.update(cx, |actions, cx| actions.finish_switch(target, cx));
        }
    }

    /// The second button.
    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        let known = self.stopped().is_some_and(|stopped| stopped.target.is_some());
        let actions = self.title.read(cx).actions().cloned();
        if let (true, Some(actions), None) = (known, actions, self.blocked(cx)) {
            actions.update(cx, |actions, cx| actions.leave_stopped_switch(cx));
        }
    }

    fn session_changed(&mut self, cx: &mut Context<Self>) {
        let session = self.workspace.read(cx).session().cloned();
        let same = match (&self.seen, &session) {
            (Some(seen), Some(session)) => Rc::ptr_eq(seen, session),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.seen = session;
            self.read(cx);
        }
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        let session = self.seen.clone().filter(|session| !session.location.is_bare);
        // Another checkout: what was shown is not about it.
        let other = self.shown.as_ref().is_some_and(|(shown, _)| {
            session.as_ref().is_none_or(|now| !PathKeys::same(Some(&now.checkout_path()), Some(&shown.checkout_path())))
        });
        if other {
            self.shown = None;
            cx.notify();
        }
        let Some(session) = session else {
            self.read_task = None;
            return;
        };
        let (git, location) = (session.git.clone(), session.location.clone());
        self.read_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(crate::threading::guarded_read(async move {
                    git.stopped_switch(&location, &Cancel::new())
                }))
                .await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                let failed = result.as_ref().err().map(|error| error.to_string());
                if let Some(reason) = failed.as_ref().filter(|_| this.failed != failed) {
                    let error = OperationError::from_text(reason, Some("Read the stopped switch"));
                    this.operations.update(cx, |tracker, cx| tracker.report_error(error, cx));
                }
                this.failed = failed;
                let shown = result.ok().flatten().map(|stopped| (session, stopped));
                let changed = this.stopped() != shown.as_ref().map(|(_, stopped)| stopped);
                this.shown = shown;
                if changed {
                    cx.notify();
                }
            })
            .ok();
        }));
    }
}
