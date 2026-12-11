//! The Submodules list in place of the Changes lists inside the Changes tab.
//!
//! TODO(port): `Views/SubmodulesView.axaml(.cs)` over `SubmodulesWorkflow` (`controller.submodule_list()`): Back,
//! "Update all", the menu, the rows with their state tag (amber when they need attention, the accent when not
//! initialized) and the link-like Initialize. `is_shown` becomes `SubmodulesWorkflow::is_open`.

use gpui::{App, Context, Entity, IntoElement, Render, Subscription, Window, div};
use sgd_workspace::workflow::SubmodulesWorkflow;

use crate::views::redraw_on;

/// An entity embedded uncached in `ChangesTab` (its probes belong to that area, see `views::probe`).
pub struct SubmodulesPane {
    list: Entity<SubmodulesWorkflow>,
    _subscriptions: Vec<Subscription>,
}

impl SubmodulesPane {
    pub fn new(list: Entity<SubmodulesWorkflow>, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![redraw_on(&list, cx)];
        SubmodulesPane { list, _subscriptions: subscriptions }
    }

    /// The pane replaces the Changes lists. Never yet (C#: `SubmodulesWorkflow.IsOpen`).
    pub fn is_shown(&self, cx: &App) -> bool {
        let _ = self.list.read(cx);
        false
    }
}

impl Render for SubmodulesPane {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}
