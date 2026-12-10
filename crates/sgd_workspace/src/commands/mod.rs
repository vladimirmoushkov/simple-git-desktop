//! App commands: one definition per action (label, gesture per OS, enabled state, tooltip). Port of
//! `Commands/AppCommand.cs`, `CommandRegistry.cs` and `Gesture.cs`; the `*Commands.cs` registration files come with
//! their workflows.

mod app_command;
mod command_registry;
mod gesture;

pub use app_command::{AppCommand, CommandHandler, NOT_AVAILABLE};
pub use command_registry::{CommandFailed, CommandFlags, CommandRegistry, CommandSpec};
pub use gesture::{Chord, Gesture, GestureModifiers};
