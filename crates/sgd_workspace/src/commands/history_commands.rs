//! Port of `Commands/HistoryCommands.cs`: History's commit and paging commands and the comparison's commands.

use anyhow::Result;

use super::{CommandFlags, CommandRegistry, CommandSpec};

pub const COPY_COMMIT_ID: &str = "history.copyCommitId";
pub const COPY_SHOWN_COMMIT_ID: &str = "history.copyShownCommitId";
pub const COPY_COMMIT_MESSAGE: &str = "history.copyCommitMessage";
pub const COPY_COMMIT_DETAILS: &str = "history.copyCommitDetails";
pub const NEWER_COMMITS: &str = "history.newer";
pub const OLDER_COMMITS: &str = "history.older";
pub const SEARCH: &str = "history.search";
pub const CLEAR_SEARCH: &str = "history.clearSearch";
pub const SHOW_ALL_COMMITS: &str = "history.showAllCommits";
pub const UNDO_COMMIT: &str = "history.undoCommit";
pub const SQUASH_COMMITS: &str = "history.squash";

// The comparison's commands (both tabs).
pub const FIND: &str = "comparison.find";
pub const FIND_PREVIOUS: &str = "comparison.findPrevious";
pub const PREVIOUS_CHANGE: &str = "comparison.previousChange";
pub const NEXT_CHANGE: &str = "comparison.nextChange";
pub const REVEAL_FILE: &str = "comparison.revealFile";
pub const OPEN_FILE_EXTERNALLY: &str = "comparison.openExternally";
pub const OPEN_IN_EDITOR: &str = "comparison.openInEditor";
pub const OPEN_TERMINAL_HERE: &str = "comparison.openTerminalHere";
pub const FILE_HISTORY: &str = "comparison.fileHistory";
pub const COPY_PATH: &str = "comparison.copyPath";
pub const COPY_RELATIVE_PATH: &str = "comparison.copyRelativePath";
pub const EXPORT_PATCH: &str = "comparison.exportPatch";
pub const BLAME: &str = "comparison.blame";

/// The commit list's context menu (access keys are unique within it).
pub const MENU_SCOPE: &str = "history-menu";

pub fn register(registry: &mut CommandRegistry) -> Result<()> {
    let (write, needs) = (CommandFlags::WRITE, CommandFlags::NEEDS_WORKSPACE);
    registry.register(
        CommandSpec::new(COPY_COMMIT_ID, "Copy commit ID")
            .description("Copy the selected commit IDs in history order")
            .icon("IconCopy")
            .flags(needs)
            .access_key('D')
            .access_scope(MENU_SCOPE),
    )?;
    registry.register(
        CommandSpec::new(COPY_SHOWN_COMMIT_ID, "Copy commit ID")
            .description("Copy this commit's full ID")
            .icon("IconCopy")
            .flags(needs),
    )?;
    registry.register(
        CommandSpec::new(COPY_COMMIT_MESSAGE, "Copy commit message")
            .description("Copy the selected commit messages in history order")
            .icon("IconCopy")
            .flags(needs)
            .access_key('g')
            .access_scope(MENU_SCOPE),
    )?;
    registry.register(
        CommandSpec::new(COPY_COMMIT_DETAILS, "Copy commit details")
            .description("Copy the ID, author, date and subject of this commit")
            .icon("IconCopy")
            .flags(needs)
            .access_key('t')
            .access_scope(MENU_SCOPE),
    )?;
    registry.register(
        CommandSpec::new(NEWER_COMMITS, "Newer commits")
            .description("Show the previous page of newer commits")
            .icon("IconChevronLeft")
            .flags(needs),
    )?;
    registry.register(
        CommandSpec::new(OLDER_COMMITS, "Older commits")
            .description("Show the next page of older commits")
            .icon("IconChevronRight")
            .flags(needs),
    )?;
    registry.register(
        CommandSpec::new(SEARCH, "Search commits")
            .description("Search commits by ID or message")
            .gesture("Primary+F")
            .icon("IconSearch")
            .flags(needs),
    )?;
    registry.register(
        CommandSpec::new(CLEAR_SEARCH, "Clear search")
            .description("Clear the search and show the whole history (Esc)")
            .icon("IconClose")
            .flags(needs),
    )?;
    registry.register(
        CommandSpec::new(SHOW_ALL_COMMITS, "Show all commits")
            .description("Show the whole history again (Esc)")
            .icon("IconClose")
            .flags(needs),
    )?;
    registry.register(
        CommandSpec::new(UNDO_COMMIT, "Undo commit…")
            .description("Undo the latest commit and keep its changes in this checkout")
            .icon("IconUndo")
            .flags(write)
            .access_key('U')
            .access_scope(MENU_SCOPE),
    )?;
    registry.register(
        CommandSpec::new(SQUASH_COMMITS, "Squash commits…")
            .description("Combine the selected commits into one")
            .icon("IconSquash")
            .flags(write)
            .access_key('S')
            .access_scope(MENU_SCOPE),
    )?;

    registry.register(
        CommandSpec::new(FIND, "Find in comparison")
            .description("Search the displayed code or go to the next match")
            .gesture("F3")
            .icon("IconSearch")
            .flags(needs),
    )?;
    registry.register(
        CommandSpec::new(FIND_PREVIOUS, "Previous match")
            .description("Go to the previous match in the comparison")
            .gesture("Shift+F3")
            .flags(needs),
    )?;
    registry.register(
        CommandSpec::new(PREVIOUS_CHANGE, "Previous change")
            .description("Go to the previous change")
            .gesture("Shift+F7")
            .icon("IconArrowUp")
            .flags(needs),
    )?;
    registry.register(
        CommandSpec::new(NEXT_CHANGE, "Next change")
            .description("Go to the next change")
            .gesture("F7")
            .icon("IconArrowDown")
            .flags(needs),
    )?;
    registry.register(
        CommandSpec::new(BLAME, "Blame")
            .description("Show who last changed each line of the file")
            .icon("IconUser")
            .flags(needs),
    )?;
    registry
        .register(CommandSpec::new(REVEAL_FILE, "Reveal in the file manager").icon("IconFolderOpen").flags(needs))?;
    registry.register(
        CommandSpec::new(OPEN_FILE_EXTERNALLY, "Open with the default app").icon("IconOpenExternal").flags(needs),
    )?;
    registry.register(
        CommandSpec::new(OPEN_IN_EDITOR, "Open in editor")
            .description("Open the file in the editor chosen in Settings (or the default app)")
            .icon("IconEdit")
            .flags(needs),
    )?;
    registry.register(
        CommandSpec::new(OPEN_TERMINAL_HERE, "Open terminal here")
            .description("Open a terminal in the file's folder")
            .icon("IconTerminal")
            .flags(needs),
    )?;
    registry.register(
        CommandSpec::new(FILE_HISTORY, "History of this file")
            .description("List the commits that changed this file, also under its earlier names")
            .icon("IconHistory")
            .flags(needs),
    )?;
    registry.register(
        CommandSpec::new(COPY_PATH, "Copy path").description("Copy the file path").icon("IconCopy").flags(needs),
    )?;
    registry.register(
        CommandSpec::new(COPY_RELATIVE_PATH, "Copy relative path")
            .description("Copy the file path from the repository root")
            .icon("IconCopy")
            .flags(needs),
    )?;
    registry.register(
        CommandSpec::new(EXPORT_PATCH, "Export patch…")
            .description("Save this comparison as a patch file and open it")
            .flags(needs),
    )?;
    Ok(())
}
