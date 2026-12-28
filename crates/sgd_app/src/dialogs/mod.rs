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
//! | `SettingsDialogView` | `settings_view.rs` |
//! | `RepositorySettingsDialogView` | `repository_settings_view.rs` |
//! | `IdentitiesDialogView` | `identities_view.rs` |
//! | `GitHubAccountsDialogView` | `github_accounts_view.rs` |
//! | `AuthenticationFieldsView` | `authentication_view.rs` |
//! | `DialogViews.Register` | `bodies::build_body` |

pub mod abort_merge_view;
pub mod authentication_view;
pub mod bodies;
pub mod cherry_pick_view;
pub mod commit_editor_view;
pub mod form_view;
pub mod github_accounts_view;
pub mod host;
pub mod identities_view;
#[cfg(test)]
mod keyboard_tests;
pub mod repository_settings_view;
pub mod samples;
pub mod settings_view;
#[cfg(any(test, feature = "selfcheck"))]
mod settings_views_tests;
pub mod signin_views;
pub mod squash_view;
pub mod standard_views;

pub use form_view::DialogPlatform;
pub use host::{DialogBody, DialogHost};

/// The command registry, for the dialog buttons that are commands (Settings' "Copy diagnostics"). Set by the window.
#[derive(Clone)]
pub struct DialogCommands(pub gpui::Entity<sgd_workspace::commands::CommandRegistry>);

impl gpui::Global for DialogCommands {}

/// A button bound to a command: `Some((enabled, tooltip))`, or `None` when the window set no registry (tests).
pub fn command_state(id: &str, cx: &gpui::App) -> Option<(bool, gpui::SharedString)> {
    let registry = cx.try_global::<DialogCommands>()?.0.read(cx);
    let command = registry.get(id)?;
    Some((registry.can_execute(id, cx), command.tooltip().clone()))
}

/// A button bound to a command (C#: `CommandBinder`): the command's label as the text and accessible name, its tooltip,
/// its description as the help text and its gesture as the shortcut; enabled while it can run; a press runs it. Without
/// a registry (tests) it is disabled with `fallback_label`.
pub fn command_button(
    id: impl Into<gpui::ElementId>,
    command_id: &'static str,
    fallback_label: &str,
    cx: &gpui::App,
) -> crate::controls::Button {
    use crate::controls::Button;
    let Some(commands) = cx.try_global::<DialogCommands>() else {
        return Button::new(id, fallback_label.to_string()).enabled(false);
    };
    let registry = commands.0.read(cx);
    let Some(command) = registry.get(command_id) else {
        return Button::new(id, fallback_label.to_string()).enabled(false);
    };
    // The command's access key (C#: `registry.AccessText`) marks the label.
    let mut button = Button::marked(id, &registry.access_text(command_id))
        .enabled(registry.can_execute(command_id, cx))
        .tooltip(command.tooltip().clone())
        .help(command.description().clone())
        .on_press(move |window, cx| run_command(command_id, window, cx));
    if let Some(gesture) = command.gesture_text() {
        button = button.shortcut(gesture.clone());
    }
    button
}

/// Runs the command (the button was pressed).
pub fn run_command(id: &str, window: &mut gpui::Window, cx: &mut gpui::App) {
    if let Some(registry) = cx.try_global::<DialogCommands>().map(|commands| commands.0.clone()) {
        sgd_workspace::commands::CommandRegistry::execute(&registry, id, window, cx);
    }
}

/// Key bindings of the host (the controls' own are in `controls::bind_keys`).
pub fn bind_keys(cx: &mut gpui::App) {
    host::bind_keys(cx);
    commit_editor_view::bind_keys(cx);
}

/// A dialog is open. Views that listen to the mouse on their own (the comparison's drawn diff reads raw mouse events
/// by bounds, and the scrim's occlusion does not stop those) ask this and leave the click to the dialog.
#[derive(Clone, Copy, Default)]
pub struct ModalOpen(pub bool);

impl gpui::Global for ModalOpen {}

/// Where the keyboard goes when the open dialog closes, in place of where it was: set by who removes that place while
/// the dialog is open (a flyout that closes behind the dialog its row opened).
#[derive(Default)]
pub struct ReturnFocusInstead(pub Option<gpui::FocusHandle>);

impl gpui::Global for ReturnFocusInstead {}

pub fn modal_open(cx: &gpui::App) -> bool {
    cx.try_global::<ModalOpen>().is_some_and(|open| open.0)
}
