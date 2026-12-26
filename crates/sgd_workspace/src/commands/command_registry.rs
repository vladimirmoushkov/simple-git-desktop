//! Port of `Commands/CommandRegistry.cs`.
//!
//! The one registry of app commands: every action has a single definition (name, gesture per OS, enabled state,
//! tooltip). Registration rejects a duplicate id, a gesture already taken (on any OS), a gesture reserved by text
//! editing or the OS, and a duplicate access key within a scope (inconsistency 8).
//!
//! The registry is a GPUI entity. Whoever changes a command (`set_handler`, `set_label`, `refresh_all`, ...) does it
//! through `registry.update(cx, ...)`, and the registry calls `cx.notify()` when something a view shows changed.
//!
//! ```ignore
//! let registry = cx.new(|_| CommandRegistry::new(OsInfo::current()));
//! registry.update(cx, |registry, cx| -> anyhow::Result<()> {
//!     registry.register(CommandSpec::new("repository.fetch", "Fetch").gesture("Primary+Shift+F").flags(CommandFlags::WRITE))?;
//!     registry.set_handler("repository.fetch", CommandHandler::new(|window, cx| { /* start the fetch */ }), cx);
//!     Ok(())
//! })?;
//! // The root view's key handler:
//! CommandRegistry::dispatch_keystroke(&registry, &event.keystroke, window, cx);
//! // A button:
//! CommandRegistry::execute(&registry, "repository.fetch", window, cx);
//! ```

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::LazyLock;

use anyhow::{Result, anyhow, bail};
use gpui::{App, Context, Entity, EventEmitter, Keystroke, SharedString, Window};

use super::app_command::{AppCommand, CommandHandler, NOT_AVAILABLE};
use super::gesture::{Chord, Gesture};
use crate::operations::{Beside, WAIT_FOR_WRITE};
use crate::platform::OsFamily;

/// Why a running write holds off a command that is this kind of write (`None`: any other), or `None`.
type Writing = Rc<dyn Fn(Option<Beside>, &App) -> Option<&'static str>>;

/// Conditions the registry checks for a command in addition to its own handler. C#: `CommandFlags`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CommandFlags(u8);

impl CommandFlags {
    pub const NONE: Self = Self(0);
    /// Needs an open checkout.
    pub const NEEDS_WORKSPACE: Self = Self(1);
    /// Conflicts with a running write (Git operation): disabled while one runs (inconsistency 9).
    pub const CONFLICTS_WITH_WRITES: Self = Self(2);
    /// Changes the repository: `NEEDS_WORKSPACE` and `CONFLICTS_WITH_WRITES`.
    pub const WRITE: Self = Self(3);
    /// With `CONFLICTS_WITH_WRITES`: may run beside a write that only downloads, where that one allows it
    /// (`operations::Beside`).
    pub const STAGES: Self = Self(4);
    pub const COMMITS: Self = Self(8);
    pub const MAKES_A_BRANCH: Self = Self(16);
    pub const FETCHES: Self = Self(32);

    pub fn has(self, flag: Self) -> bool {
        self.0 & flag.0 == flag.0
    }

    fn beside(self) -> Option<Beside> {
        [
            (Self::STAGES, Beside::Stage),
            (Self::COMMITS, Beside::Commit),
            (Self::MAKES_A_BRANCH, Beside::NewBranch),
            (Self::FETCHES, Beside::Fetch),
        ]
        .into_iter()
        .find_map(|(flag, what)| self.has(flag).then_some(what))
    }
}

impl std::ops::BitOr for CommandFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

/// A command's definition for `CommandRegistry::register`. C#: the arguments of `Register`.
#[derive(Debug, Clone)]
pub struct CommandSpec {
    id: String,
    label: String,
    description: Option<String>,
    gesture: Option<String>,
    icon: Option<String>,
    flags: CommandFlags,
    access_key: Option<char>,
    access_scope: String,
}

