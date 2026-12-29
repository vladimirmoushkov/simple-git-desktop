//! The main window's views, one module per area of the C# window (`src/SimpleGit.Desktop/Views`). `workspace.rs`
//! composes them; docs/RUST.md, "Views", has the module map, the rules and who owns which file.
//!
//! - Areas that change on their own are entities (`Render`) that read their view models while they render, so GPUI
//!   draws them again when one of those notifies. The big ones are embedded as cached views (`area`): a frame that
//!   only changes the diff or the title does not render the lists again.
//! - Everything else is a component (`RenderOnce`) or a function returning an element, drawn by its area.
//! - A view only reads view models and calls their methods or commands (`command`): no Git, no rules.

pub mod ages;
pub mod changes;
pub mod cherry_pick_banner;
pub mod command;
pub mod history;
pub mod interrupted_merge_banner;
pub mod merge_banner;
pub mod probe;
pub mod rows;
pub mod sidebar;
pub mod sidebar_pane;
pub mod splitter;
pub mod stash;
pub mod status_bar;
pub mod stopped_switch_banner;
pub mod submodules;
pub mod title_bar;
pub mod welcome;

#[cfg(any(test, feature = "selfcheck"))]
pub mod minigit;
#[cfg(test)]
mod minigit_parity;
#[cfg(any(test, feature = "selfcheck"))]
pub mod test_support;
#[cfg(any(test, feature = "selfcheck"))]
mod view_tests;

use std::cell::Cell;
use std::rc::Rc;

use gpui::{Context, Entity, IntoElement, Render, StyleRefinement, Subscription};

/// Embeds an area entity as a cached view laid out at `style` (each area has its `area_style`). GPUI renders it again
/// only when it is notified, an entity it read is notified, or its bounds change. An area wraps its content in
/// `probe::probe_scope` so its bounds probes survive the frames that reuse it.
pub fn area<V: Render>(view: &Entity<V>, style: StyleRefinement) -> impl IntoElement + use<V> {
    view.clone().cached(style)
}

/// Draws the area again when `model` notifies. A cached area must call it for every view model it reads (also the
/// `ViewState`s and the command registry): GPUI marks a cached view dirty only when the view itself, or a view
/// inside it, is notified, not when an entity it read is, so without this the area would keep showing old data.
pub fn redraw_on<V: 'static, T: 'static>(model: &Entity<T>, cx: &mut Context<V>) -> Subscription {
    cx.observe(model, |_, _, cx| cx.notify())
}

/// The bench's "selection shown" milestone: an area marks it when the user changes a selection, and the window sends
/// the event after the frame that draws it (`workspace::ShellEvent::SelectionShown`).
#[derive(Clone, Default)]
pub struct SelectionShown(Rc<Cell<bool>>);

impl SelectionShown {
    pub fn mark(&self) {
        self.0.set(true);
    }

    pub(crate) fn take(&self) -> bool {
        self.0.replace(false)
    }
}
