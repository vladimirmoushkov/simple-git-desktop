//! The stash pane: the list of stashes and one stash with its files, in place of the Changes lists inside the Changes
//! tab (the stash's file shows in the comparison column).
//!
//! TODO(port): `Views/StashView.axaml(.cs)` over `StashWorkflow` (`controller.stashes()`): the list page (Back,
//! "Stash changes", the 44 px stash rows with relative dates) and the detail page (Back, the title, Apply, Delete, the
//! menu with "Apply and delete", the read-only file rows). `is_shown` becomes `StashWorkflow::is_open`; the stash's
//! comparison pane (C#: `MainWindow`'s `StashComparison`) is a third `ComparisonPane` the window shows meanwhile.

use gpui::{App, Context, Entity, IntoElement, Render, Subscription, Window, div};
use sgd_workspace::workflow::StashWorkflow;

use crate::views::redraw_on;

/// An entity embedded uncached in `ChangesTab` (its probes belong to that area, see `views::probe`).
pub struct StashPane {
    stashes: Entity<StashWorkflow>,
    _subscriptions: Vec<Subscription>,
}

impl StashPane {
    pub fn new(stashes: Entity<StashWorkflow>, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![redraw_on(&stashes, cx)];
        StashPane { stashes, _subscriptions: subscriptions }
    }

    /// The pane replaces the Changes lists. Never yet (C#: `StashWorkflow.IsOpen`).
    pub fn is_shown(&self, cx: &App) -> bool {
        let _ = self.stashes.read(cx);
        false
    }
}

impl Render for StashPane {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}
