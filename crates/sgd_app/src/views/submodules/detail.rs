//! A submodule's detail in the comparison column (a selected submodule row, or a row of the Submodules list): its
//! commits instead of a diff.
//!
//! TODO(port): `Views/SubmoduleDetailView.axaml(.cs)` over `SubmodulesWorkflow::detail` (`SubmoduleDetail`): the 40 px
//! header (name, folder, "submodule", the two commits), the endpoints, the commits between them, "changed inside",
//! the warning's amber edge, and the actions (Initialize, Open, Stage the new pointer, Pull latest, Check out
//! recorded). `is_shown` says when the window shows it in place of the comparison pane.

use gpui::{App, Context, Entity, IntoElement, Render, Subscription, Window, div};
use sgd_workspace::workflow::SubmodulesWorkflow;

use crate::views::redraw_on;

/// An entity the window shows in the comparison column, uncached (C#: `MainWindow`'s `SubmoduleDetail`).
pub struct SubmoduleDetailView {
    list: Entity<SubmodulesWorkflow>,
    _subscriptions: Vec<Subscription>,
}

impl SubmoduleDetailView {
    pub fn new(list: Entity<SubmodulesWorkflow>, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![redraw_on(&list, cx)];
        SubmoduleDetailView { list, _subscriptions: subscriptions }
    }

    /// The detail replaces the comparison pane. Never yet.
    pub fn is_shown(&self, cx: &App) -> bool {
        let _ = self.list.read(cx);
        false
    }
}

impl Render for SubmoduleDetailView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}
