//! The stash row (C#: `Sidebar.axaml`'s `StashRow`): a quiet 32 px row between the lists and the composer, shown
//! whenever the repository has stashes: the count, and how many come from the checked-out branch ("2 from this
//! branch", `StashWorkflow::row_caption`). A press opens the stash list in place of the Changes lists.

use gpui::{AnyElement, App, Entity, FocusHandle, Window};
use sgd_workspace::workflow::StashWorkflow;

use crate::kit::ic;
use crate::palette::Palette;
use crate::views::sidebar_pane::sidebar_row;

/// The row, while the repository has stashes.
pub fn stash_row(
    stashes: &Entity<StashWorkflow>,
    focus: &FocusHandle,
    palette: &Palette,
    window: &Window,
    cx: &App,
) -> Option<AnyElement> {
    let workflow = stashes.read(cx);
    if !workflow.has_stashes() {
        return None;
    }
    let target = stashes.clone();
    Some(sidebar_row(
        "stash-row",
        focus,
        window,
        ic::ARCHIVE,
        "Stashes",
        workflow.count(),
        workflow.has_row_caption().then(|| workflow.row_caption()),
        workflow.row_tooltip(),
        workflow.row_accessible_name(),
        move |_, cx| target.update(cx, |stashes, cx| stashes.open_list(cx)),
        palette,
    ))
}
