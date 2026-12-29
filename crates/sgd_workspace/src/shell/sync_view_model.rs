//! Port of `Shell/SyncViewModel.cs`: the sync button: the verb (Fetch, Pull, Push, Publish, Resolve, Add remote…), its
//! counts and accessible summary, and the state of the menu items, computed by `SyncRules` from the checkout's status
//! and the repository's remotes. The primary segment runs the command of the current verb and shows the commits card on
//! hover and keyboard focus (`SyncCardViewModel`); the chevron segment, Down / Alt+Down on the primary segment and
//! `repository.showSyncMenu` open the menu (no hold-to-open timing).
//!
//! Deviations: it is a plain struct inside `TitleBarViewModel`, not an entity, and its state is a shared cell
//! (`SyncCell`), because the commands' `when` closures read it while the registry is leased (reading an entity there
//! panics). C#'s handler of the primary segment reads the registry; here `CommandHandler::delegating` has the registry
//! resolve the verb's command. `apply` changes the commands' labels and descriptions on the registry entity.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{App, Entity, SharedString};

use crate::commands::{CommandHandler, CommandRegistry, changes_commands, repository_commands, workspace_commands};
use crate::header::{SyncRules, SyncState, SyncVerb};
use crate::workflow::WorkspaceSession;

/// The settings area's "Add remote…" command (`SettingsCommands.ConfigureRemote`); registered when the settings
/// feature is ported (until then the Configure verb's primary segment stays disabled).
pub const CONFIGURE_REMOTE: &str = "settings.configureRemote";

/// The state the commands read.
pub type SyncCell = Rc<RefCell<SyncState>>;

/// C#: `SyncViewModel`.
pub struct SyncViewModel {
    state: SyncCell,
}

impl Default for SyncViewModel {
    fn default() -> Self {
        Self::new()
    }
}

impl SyncViewModel {
    pub fn new() -> Self {
        Self { state: Rc::new(RefCell::new(SyncState::hidden())) }
    }

    /// The shared state (clone it into a command's closures).
    pub fn cell(&self) -> SyncCell {
        self.state.clone()
    }

    pub fn state(&self) -> SyncState {
        self.state.borrow().clone()
    }

    pub fn verb(&self) -> SyncVerb {
        self.state.borrow().verb
    }

    pub fn is_visible(&self) -> bool {
        self.state.borrow().is_visible()
    }

    /// "Rewrite remote branch…" applies (inconsistency 1 corrected).
    pub fn can_rewrite_remote(&self) -> bool {
        self.state.borrow().can_rewrite()
    }

    /// Menu items in order (`None` is a separator).
    pub fn menu_items() -> [Option<&'static str>; 6] {
        [
            Some(repository_commands::FETCH),
            Some(repository_commands::PULL),
            Some(repository_commands::PUSH),
            Some(repository_commands::DOWNLOAD_LFS),
            None,
            Some(repository_commands::REWRITE_REMOTE),
        ]
    }

    /// The command the primary segment runs for `state`'s verb, or `None` (hidden or pending).
    pub fn verb_command(state: &SyncState) -> Option<&'static str> {
        match state.verb {
            SyncVerb::Fetch => Some(repository_commands::FETCH),
            SyncVerb::Pull => Some(repository_commands::PULL),
            SyncVerb::Push | SyncVerb::Publish => Some(repository_commands::PUSH),
            SyncVerb::Resolve => Some(changes_commands::SHOW_CONFLICTS),
            SyncVerb::Continue => Some(workspace_commands::OPEN_TERMINAL),
            SyncVerb::Diverged => Some(repository_commands::RESOLVE_DIVERGED),
            SyncVerb::Commit => Some(changes_commands::COMMIT),
            SyncVerb::Configure => Some(CONFIGURE_REMOTE),
            _ => None,
        }
    }

    /// The primary segment's command handler (C#: the one the constructor sets).
    pub fn primary_handler(cell: SyncCell) -> CommandHandler {
        let reason = cell.clone();
        CommandHandler::delegating(move |_| Self::verb_command(&cell.borrow()).map(SharedString::from)).disabled_reason(
            move |_| (reason.borrow().verb == SyncVerb::Pending).then(|| SyncRules::READING_REMOTES.to_string()),
        )
    }

    /// Computes the state of `session` (`remotes`: `None` while the repository's remotes are being read).
    pub fn compute(session: Option<&WorkspaceSession>, remotes: Option<&[String]>) -> SyncState {
        SyncRules::compute(
            session.map(|session| &session.status),
            session.is_some_and(|session| !session.location.is_bare),
            remotes,
        )
    }

    /// Shows a computed state (also used by the renders to show every verb). Returns whether it changed.
    pub fn apply(&mut self, state: SyncState, commands: &Entity<CommandRegistry>, cx: &mut App) -> bool {
        if *self.state.borrow() == state {
            return false;
        }
        *self.state.borrow_mut() = state.clone();
        commands.update(cx, |commands, cx| {
            commands.set_label(repository_commands::SYNC_PRIMARY, &state.label, cx);
            commands.set_description(repository_commands::SYNC_PRIMARY, &state.tooltip, cx);
            commands.set_label(repository_commands::PUSH, if state.push_publishes { "Publish…" } else { "Push" }, cx);
            commands.set_description(
                repository_commands::PUSH,
                if state.push_publishes {
                    "Publish this branch to a remote and track it"
                } else {
                    "Push this branch to its upstream"
                },
                cx,
            );
            commands.set_description(repository_commands::FETCH, &state.fetch_description, cx);
            commands.refresh_all(cx);
        });
        true
    }
}
