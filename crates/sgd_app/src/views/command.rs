//! Binding a control to a command. Port of `Desktop/Input/CommandBinder.cs`: a control bound to a command shows the
//! command's tooltip (its description and gesture, or why it is disabled), is enabled when the command can execute,
//! and pressing it executes the command through `CommandRegistry` (which checks again). One helper for every view:
//!
//! ```ignore
//! icon_button("refresh", ic::REFRESH, ...).bind_command(workspace_commands::REFRESH, cx)
//! let refresh = command(workspace_commands::REFRESH, cx); // label, tooltip, gesture, enabled, visible
//! ```
//!
//! The registry is the window's (`dialogs::DialogCommands`, a global the window sets when it opens; the dialogs read
//! the same one). Reading it while rendering subscribes the view to it, so a view redraws when a command's state
//! changes. Without a registry (a test that draws a view alone) a command is "Not available yet" and disabled.
//! C#'s accessible name (the label), help text (the description) and accelerator key (the gesture) come from the same
//! `CommandView`; the accessibility layer sets them here once it lands, so every bound control gets them.

use gpui::{App, ClickEvent, Entity, SharedString, StatefulInteractiveElement, Window};
use sgd_workspace::commands::CommandRegistry;

use crate::controls::a11y::A11y;
use crate::kit::tip;

/// A command as a control shows it.
#[derive(Clone, Debug)]
pub struct CommandView {
    pub id: SharedString,
    /// The label (C#: the menu header and the accessible name).
    pub label: SharedString,
    /// What it does (C#: the help text).
    pub description: SharedString,
    /// The description with the gesture, or why the command is disabled right now.
    pub tooltip: SharedString,
    /// The gesture as the platform shows it ("Ctrl+Shift+B", "⌘⇧B").
    pub gesture: Option<SharedString>,
    /// The command can execute now.
    pub enabled: bool,
    pub visible: bool,
}

impl CommandView {
    /// What a screen reader gets from a button bound to this command, as C#'s `CommandBinder` sets it: the label as
    /// the name, the description as the help text, the gesture as the shortcut, unavailable while it cannot run.
    /// Chain it after `bind_command` (`.a11y(command.a11y())`); a control that says more passes its own name through
    /// `A11y::button(..)` instead.
    pub fn a11y(&self) -> A11y {
        let mut spec = A11y::button(self.label.clone()).help(self.description.clone());
        if let Some(gesture) = &self.gesture {
            spec = spec.shortcut(gesture.clone());
        }
        spec.disabled(!self.enabled)
    }
}

/// The window's command registry, if one is set.
pub fn registry(cx: &App) -> Option<Entity<CommandRegistry>> {
    cx.try_global::<crate::dialogs::DialogCommands>().map(|commands| commands.0.clone())
}

/// The command `id` as a control shows it.
pub fn command(id: &str, cx: &App) -> CommandView {
    let missing = || CommandView {
        id: SharedString::from(id.to_string()),
        label: SharedString::default(),
        description: SharedString::default(),
        tooltip: "Not available yet".into(),
        gesture: None,
        enabled: false,
        visible: true,
    };
    let Some(registry) = registry(cx) else { return missing() };
    let registry = registry.read(cx);
    let Some(command) = registry.get(id) else { return missing() };
    CommandView {
        id: command.id().clone(),
        label: command.label().clone(),
        description: command.description().clone(),
        tooltip: command.tooltip().clone(),
        gesture: command.gesture_text().cloned(),
        enabled: registry.can_execute(id, cx),
        visible: command.is_visible(),
    }
}

/// Executes the command `id` if it can execute (C#: `AppCommand.Execute`); false when it did not run.
pub fn execute(id: &str, window: &mut Window, cx: &mut App) -> bool {
    match registry(cx) {
        Some(registry) => CommandRegistry::execute(&registry, id, window, cx),
        None => false,
    }
}

/// A click handler that executes the command `id`.
pub fn on_click(id: &'static str) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    move |_, window, cx| {
        execute(id, window, cx);
    }
}

/// `.bind_command(id, cx)` on any clickable element: the command's tooltip, and a click executes it.
pub trait BindCommand: StatefulInteractiveElement + Sized {
    fn bind_command(self, id: &'static str, cx: &App) -> Self {
        let command = command(id, cx);
        self.tooltip(tip(command.tooltip)).on_click(on_click(id))
    }
}

impl<E: StatefulInteractiveElement + Sized> BindCommand for E {}
