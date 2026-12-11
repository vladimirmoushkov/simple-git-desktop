//! The Submodules row between the Changes lists and the stash row: "Submodules 4 · 1 not initialized", opening the
//! list in place of the lists.
//!
//! TODO(port): `Views/Sidebar.axaml`'s `SubmodulesRow` over `SubmodulesWorkflow` (`controller.submodule_list()`):
//! shown while `has_submodules`, the count badge, `row_caption` in the accent, `row_tooltip`, `row_accessible_name`,
//! and its command (the list's `OpenListCommand`). Draw it like `stash::stash_row`.

use gpui::{AnyElement, App};

/// The row, when the checkout has submodules. Nothing yet.
pub fn submodules_row(_cx: &App) -> Option<AnyElement> {
    None
}
