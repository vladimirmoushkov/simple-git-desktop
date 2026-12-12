//! Port of `Commands/AppCommand.cs`.
//!
//! One action with a single definition: name, gesture per OS, enabled state and tooltip. Views bind buttons and menu
//! items to it; the root view maps key presses to it through the registry (`CommandRegistry::find_by_keystroke`). A
//! command without a handler is shown disabled with the tooltip "Not available yet".
//!
//! Deviations from C#: an `AppCommand` is plain data owned by the `CommandRegistry` entity (it is not an
//! `ObservableObject`: the registry calls `cx.notify()` when a command changes), and handlers take no `object?
//! parameter`, because closures capture what they need. A handler's `Task` becomes work the handler spawns itself.

use std::rc::Rc;

use gpui::{App, SharedString, Window};

use super::gesture::Gesture;
use crate::platform::OsFamily;

/// The tooltip of a command that has no handler yet.
pub const NOT_AVAILABLE: &str = "Not available yet";

/// What a command does, and when it may. C#: the arguments of `AppCommand.SetHandler`.
///
/// `can_execute` and `disabled_reason` are re-evaluated when the registry refreshes (it refreshes every command when
/// the workspace, operation or dialog state changes).
type ExecuteFn = Rc<dyn Fn(&mut Window, &mut App) -> anyhow::Result<()>>;
type CanExecuteFn = Rc<dyn Fn(&App) -> bool>;
type DisabledReasonFn = Rc<dyn Fn(&App) -> Option<String>>;
type DelegateFn = Rc<dyn Fn(&App) -> Option<SharedString>>;

#[derive(Clone)]
pub struct CommandHandler {
    pub(crate) execute: ExecuteFn,
    pub(crate) can_execute: Option<CanExecuteFn>,
    pub(crate) disabled_reason: Option<DisabledReasonFn>,
    pub(crate) delegate: Option<DelegateFn>,
}

impl CommandHandler {
    /// A handler that cannot fail: `Fn(&mut Window, &mut App)`.
    pub fn new(execute: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        Self::fallible(move |window, cx| {
            execute(window, cx);
            Ok(())
        })
    }

    /// A handler whose `Err` goes to the registry's `CommandFailed` event (C#: the exception to `Failed`).
    pub fn fallible(execute: impl Fn(&mut Window, &mut App) -> anyhow::Result<()> + 'static) -> Self {
        Self { execute: Rc::new(execute), can_execute: None, disabled_reason: None, delegate: None }
    }

    /// An extra condition for the command to be enabled.
    pub fn when(mut self, can_execute: impl Fn(&App) -> bool + 'static) -> Self {
        self.can_execute = Some(Rc::new(can_execute));
        self
    }

    /// The command runs another command (the sync button's primary segment runs its verb's command). `target` names
    /// it, or `None` when there is none right now. The command is enabled while the target can execute (and `when`
    /// holds), runs the target, and shows the target's tooltip while disabled unless `disabled_reason` says more.
    /// C#: `SyncViewModel`'s handler, which reads the registry; a closure here cannot (the registry is leased while it
    /// evaluates), so the registry resolves the target itself.
    pub fn delegating(target: impl Fn(&App) -> Option<SharedString> + 'static) -> Self {
        let mut handler = Self::new(|_, _| {});
        handler.delegate = Some(Rc::new(target));
        handler
    }

    /// Why the command is disabled right now (shown as its tooltip); `None` for the default tooltip.
    pub fn disabled_reason(mut self, reason: impl Fn(&App) -> Option<String> + 'static) -> Self {
        self.disabled_reason = Some(Rc::new(reason));
        self
    }
}

/// C#: `AppCommand`.
pub struct AppCommand {
    pub(crate) id: SharedString,
    pub(crate) label: SharedString,
    pub(crate) description: SharedString,
    pub(crate) gesture: Option<Gesture>,
    pub(crate) gesture_text: Option<SharedString>,
    pub(crate) icon: Option<SharedString>,
    pub(crate) handler: Option<CommandHandler>,
    pub(crate) is_enabled: bool,
    pub(crate) is_visible: bool,
    pub(crate) tooltip: SharedString,
}

impl AppCommand {
    pub(crate) fn new(
        id: &str,
        label: &str,
        description: &str,
        gesture: Option<Gesture>,
        icon: Option<&str>,
        os: OsFamily,
    ) -> Self {
        let gesture_text = gesture.as_ref().map(|gesture| SharedString::from(gesture.format(os)));
        Self {
            id: id.to_string().into(),
            label: label.to_string().into(),
            description: description.to_string().into(),
            gesture,
            gesture_text,
            icon: icon.map(|icon| icon.to_string().into()),
            handler: None,
            is_enabled: false,
            is_visible: true,
            tooltip: NOT_AVAILABLE.into(),
        }
    }

    pub fn id(&self) -> &SharedString {
        &self.id
    }

    /// Menu and button text ("Fetch", "New worktree…"). No access-key markers.
    pub fn label(&self) -> &SharedString {
        &self.label
    }

    /// What the command does, for the tooltip and the accessible help text.
    pub fn description(&self) -> &SharedString {
        &self.description
    }

    pub fn gesture(&self) -> Option<&Gesture> {
        self.gesture.as_ref()
    }

    /// Gesture as shown on this OS ("Ctrl+Shift+F", "⇧⌘F"), or `None`.
    pub fn gesture_text(&self) -> Option<&SharedString> {
        self.gesture_text.as_ref()
    }

    /// Icon resource key (e.g. `IconFetch`) for menus and buttons.
    pub fn icon(&self) -> Option<&SharedString> {
        self.icon.as_ref()
    }

    /// A handler is attached (the feature is implemented).
    pub fn is_implemented(&self) -> bool {
        self.handler.is_some()
    }

    /// The enabled state as of the last refresh.
    pub fn is_enabled(&self) -> bool {
        self.is_enabled
    }

    /// Menus hide items whose command is not visible in the current state.
    pub fn is_visible(&self) -> bool {
        self.is_visible
    }

    /// Tooltip as of the last refresh: the description with the gesture, or why it is disabled ("Not available
    /// yet", "Wait for the running Git operation to finish").
    pub fn tooltip(&self) -> &SharedString {
        &self.tooltip
    }
}

impl std::fmt::Display for AppCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.gesture_text {
            Some(gesture) => write!(f, "{} ({gesture})", self.id),
            None => f.write_str(&self.id),
        }
    }
}
