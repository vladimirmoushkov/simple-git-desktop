//! The Submodules row between the Changes lists and the stash row: "Submodules 4 · 1 not initialized", opening the
//! list in place of the lists (C#: `Sidebar.axaml`'s `SubmodulesRow`; its command is `SubmodulesWorkflow::open_list`).

use gpui::{AnyElement, App, Entity};
use sgd_workspace::workflow::SubmodulesWorkflow;

use crate::kit::ic;
use crate::palette::Palette;
use crate::views::sidebar_pane::sidebar_row;

/// The row, when the checkout has submodules.
pub fn submodules_row(list: &Entity<SubmodulesWorkflow>, palette: &Palette, cx: &App) -> Option<AnyElement> {
    let workflow = list.read(cx);
    if !workflow.has_submodules() {
        return None;
    }
    let target = list.clone();
    Some(sidebar_row(
        "submodules-row",
        ic::REPOSITORY,
        "Submodules",
        workflow.count(),
        workflow.has_row_caption().then(|| workflow.row_caption()),
        workflow.row_tooltip(),
        workflow.row_accessible_name(),
        move |_, cx| target.update(cx, |list, cx| list.open_list(cx)),
        palette,
    ))
}
