//! Port of `Commands/ChangesCommands.cs`: staging, the Changes selection, the composer.

use anyhow::Result;

use super::{CommandFlags, CommandRegistry, CommandSpec};

pub const STAGE_ALL: &str = "changes.stageAll";
pub const UNSTAGE_ALL: &str = "changes.unstageAll";
pub const STAGE_SELECTED: &str = "changes.stageSelected";
pub const UNSTAGE_SELECTED: &str = "changes.unstageSelected";
/// "Delete file…" for new files, "Discard changes…" otherwise: asks, keeps a copy in the stash list and offers Undo.
/// The Delete key in the lists runs it.
pub const DISCARD_SELECTED: &str = "changes.discardSelected";
/// The row's own button: stages that one file.
pub const STAGE_FILE: &str = "changes.stageFile";
/// The row's own button: unstages that one file.
pub const UNSTAGE_FILE: &str = "changes.unstageFile";
pub const SELECT_ALL: &str = "changes.selectAll";
pub const INVERT_SELECTION: &str = "changes.invertSelection";
pub const CLEAR_SELECTION: &str = "changes.clearSelection";
pub const COMMIT: &str = "changes.commit";
pub const EXPAND_EDITOR: &str = "changes.expandEditor";
pub const CHOOSE_IDENTITY: &str = "changes.chooseIdentity";
pub const UNDO_LAST_COMMIT: &str = "changes.undoLastCommit";
/// A single changed line under a number click or context menu.
pub const STAGE_LINE: &str = "changes.stageLine";
pub const UNSTAGE_LINE: &str = "changes.unstageLine";
/// The lines picked in the comparison of an unstaged file (Enter in the comparison).
pub const STAGE_LINES: &str = "changes.stageLines";
/// The lines picked in the comparison of a staged file (Enter in the comparison).
pub const UNSTAGE_LINES: &str = "changes.unstageLines";
/// The comparison's hunk under the pointer, at the keyboard's line or where its menu opened.
pub const STAGE_HUNK: &str = "changes.stageHunk";
pub const UNSTAGE_HUNK: &str = "changes.unstageHunk";
/// Unpicks the comparison's lines (Esc in the comparison).
pub const CLEAR_LINES: &str = "changes.clearLines";
/// The Changes lists, at the first file in conflict ("Resolve" in the header).
pub const SHOW_CONFLICTS: &str = "changes.showConflicts";

pub fn register(registry: &mut CommandRegistry) -> Result<()> {
    let (write, needs) = (CommandFlags::WRITE, CommandFlags::NEEDS_WORKSPACE);
    registry
        .register(CommandSpec::new(SHOW_CONFLICTS, "Show the files in conflict").icon("IconWarning").flags(needs))?;
    registry.register(
        CommandSpec::new(STAGE_ALL, "Stage all")
            .description("Stage all")
            .icon("IconPlus")
            .flags(write | CommandFlags::STAGES),
    )?;
    registry.register(
        CommandSpec::new(UNSTAGE_ALL, "Unstage all")
            .description("Unstage all")
            .icon("IconMinus")
            .flags(write | CommandFlags::STAGES),
    )?;
    registry.register(
        CommandSpec::new(STAGE_SELECTED, "Stage selected files")
            .description("Stage the selected files")
            .icon("IconPlus")
            .flags(write | CommandFlags::STAGES)
            .access_key('S')
            .access_scope("changes-menu"),
    )?;
    registry.register(
        CommandSpec::new(UNSTAGE_SELECTED, "Unstage selected files")
            .description("Unstage the selected files")
            .icon("IconMinus")
            .flags(write | CommandFlags::STAGES)
            .access_key('U')
            .access_scope("changes-menu"),
    )?;
    registry.register(
        CommandSpec::new(DISCARD_SELECTED, "Discard changes…")
            .description("Throw the selected changes away (asks first)")
            .icon("IconDelete")
            .flags(write)
            .access_key('D')
            .access_scope("changes-menu"),
    )?;
    registry.register(
        CommandSpec::new(STAGE_FILE, "Stage")
            .description("Stage this file")
            .icon("IconPlus")
            .flags(write | CommandFlags::STAGES),
    )?;
    registry.register(
        CommandSpec::new(UNSTAGE_FILE, "Unstage")
            .description("Unstage this file")
            .icon("IconMinus")
            .flags(write | CommandFlags::STAGES),
    )?;
    registry.register(
        CommandSpec::new(SELECT_ALL, "Select all")
            .description("Select every file in this section")
            .icon("IconSelectAll")
            .flags(needs),
    )?;
    registry.register(CommandSpec::new(INVERT_SELECTION, "Invert selection").icon("IconInvert").flags(needs))?;
    registry.register(CommandSpec::new(CLEAR_SELECTION, "Clear selection").icon("IconClose").flags(needs))?;
    registry.register(
        CommandSpec::new(COMMIT, "Commit")
            .description("Commit the staged files")
            .gesture("Primary+Enter")
            .flags(write | CommandFlags::COMMITS)
            .access_key('m')
            .access_scope("composer"),
    )?;
    registry.register(CommandSpec::new(EXPAND_EDITOR, "Expand the commit editor").icon("IconExpand").flags(needs))?;
    registry.register(
        CommandSpec::new(CHOOSE_IDENTITY, "Commit identity")
            .description("Choose the commit identity")
            .icon("IconUser")
            .flags(needs),
    )?;
    registry
        .register(CommandSpec::new(UNDO_LAST_COMMIT, "Undo the latest local commit").icon("IconUndo").flags(write))?;
    // Line staging: Space, Enter and Esc in the comparison are its keys (reserved for lists and dialogs elsewhere, so
    // the comparison handles them itself and the descriptions name them).
    registry.register(
        CommandSpec::new(STAGE_LINE, "Stage line")
            .description("Stage just this line and leave other selected lines for later")
            .icon("IconPlus")
            .flags(write | CommandFlags::STAGES),
    )?;
    registry.register(
        CommandSpec::new(UNSTAGE_LINE, "Unstage line")
            .description("Unstage just this line and leave other selected lines for later")
            .icon("IconMinus")
            .flags(write | CommandFlags::STAGES),
    )?;
    registry.register(
        CommandSpec::new(STAGE_LINES, "Stage selected lines")
            .description("Stage the lines selected in the comparison (Enter)")
            .icon("IconPlus")
            .flags(write | CommandFlags::STAGES),
    )?;
    registry.register(
        CommandSpec::new(UNSTAGE_LINES, "Unstage selected lines")
            .description("Unstage the lines selected in the comparison (Enter)")
            .icon("IconMinus")
            .flags(write | CommandFlags::STAGES),
    )?;
    registry.register(
        CommandSpec::new(STAGE_HUNK, "Stage hunk")
            .description("Stage every change of this hunk")
            .icon("IconPlus")
            .flags(write | CommandFlags::STAGES),
    )?;
    registry.register(
        CommandSpec::new(UNSTAGE_HUNK, "Unstage hunk")
            .description("Unstage every change of this hunk")
            .icon("IconMinus")
            .flags(write | CommandFlags::STAGES),
    )?;
    registry.register(
        CommandSpec::new(CLEAR_LINES, "Clear line selection")
            .description("Deselect the lines selected in the comparison (Esc)")
            .icon("IconClose")
            .flags(needs),
    )?;
    Ok(())
}
