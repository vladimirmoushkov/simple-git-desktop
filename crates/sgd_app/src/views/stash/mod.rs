//! The stash's views. Owner: agent C (docs/RUST.md, "Views").
//!
//! | C# | Rust |
//! | --- | --- |
//! | `Sidebar.axaml`'s `StashRow` | `stash_row.rs` |
//! | `StashView.axaml` (list and detail) | `stash_pane.rs` |

pub mod stash_pane;
pub mod stash_row;

#[cfg(any(test, feature = "selfcheck"))]
mod tests;
