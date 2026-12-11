//! Port of `Commands/CherryPickCommands.cs`: cherry-pick (from History of another branch), the stopped cherry-pick's
//! banner, and the conflict tools under the Changes lists.

use anyhow::Result;

use super::{CommandFlags, CommandRegistry, CommandSpec, history_commands};
use crate::workflow::CherryPickRules;

/// "Cherry-pick 2 commits to feature/x…": the History menu, the selection bar and Ctrl+Shift+C (⇧⌘C).
pub const START: &str = "history.cherryPick";
pub const CONTINUE: &str = "cherryPick.continue";
pub const SKIP: &str = "cherryPick.skip";
pub const ABORT: &str = "cherryPick.abort";

/// Conflict tools (for the selected conflicted file): keep this checkout's version, or the other side's.
pub const USE_OURS: &str = "conflict.useOurs";
pub const USE_THEIRS: &str = "conflict.useTheirs";
pub const MARK_RESOLVED: &str = "conflict.markResolved";

pub fn register(registry: &mut CommandRegistry) -> Result<()> {
    let write = CommandFlags::WRITE;
    // Ctrl+Shift+P (the mockup's) is Push; C is for cherry-pick and free on every OS.
    registry.register(
        CommandSpec::new(START, "Cherry-pick…")
            .description(CherryPickRules::DESCRIPTION)
            .gesture("Primary+Shift+C")
            .icon("IconCommit")
            .flags(write)
            .access_key('C')
            .access_scope(history_commands::MENU_SCOPE),
    )?;
    registry.register(
        CommandSpec::new(CONTINUE, "Continue")
            .description("Commit the resolved commit and pick the rest (git cherry-pick --continue)")
            .flags(write),
    )?;
    registry.register(
        CommandSpec::new(SKIP, "Skip this commit")
            .description("Leave this commit out and pick the rest (git cherry-pick --skip)")
            .flags(write),
    )?;
    registry.register(
        CommandSpec::new(ABORT, "Abort…")
            .description("Stop the cherry-pick and return the branch to where it was (git cherry-pick --abort)")
            .flags(write),
    )?;
    registry.register(
        CommandSpec::new(USE_OURS, "Use this checkout's version")
            .description("Resolve the conflict with this checkout's version and stage it")
            .flags(write),
    )?;
    registry.register(
        CommandSpec::new(USE_THEIRS, "Use the other side's version")
            .description("Resolve the conflict with the other side's version and stage it")
            .flags(write),
    )?;
    registry.register(
        CommandSpec::new(MARK_RESOLVED, "Mark resolved and stage")
            .description("Stage the file as it is now: the conflict is resolved")
            .icon("IconPlus")
            .flags(write),
    )?;
    Ok(())
}
