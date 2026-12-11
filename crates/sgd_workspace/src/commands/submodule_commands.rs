//! Port of `Commands/SubmoduleCommands.cs`.
//!
//! Submodules as sub-repositories: open one (and go back to its superproject), initialize, check out the recorded or the
//! latest commit, stage the new commit, copy the URL from `.gitmodules`, and add or remove one. Handlers:
//! `SubmoduleActions`. A command acts on the submodule the comparison area shows; a view that has a list row in hand
//! calls the entity's methods with that row's entry instead (C#: the command's parameter).

use anyhow::Result;

use super::{CommandFlags, CommandRegistry, CommandSpec};

pub const OPEN: &str = "submodules.open";
pub const BACK_TO_SUPERPROJECT: &str = "submodules.back";
pub const INITIALIZE: &str = "submodules.initialize";
pub const INITIALIZE_ALL: &str = "submodules.initializeAll";
pub const UPDATE_ALL: &str = "submodules.updateAll";
pub const CHECK_OUT_RECORDED: &str = "submodules.checkOutRecorded";
pub const PULL_LATEST: &str = "submodules.pullLatest";
pub const STAGE_POINTER: &str = "submodules.stagePointer";
pub const SYNC_URL: &str = "submodules.syncUrl";
pub const ADD: &str = "submodules.add";
pub const REMOVE: &str = "submodules.remove";

/// Every submodule command, for refreshing them together.
pub const ALL: [&str; 11] = [
    OPEN,
    BACK_TO_SUPERPROJECT,
    INITIALIZE,
    INITIALIZE_ALL,
    UPDATE_ALL,
    CHECK_OUT_RECORDED,
    PULL_LATEST,
    STAGE_POINTER,
    SYNC_URL,
    ADD,
    REMOVE,
];

pub fn register(registry: &mut CommandRegistry) -> Result<()> {
    let write = CommandFlags::WRITE;
    registry.register(
        CommandSpec::new(OPEN, "Open")
            .description("Open the submodule as a repository: Changes, History, branches and sync act on it")
            .icon("IconRepository")
            .flags(write),
    )?;
    registry.register(
        CommandSpec::new(BACK_TO_SUPERPROJECT, "Back")
            .description("Open the superproject this submodule belongs to")
            .icon("IconChevronLeft")
            .flags(write),
    )?;
    registry.register(
        CommandSpec::new(INITIALIZE, "Initialize")
            .description("Clone the submodule and check out the commit the superproject records")
            .flags(write),
    )?;
    registry.register(
        CommandSpec::new(INITIALIZE_ALL, "Initialize all")
            .description("Clone every submodule that is not initialized and check out its recorded commit")
            .flags(write),
    )?;
    registry.register(
        CommandSpec::new(UPDATE_ALL, "Update all")
            .description("Check out the commit the superproject records in every initialized submodule")
            .flags(write),
    )?;
    registry.register(
        CommandSpec::new(CHECK_OUT_RECORDED, "Check out recorded")
            .description("Check out the commit the superproject records in this submodule")
            .flags(write),
    )?;
    registry.register(
        CommandSpec::new(PULL_LATEST, "Pull latest")
            .description("Fetch the submodule and check out the latest commit of the branch it follows")
            .flags(write),
    )?;
    registry.register(
        CommandSpec::new(STAGE_POINTER, "Stage the new pointer")
            .description("Stage the submodule's checked-out commit, so the next commit records it")
            .icon("IconPlus")
            .flags(write),
    )?;
    registry.register(
        CommandSpec::new(SYNC_URL, "Sync URL")
            .description("Copy the submodule's URL from .gitmodules into this repository's configuration")
            .flags(write),
    )?;
    registry.register(
        CommandSpec::new(ADD, "Add submodule…")
            .description("Clone a repository into a folder of this checkout as a submodule (staged, ready to commit)")
            .icon("IconPlus")
            .flags(write),
    )?;
    registry.register(
        CommandSpec::new(REMOVE, "Remove submodule…")
            .description("Remove the submodule from this checkout and stage the removal (asks first)")
            .icon("IconDelete")
            .flags(write),
    )?;
    Ok(())
}