impl CommandSpec {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            description: None,
            gesture: None,
            icon: None,
            flags: CommandFlags::NONE,
            access_key: None,
            access_scope: "main".into(),
        }
    }

    /// The tooltip and accessible help text; the label without a trailing "…" when not set.
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// The portable syntax ("Primary+Shift+F", "F5"), see `Gesture::parse`.
    pub fn gesture(mut self, gesture: impl Into<String>) -> Self {
        self.gesture = Some(gesture.into());
        self
    }

    pub fn icon(mut self, icon: impl Into<String>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    pub fn flags(mut self, flags: CommandFlags) -> Self {
        self.flags = flags;
        self
    }

    /// Unique within the access scope (the controls visible together); must occur in the label.
    pub fn access_key(mut self, key: char) -> Self {
        self.access_key = Some(key);
        self
    }

    pub fn access_scope(mut self, scope: impl Into<String>) -> Self {
        self.access_scope = scope.into();
        self
    }
}

/// Emitted when a command's handler returns an error (C#: `CommandRegistry.Failed`; the shell reports it in the status
/// row). Without a subscriber the error is only logged.
pub struct CommandFailed {
    pub id: SharedString,
    pub error: anyhow::Error,
}

/// Gestures owned by text fields, lists, menus and the OS. Commands may not take them.
static RESERVED: LazyLock<Vec<(Gesture, &'static str)>> = LazyLock::new(|| {
    [
        ("Primary+C", "Copy"),
        ("Primary+X", "Cut"),
        ("Primary+V", "Paste"),
        ("Primary+A", "Select all"),
        ("Primary+Z", "Undo"),
        ("Primary+Y", "Redo"),
        ("Primary+Shift+Z", "Redo"),
        ("Tab", "Focus"),
        ("Shift+Tab", "Focus"),
        ("Enter", "Activate"),
        ("Escape", "Close"),
        ("Space", "Activate"),
        ("F10", "Menu"),
        ("Alt+F4", "Close window"),
        ("Primary+Q", "Quit (macOS)"),
        ("Primary+W", "Close window (macOS)"),
        ("Primary+M", "Minimize (macOS)"),
        ("Primary+H", "Hide (macOS)"),
        ("Primary+B", "Bold (commit editor)"),
        ("Primary+I", "Italic (commit editor)"),
    ]
    .into_iter()
    .map(|(gesture, owner)| (Gesture::of(gesture), owner))
    .collect()
});

type Condition = Rc<dyn Fn(&App) -> bool>;

/// C#: `CommandRegistry`.
pub struct CommandRegistry {
    os: OsFamily,
    commands: Vec<AppCommand>,
    by_id: HashMap<String, usize>,
    flags: HashMap<String, CommandFlags>,
    /// (command id, scope, upper-case access key).
    access_keys: Vec<(String, String, char)>,
    has_workspace: Condition,
    writing: Writing,
}

impl EventEmitter<CommandFailed> for CommandRegistry {}

impl CommandRegistry {
    pub fn new(os: OsFamily) -> Self {
        Self {
            os,
            commands: Vec::new(),
            by_id: HashMap::new(),
            flags: HashMap::new(),
            access_keys: Vec::new(),
            has_workspace: Rc::new(|_| false),
            writing: Rc::new(|_, _| None),
        }
    }

