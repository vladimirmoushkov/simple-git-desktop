//! The dialogs' views: the host that draws `DialogService::current` over a scrim (`host`), the generic form body
//! (`form_view`), the bodies of the dialogs with their own layout, and the table that picks one for a dialog
//! (`bodies`). Port of `src/SimpleGit.Desktop/Views/Dialogs`.
//!
//! | C# | Rust |
//! | --- | --- |
//! | `DialogHost.axaml(.cs)` | `host.rs` |
//! | the form `DataTemplate`s in `DialogHost.axaml` | `form_view.rs` |
//! | the confirmation and message templates | `standard_views.rs` |
//! | `CommitEditorView` | `commit_editor_view.rs` |
//! | `SquashDialogView`, `UndoCommitDialogView` | `squash_view.rs`, `standard_views.rs` |
//! | `CherryPickDialogView` | `cherry_pick_view.rs` |
//! | `DialogViews.Register` | `bodies::build_body` |

pub mod bodies;
pub mod cherry_pick_view;
pub mod commit_editor_view;
pub mod form_view;
pub mod host;
pub mod samples;
pub mod squash_view;
pub mod standard_views;

pub use form_view::DialogPlatform;
pub use host::{DialogBody, DialogHost};

/// Key bindings of the host (the controls' own are in `controls::bind_keys`).
pub fn bind_keys(cx: &mut gpui::App) {
    host::bind_keys(cx);
}

/// A dialog is open. Views that listen to the mouse on their own (the comparison's drawn diff reads raw mouse events
/// by bounds, and the scrim's occlusion does not stop those) ask this and leave the click to the dialog.
#[derive(Clone, Copy, Default)]
pub struct ModalOpen(pub bool);

impl gpui::Global for ModalOpen {}

pub fn modal_open(cx: &gpui::App) -> bool {
    cx.try_global::<ModalOpen>().is_some_and(|open| open.0)
}
