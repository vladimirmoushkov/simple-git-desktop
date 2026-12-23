//! The commands of a merge in progress (the band under the status row).

use anyhow::Result;

use super::{CommandFlags, CommandRegistry, CommandSpec};

pub const ABORT: &str = "merge.abort";

pub fn register(registry: &mut CommandRegistry) -> Result<()> {
    registry.register(
        CommandSpec::new(ABORT, "Abort…")
            .description("Stop the merge and put the files back as they were before it (git merge --abort)")
            .flags(CommandFlags::WRITE),
    )?;
    Ok(())
}
