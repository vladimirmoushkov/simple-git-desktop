//! App commands: one definition per action (label, gesture per OS, enabled state, tooltip). Port of
//! `Commands/AppCommand.cs`, `CommandRegistry.cs` and `Gesture.cs`, and the registration files `WorkspaceCommands.cs`,
//! `ChangesCommands.cs`, `StashCommands.cs`, `SubmoduleCommands.cs`, `HistoryCommands.cs`, `RepositoryCommands.cs` and
//! `SettingsCommands.cs` (ids as constants, `register`).

mod app_command;
pub mod changes_commands;
pub mod cherry_pick_commands;
mod command_registry;
mod gesture;
pub mod history_commands;
pub mod merge_commands;
pub mod repository_commands;
pub mod settings_commands;
pub mod stash_commands;
pub mod submodule_commands;
pub mod workspace_commands;

pub use app_command::{AppCommand, CommandHandler, NOT_AVAILABLE};
pub use command_registry::{CommandFailed, CommandFlags, CommandRegistry, CommandSpec};
pub use gesture::{Chord, Gesture, GestureModifiers};

/// Registers every command the shell knows (C#: the `*Commands.Register` calls in `ShellViewModel`).
pub fn register_all(registry: &mut CommandRegistry) -> anyhow::Result<()> {
    workspace_commands::register(registry)?;
    repository_commands::register(registry)?;
    settings_commands::register(registry)?;
    changes_commands::register(registry)?;
    stash_commands::register(registry)?;
    submodule_commands::register(registry)?;
    history_commands::register(registry)?;
    cherry_pick_commands::register(registry)?;
    merge_commands::register(registry)?;
    Ok(())
}
