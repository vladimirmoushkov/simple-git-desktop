//! The submodules' views. Owner: agent C (docs/RUST.md, "Views").
//!
//! | C# | Rust |
//! | --- | --- |
//! | `Sidebar.axaml`'s `SubmodulesRow` | `submodules_row.rs` |
//! | `SubmodulesView.axaml` (the list in place of the Changes lists) | `submodules_pane.rs` |
//! | `SubmoduleDetailView.axaml` (in the comparison column) | `detail.rs` |

pub mod detail;
pub mod submodules_pane;
pub mod submodules_row;

#[cfg(any(test, feature = "selfcheck"))]
mod tests;
