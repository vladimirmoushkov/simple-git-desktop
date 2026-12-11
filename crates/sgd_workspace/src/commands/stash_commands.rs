//! Port of `Commands/StashCommands.cs`: make a stash from the checkout's changes, and apply or delete the open one.
//! Handlers: `StashActions`. "Stash changes…" keeps the changes area's id.

use anyhow::Result;

use super::{CommandFlags, CommandRegistry, CommandSpec};

pub const STASH: &str = "changes.stash";
pub const APPLY: &str = "stash.apply";
pub const APPLY_AND_DELETE: &str = "stash.applyAndDelete";
pub const DELETE: &str = "stash.delete";

pub fn register(registry: &mut CommandRegistry) -> Result<()> {
    registry.register(
        CommandSpec::new(STASH, "Stash changes…")
            .description("Put this checkout's changes aside in a stash")
            .gesture("Primary+Shift+S")
            .icon("IconArchive")
            .flags(CommandFlags::WRITE),
    )?;
    registry.register(
        CommandSpec::new(APPLY, "Apply")
            .description("Apply this stash's changes to the checkout and keep the stash")
            .flags(CommandFlags::WRITE),
    )?;
    registry.register(
        CommandSpec::new(APPLY_AND_DELETE, "Apply and delete")
            .description("Apply this stash's changes, then delete it if they applied without conflicts")
            .flags(CommandFlags::WRITE),
    )?;
    registry.register(
        CommandSpec::new(DELETE, "Delete")
            .description("Delete this stash (asks first)")
            .icon("IconDelete")
            .flags(CommandFlags::WRITE),
    )?;
    Ok(())
}