    /// Gestures owned by text fields, lists, menus and the OS, with their owners.
    pub fn reserved() -> &'static [(Gesture, &'static str)] {
        &RESERVED
    }

    pub fn os(&self) -> OsFamily {
        self.os
    }

    /// Every command, in registration order.
    pub fn all(&self) -> &[AppCommand] {
        &self.commands
    }

    pub fn get(&self, id: &str) -> Option<&AppCommand> {
        self.by_id.get(id).map(|index| &self.commands[*index])
    }

    /// The command with this id (C#: the indexer).
    ///
    /// # Panics
    /// When no such command is registered (C#: `KeyNotFoundException`).
    pub fn command(&self, id: &str) -> &AppCommand {
        self.get(id).unwrap_or_else(|| panic!("No command '{id}' is registered."))
    }

    /// Connects the shared conditions (open checkout, running write) used by `CommandFlags`.
    pub fn set_context(
        &mut self,
        has_workspace: impl Fn(&App) -> bool + 'static,
        writing: impl Fn(Option<Beside>, &App) -> Option<&'static str> + 'static,
        cx: &mut Context<Self>,
    ) {
        self.has_workspace = Rc::new(has_workspace);
        self.writing = Rc::new(writing);
        self.refresh_all(cx);
    }

    /// Registers a command: disabled with the tooltip "Not available yet" until `set_handler`. Errors (the C#
    /// `InvalidOperationException`s) name the id and the other party.
    pub fn register(&mut self, spec: CommandSpec) -> Result<()> {
        let CommandSpec { id, label, description, gesture, icon, flags, access_key, access_scope } = spec;
        if self.by_id.contains_key(&id) {
            bail!("Command '{id}' is already registered.");
        }
        let parsed = gesture.as_deref().map(Gesture::parse).transpose().map_err(|error| anyhow!("{error}"))?;
        if let Some(value) = &parsed {
            for os in OsFamily::ALL {
                let chord = value.chord(os);
                for (reserved, owner) in RESERVED.iter() {
                    if reserved.chord(os) == chord {
                        bail!("Gesture {} of '{id}' is reserved for {owner}.", value.format(os));
                    }
                }
                for other in &self.commands {
                    if other.gesture().is_some_and(|taken| taken.chord(os) == chord) {
                        bail!("Gesture {} of '{id}' is already used by '{}' on {os}.", value.format(os), other.id());
                    }
                }
            }
        }
        if let Some(key) = access_key {
            let upper = key.to_uppercase().next().unwrap_or(key);
            if !label.to_uppercase().contains(upper) {
                bail!("Access key '{key}' does not occur in '{label}'.");
            }
            if let Some((other_id, scope, _)) =
                self.access_keys.iter().find(|(_, scope, other)| *scope == access_scope && *other == upper)
            {
                bail!("Access key Alt+{upper} of '{id}' is already used by '{other_id}' in '{scope}'.");
            }
            self.access_keys.push((id.clone(), access_scope, upper));
        }

        let description = description.unwrap_or_else(|| label.trim_end_matches('…').to_string());
        let command = AppCommand::new(&id, &label, &description, parsed, icon.as_deref(), self.os);
        self.by_id.insert(id.clone(), self.commands.len());
        self.commands.push(command);
        self.flags.insert(id, flags);
        Ok(())
    }

    /// The label with an access-key marker for menus and buttons ("_Fetch"), or the plain label (underscores
    /// doubled either way, as the markers need).
    pub fn access_text(&self, id: &str) -> String {
        let escaped = self.command(id).label().replace('_', "__");
        let Some((_, _, key)) = self.access_keys.iter().find(|(owner, _, _)| owner == id) else {
            return escaped;
        };
        let index = escaped
            .char_indices()
            .find(|(_, c)| c.to_uppercase().next() == Some(*key))
            .map(|(index, _)| index)
            .unwrap_or(0);
        let mut text = escaped;
        text.insert(index, '_');
        text
    }

    /// Finds the command bound to a chord on this OS.
    pub fn find_by_chord(&self, chord: &Chord) -> Option<&AppCommand> {
        self.commands.iter().find(|command| command.gesture().is_some_and(|gesture| gesture.chord(self.os) == *chord))
    }

    /// Finds the command bound to a key press (the shell's key handler, see `dispatch_keystroke`).
    pub fn find_by_keystroke(&self, keystroke: &Keystroke) -> Option<&AppCommand> {
        self.find_by_chord(&Chord::from_keystroke(keystroke))
    }

    // ------------------------------------------------------------------ changing a command

    /// Attaches the implementation. The handler's `when` and `disabled_reason` are re-evaluated on `refresh`.
    pub fn set_handler(&mut self, id: &str, handler: CommandHandler, cx: &mut Context<Self>) {
        let Some(index) = self.by_id.get(id).copied() else { return };
        self.commands[index].handler = Some(handler);
        self.refresh_at(index, cx);
        cx.notify();
    }

    pub fn set_label(&mut self, id: &str, label: &str, cx: &mut Context<Self>) {
        let Some(index) = self.by_id.get(id).copied() else { return };
        if self.commands[index].label.as_ref() == label {
            return;
        }
        self.commands[index].label = label.to_string().into();
        self.refresh_at(index, cx);
        cx.notify();
    }

    pub fn set_description(&mut self, id: &str, description: &str, cx: &mut Context<Self>) {
        let Some(index) = self.by_id.get(id).copied() else { return };
        if self.commands[index].description.as_ref() == description {
            return;
        }
        self.commands[index].description = description.to_string().into();
        self.refresh_at(index, cx);
        cx.notify();
    }

    /// Menus hide items whose command is not visible in the current state.
    pub fn set_visible(&mut self, id: &str, visible: bool, cx: &mut Context<Self>) {
        let Some(index) = self.by_id.get(id).copied() else { return };
        if self.commands[index].is_visible != visible {
            self.commands[index].is_visible = visible;
            cx.notify();
        }
    }

    /// Re-evaluates one command's enabled state and tooltip.
    pub fn refresh(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(index) = self.by_id.get(id).copied() {
            self.refresh_at(index, cx);
        }
    }

    /// Re-evaluates every command's enabled state and tooltip.
    pub fn refresh_all(&mut self, cx: &mut Context<Self>) {
        for index in 0..self.commands.len() {
            self.refresh_at(index, cx);
        }
    }

    fn refresh_at(&mut self, index: usize, cx: &mut Context<Self>) {
        let app: &App = cx;
        let command = &self.commands[index];
        let enabled = self.evaluate_can_execute(command, app);
        let tooltip = self.evaluate_tooltip(command, enabled, app);
        let command = &mut self.commands[index];
        if command.is_enabled != enabled || command.tooltip != tooltip {
            command.is_enabled = enabled;
            command.tooltip = tooltip;
            cx.notify();
        }
    }

    // ------------------------------------------------------------------ asking about a command

    /// A handler is attached, the handler's own condition holds and the registry's flags allow it.
    pub fn can_execute(&self, id: &str, cx: &App) -> bool {
        self.get(id).is_some_and(|command| self.evaluate_can_execute(command, cx))
    }

    /// Why the registry disables a command right now (shown as its tooltip), or `None`.
    pub fn blocked_reason(&self, id: &str, cx: &App) -> Option<String> {
        self.get(id).and_then(|command| self.evaluate_blocked_reason(command, cx))
    }

    fn evaluate_can_execute(&self, command: &AppCommand, cx: &App) -> bool {
        let Some(handler) = &command.handler else { return false };
        if let Some(delegate) = &handler.delegate {
            let target = delegate(cx);
            // A command cannot delegate to itself or to a command that delegates.
            let allowed = target.as_ref().and_then(|id| self.get(id)).is_some_and(|target| {
                target.id != command.id
                    && target.handler.as_ref().is_some_and(|handler| handler.delegate.is_none())
                    && self.evaluate_can_execute(target, cx)
            });
            if !allowed {
                return false;
            }
        }
        handler.can_execute.as_ref().is_none_or(|can_execute| can_execute(cx))
            && self.evaluate_blocked_reason(command, cx).is_none()
    }

    fn evaluate_blocked_reason(&self, command: &AppCommand, cx: &App) -> Option<String> {
        let flags = self.flags.get(command.id.as_ref()).copied().unwrap_or_default();
        if flags.has(CommandFlags::NEEDS_WORKSPACE) && !(self.has_workspace)(cx) {
            return Some("Open a repository first".to_string());
        }
        if flags.has(CommandFlags::CONFLICTS_WITH_WRITES) {
            return (self.writing)(flags.beside(), cx).map(str::to_string);
        }
        None
    }

    fn evaluate_tooltip(&self, command: &AppCommand, enabled: bool, cx: &App) -> SharedString {
        let Some(handler) = &command.handler else { return NOT_AVAILABLE.into() };
        if !enabled {
            let custom = handler.disabled_reason.as_ref().and_then(|reason| reason(cx));
            let delegated = || {
                let target = handler.delegate.as_ref()?(cx)?;
                let target = self.get(&target)?;
                Some(self.evaluate_tooltip(target, self.evaluate_can_execute(target, cx), cx).to_string())
            };
            let reason = custom.or_else(delegated).or_else(|| self.evaluate_blocked_reason(command, cx));
            if let Some(reason) = reason.filter(|reason| !reason.is_empty()) {
                // (a handler that only knows that something is written: what runs says it better)
                if reason == WAIT_FOR_WRITE
                    && let Some(said) = (self.writing)(None, cx)
                {
                    return said.into();
                }
                return reason.into();
            }
        }
        match &command.gesture_text {
            Some(gesture) => format!("{} ({gesture})", command.description).into(),
            None => command.description.clone(),
        }
    }

    // ------------------------------------------------------------------ running a command

    /// Runs the handler if the command can execute. A handler error goes to `CommandFailed` (and the log) and gives
    /// `false`. C#: `AppCommand.ExecuteAsync`.
    pub fn execute(registry: &Entity<Self>, id: &str, window: &mut Window, cx: &mut App) -> bool {
        let (name, handler) = {
            let this = registry.read(cx);
            let Some(command) = this.get(id) else { return false };
            if !this.evaluate_can_execute(command, cx) {
                return false;
            }
            let delegated = command.handler.as_ref().and_then(|handler| handler.delegate.as_ref()).and_then(|f| f(cx));
            if let Some(target) = delegated {
                return Self::execute(registry, &target, window, cx);
            }
            (command.id.clone(), command.handler.clone())
        };
        let Some(handler) = handler else { return false };
        match (handler.execute)(window, cx) {
            Ok(()) => true,
            Err(error) => {
                log::error!("Command '{name}' failed: {error:#}");
                registry.update(cx, |_, cx| cx.emit(CommandFailed { id: name, error }));
                false
            }
        }
    }

    /// The shell's key handler (C#: `KeyboardShortcuts`): plain keys belong to the focused control, so only F-keys and
    /// chords with Ctrl, Cmd or Alt are looked up. A found command that is implemented consumes the key press (the
    /// result is true) even when it cannot execute right now; it runs when it can.
    pub fn dispatch_keystroke(
        registry: &Entity<Self>,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let modifiers = &keystroke.modifiers;
        let is_function_key = keystroke
            .key
            .strip_prefix('f')
            .and_then(|rest| rest.parse::<u8>().ok())
            .is_some_and(|number| (1..=24).contains(&number));
        if !is_function_key && !(modifiers.control || modifiers.platform || modifiers.alt) {
            return false;
        }
        let id = {
            let this = registry.read(cx);
            match this.find_by_keystroke(keystroke) {
                Some(command) if command.is_implemented() => command.id.clone(),
                _ => return false,
            }
        };
        Self::execute(registry, &id, window, cx);
        true
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use gpui::{AppContext as _, OperatingSystem, TestAppContext};

    use super::*;

    fn registry(cx: &mut TestAppContext, os: OsFamily) -> Entity<CommandRegistry> {
        cx.new(|_| CommandRegistry::new(os))
    }

    fn register(registry: &Entity<CommandRegistry>, cx: &mut TestAppContext, spec: CommandSpec) -> Result<()> {
        registry.update(cx, |registry, _| registry.register(spec))
    }

    fn id_of(command: Option<&AppCommand>) -> Option<String> {
        command.map(|command| command.id().to_string())
    }

    /// A handful of registrations shaped like the real ones (the `*Commands.cs` files come with their workflows).
    fn full(registry: &Entity<CommandRegistry>, cx: &mut TestAppContext) {
        let write = CommandFlags::WRITE;
        for spec in [
            CommandSpec::new("workspace.refresh", "Refresh").gesture("F5"),
            CommandSpec::new("workspace.changes", "Changes").gesture("Primary+1").access_key('C'),
            CommandSpec::new("workspace.history", "History").gesture("Primary+2").access_key('H'),
            CommandSpec::new("repository.fetch", "Fetch").gesture("Primary+Shift+F").flags(write),
            CommandSpec::new("repository.push", "Push")
                .description("Push this branch")
                .gesture("Primary+Shift+P")
                .flags(write),
            CommandSpec::new("settings.open", "Settings…").gesture("Primary+OemComma"),
            CommandSpec::new("changes.commit", "Commit").gesture("Primary+Enter").flags(write),
            CommandSpec::new("workspace.next", "Next pane").gesture("F6"),
            CommandSpec::new("workspace.previous", "Previous pane").gesture("Shift+F6"),
        ] {
            register(registry, cx, spec).unwrap();
        }
    }

    // C#: CommandRegistryTests.Every_registered_gesture_is_unique_and_not_reserved.
    #[gpui::test]
    fn every_registered_gesture_is_unique_and_not_reserved(cx: &mut TestAppContext) {
        for os in OsFamily::ALL {
            let registry = registry(cx, os);
            full(&registry, cx);
            registry.read_with(cx, |registry, _| {
                let chords: Vec<Chord> =
                    registry.all().iter().filter_map(|command| command.gesture()).map(|g| g.chord(os)).collect();
                let distinct: std::collections::HashSet<&Chord> = chords.iter().collect();
                assert_eq!(chords.len(), distinct.len());
                for (reserved, _) in CommandRegistry::reserved() {
                    assert!(!chords.contains(&reserved.chord(os)));
                }
            });
        }
    }

    // C#: CommandRegistryTests.A_duplicate_gesture_is_rejected.
    #[gpui::test]
    fn a_duplicate_gesture_is_rejected(cx: &mut TestAppContext) {
        let registry = registry(cx, OsFamily::Windows);
        register(&registry, cx, CommandSpec::new("a", "Refresh").gesture("F5")).unwrap();
        let error = register(&registry, cx, CommandSpec::new("b", "Reload").gesture("F5")).unwrap_err();
        assert!(error.to_string().contains("'a'"), "{error}");
        // Primary and Control are the same chord on Windows and Linux.
        register(&registry, cx, CommandSpec::new("c", "Fetch").gesture("Primary+Shift+F")).unwrap();
        assert!(register(&registry, cx, CommandSpec::new("d", "Find").gesture("Control+Shift+F")).is_err());
        let reserved = register(&registry, cx, CommandSpec::new("e", "Copy").gesture("Primary+C")).unwrap_err();
        assert_eq!(reserved.to_string(), "Gesture Ctrl+C of 'e' is reserved for Copy.");
        let again = register(&registry, cx, CommandSpec::new("a", "Again")).unwrap_err();
        assert_eq!(again.to_string(), "Command 'a' is already registered.");
        assert!(register(&registry, cx, CommandSpec::new("f", "Bad").gesture("Hyper+F")).is_err());
    }

    // C#: CommandRegistryTests.Duplicate_access_keys_in_one_scope_are_rejected.
    #[gpui::test]
    fn duplicate_access_keys_in_one_scope_are_rejected(cx: &mut TestAppContext) {
        // Inconsistency 8: Changes, Commit, Cancel and Clone all used Alt+C in R32.
        let registry = registry(cx, OsFamily::Windows);
        register(&registry, cx, CommandSpec::new("changes", "Changes").access_key('C')).unwrap();
        assert!(register(&registry, cx, CommandSpec::new("commit", "Commit").access_key('C')).is_err());
        register(&registry, cx, CommandSpec::new("clone", "Clone…").access_key('C').access_scope("repositories"))
            .unwrap();
        registry.read_with(cx, |registry, _| {
            assert_eq!(registry.access_text("clone"), "_Clone…");
            assert_eq!(registry.access_text("changes"), "_Changes");
        });
        // The key must occur in the label, and a label without a key escapes its underscores.
        assert!(register(&registry, cx, CommandSpec::new("x", "Fetch").access_key('Z')).is_err());
        register(&registry, cx, CommandSpec::new("y", "Open_file")).unwrap();
        registry.read_with(cx, |registry, _| assert_eq!(registry.access_text("y"), "Open__file"));
    }

    // C#: CommandRegistryTests.Gestures_use_Ctrl_on_Windows_and_Linux_and_Cmd_on_macOS (the registry half).
    #[gpui::test]
    fn the_registry_finds_the_command_of_a_chord_on_its_os(cx: &mut TestAppContext) {
        let mac = registry(cx, OsFamily::MacOs);
        full(&mac, cx);
        mac.read_with(cx, |registry, _| {
            let cmd = Keystroke::parse_with_os("shift-cmd-f", OperatingSystem::Mac).unwrap();
            assert_eq!(id_of(registry.find_by_keystroke(&cmd)).as_deref(), Some("repository.fetch"));
            let ctrl = Keystroke::parse_with_os("ctrl-shift-f", OperatingSystem::Mac).unwrap();
            assert!(registry.find_by_keystroke(&ctrl).is_none());
            let text = registry.command("repository.fetch").gesture_text().map(|text| text.to_string());
            assert_eq!(text.as_deref(), Some("⇧⌘F"));
            // Primary+Enter (the composer's Commit) is Cmd+Enter on the Mac, and Ctrl+Enter is not it there.
            let commit = Keystroke::parse_with_os("cmd-enter", OperatingSystem::Mac).unwrap();
            assert_eq!(id_of(registry.find_by_keystroke(&commit)).as_deref(), Some("changes.commit"));
            let ctrl_commit = Keystroke::parse_with_os("ctrl-enter", OperatingSystem::Mac).unwrap();
            assert!(registry.find_by_keystroke(&ctrl_commit).is_none());
            let text = registry.command("changes.commit").gesture_text().map(|text| text.to_string());
            assert_eq!(text.as_deref(), Some("⌘↩"));
        });
        let windows = registry(cx, OsFamily::Windows);
        full(&windows, cx);
        windows.read_with(cx, |registry, _| {
            let ctrl = Keystroke::parse_with_os("ctrl-1", OperatingSystem::Windows).unwrap();
            assert_eq!(id_of(registry.find_by_keystroke(&ctrl)).as_deref(), Some("workspace.changes"));
            let meta = Keystroke::parse_with_os("cmd-1", OperatingSystem::Windows).unwrap();
            assert!(registry.find_by_keystroke(&meta).is_none());
        });
    }

    // C#: CommandRegistryTests.Unimplemented_commands_are_disabled_with_a_tooltip_and_writes_wait_for_running_ones.
    #[gpui::test]
    fn unimplemented_commands_are_disabled_with_a_tooltip_and_writes_wait_for_running_ones(cx: &mut TestAppContext) {
        let registry = registry(cx, OsFamily::Windows);
        full(&registry, cx);
        let writing = Rc::new(Cell::new(false));
        let open = Rc::new(Cell::new(true));
        registry.update(cx, |registry, cx| {
            let (open, writing) = (open.clone(), writing.clone());
            let writing = move |_, _: &App| writing.get().then_some(WAIT_FOR_WRITE);
            registry.set_context(move |_| open.get(), writing, cx);
        });
        registry.read_with(cx, |registry, _| {
            let push = registry.command("repository.push");
            assert!(!push.is_enabled());
            assert_eq!(push.tooltip().as_ref(), NOT_AVAILABLE);
        });

        registry.update(cx, |registry, cx| registry.set_handler("repository.push", CommandHandler::new(|_, _| {}), cx));
        registry.read_with(cx, |registry, _| {
            let push = registry.command("repository.push");
            assert!(push.is_enabled());
            assert_eq!(push.tooltip().as_ref(), "Push this branch (Ctrl+Shift+P)");
        });

        writing.set(true);
        registry.update(cx, |registry, cx| registry.refresh_all(cx));
        registry.read_with(cx, |registry, _| {
            let push = registry.command("repository.push");
            assert!(!push.is_enabled());
            assert_eq!(push.tooltip().as_ref(), "Wait for the running Git operation to finish");
        });

        open.set(false);
        writing.set(false);
        registry.update(cx, |registry, cx| registry.refresh_all(cx));
        registry.read_with(cx, |registry, _| {
            assert_eq!(registry.command("repository.push").tooltip().as_ref(), "Open a repository first");
        });
    }

    #[gpui::test]
    fn a_handler_condition_and_reason_decide_the_tooltip(cx: &mut TestAppContext) {
        let registry = registry(cx, OsFamily::Windows);
        let spec = CommandSpec::new("x", "Stage all").description("Stage every change").gesture("Primary+Shift+S");
        register(&registry, cx, spec).unwrap();
        let ready = Rc::new(Cell::new(false));
        registry.update(cx, |registry, cx| {
            let (when, reason) = (ready.clone(), ready.clone());
            let handler = CommandHandler::new(|_, _| {})
                .when(move |_| when.get())
                .disabled_reason(move |_| (!reason.get()).then(|| "Nothing to stage".to_string()));
            registry.set_handler("x", handler, cx);
        });
        registry.read_with(cx, |registry, _| assert_eq!(registry.command("x").tooltip().as_ref(), "Nothing to stage"));
        ready.set(true);
        registry.update(cx, |registry, cx| registry.refresh("x", cx));
        registry.read_with(cx, |registry, _| {
            assert!(registry.command("x").is_enabled());
            assert_eq!(registry.command("x").tooltip().as_ref(), "Stage every change (Ctrl+Shift+S)");
        });
        // Label and description feed the tooltip; the description defaults to the label without its ellipsis.
        registry.update(cx, |registry, cx| registry.set_description("x", "Stage all files", cx));
        registry.read_with(cx, |registry, _| assert!(registry.command("x").tooltip().starts_with("Stage all files")));
        register(&registry, cx, CommandSpec::new("y", "New worktree…")).unwrap();
        registry.read_with(cx, |registry, _| assert_eq!(registry.command("y").description().as_ref(), "New worktree"));
    }

    #[gpui::test]
    fn changing_a_command_notifies_the_registry(cx: &mut TestAppContext) {
        let registry = registry(cx, OsFamily::Windows);
        register(&registry, cx, CommandSpec::new("x", "Push")).unwrap();
        let notified = Rc::new(Cell::new(0));
        let counter = notified.clone();
        let _subscription = cx.update(|cx| cx.observe(&registry, move |_, _| counter.set(counter.get() + 1)));
        registry.update(cx, |registry, cx| registry.set_label("x", "Publish…", cx));
        cx.run_until_parked();
        assert_eq!(notified.get(), 1);
        // Unchanged: no notification.
        registry.update(cx, |registry, cx| registry.set_label("x", "Publish…", cx));
        cx.run_until_parked();
        assert_eq!(notified.get(), 1);
        registry.update(cx, |registry, cx| registry.set_visible("x", false, cx));
        cx.run_until_parked();
        assert_eq!(notified.get(), 2);
        registry.read_with(cx, |registry, _| {
            assert_eq!(registry.command("x").label().as_ref(), "Publish…");
            assert!(!registry.command("x").is_visible());
        });
    }

    #[gpui::test]
    fn executing_runs_the_handler_only_when_the_command_can_execute(cx: &mut TestAppContext) {
        let registry = registry(cx, OsFamily::Windows);
        register(&registry, cx, CommandSpec::new("x", "Push").gesture("F5")).unwrap();
        let (_, cx) = cx.add_window_view(|_, _| gpui::Empty);
        // No handler yet.
        cx.update(|window, cx| {
            assert!(!CommandRegistry::execute(&registry, "x", window, cx));
            assert!(!CommandRegistry::execute(&registry, "unknown", window, cx));
        });
        let ran = Rc::new(Cell::new(0));
        let counter = ran.clone();
        registry.update(cx, |registry, cx| {
            registry.set_handler("x", CommandHandler::new(move |_, _| counter.set(counter.get() + 1)), cx)
        });
        let f5 = Keystroke::parse_with_os("f5", OperatingSystem::Windows).unwrap();
        let plain = Keystroke::parse_with_os("a", OperatingSystem::Windows).unwrap();
        cx.update(|window, cx| {
            assert!(CommandRegistry::execute(&registry, "x", window, cx));
            assert!(CommandRegistry::dispatch_keystroke(&registry, &f5, window, cx));
            assert!(!CommandRegistry::dispatch_keystroke(&registry, &plain, window, cx));
        });
        assert_eq!(ran.get(), 2);
    }

    // C#: CommandRegistryTests.Handler_failures_go_to_the_error_sink.
    #[gpui::test]
    fn handler_failures_go_to_the_error_sink(cx: &mut TestAppContext) {
        let registry = registry(cx, OsFamily::Windows);
        register(&registry, cx, CommandSpec::new("x", "Fail")).unwrap();
        registry.update(cx, |registry, cx| {
            registry.set_handler("x", CommandHandler::fallible(|_, _| Err(anyhow!("locked"))), cx)
        });
        let reported: Rc<RefCell<Vec<(String, String)>>> = Rc::default();
        let sink = reported.clone();
        let _subscription = cx.update(|cx| {
            cx.subscribe(&registry, move |_, event: &CommandFailed, _| {
                sink.borrow_mut().push((event.id.to_string(), event.error.to_string()));
            })
        });
        let (_, cx) = cx.add_window_view(|_, _| gpui::Empty);
        let ok = cx.update(|window, cx| CommandRegistry::execute(&registry, "x", window, cx));
        assert!(!ok);
        assert_eq!(*reported.borrow(), vec![("x".to_string(), "locked".to_string())]);
    }
}
