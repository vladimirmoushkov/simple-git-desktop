//! Port of `Commands/WorkspaceCommands.cs`: the window-wide commands (refresh, panes, views, the status row).

use anyhow::Result;

use super::{CommandFlags, CommandRegistry, CommandSpec};

pub const REFRESH: &str = "workspace.refresh";
pub const NEXT_PANE: &str = "workspace.nextPane";
pub const PREVIOUS_PANE: &str = "workspace.previousPane";
pub const SHOW_CHANGES: &str = "workspace.showChanges";
pub const SHOW_HISTORY: &str = "workspace.showHistory";
pub const OPEN_FOLDER: &str = "workspace.openFolder";
pub const OPEN_TERMINAL: &str = "workspace.openTerminal";
pub const CANCEL_OPERATION: &str = "workspace.cancelOperation";
pub const SHOW_ERROR_DETAILS: &str = "workspace.showErrorDetails";
pub const DISMISS_ERROR: &str = "workspace.dismissError";
pub const GET_GIT: &str = "workspace.getGit";
pub const CHECK_GIT: &str = "workspace.checkGit";
pub const OPEN_PROJECT_PAGE: &str = "workspace.openProjectPage";

pub fn register(registry: &mut CommandRegistry) -> Result<()> {
    let needs = CommandFlags::NEEDS_WORKSPACE;
    registry.register(
        CommandSpec::new(REFRESH, "Refresh").description("Refresh").gesture("F5").icon("IconRefresh").flags(needs),
    )?;
    registry
        .register(CommandSpec::new(NEXT_PANE, "Next pane").description("Move focus to the next pane").gesture("F6"))?;
    registry.register(
        CommandSpec::new(PREVIOUS_PANE, "Previous pane")
            .description("Move focus to the previous pane")
            .gesture("Shift+F6"),
    )?;
    registry.register(
        CommandSpec::new(SHOW_CHANGES, "Changes")
            .description("Show changes")
            .gesture("Primary+1")
            .flags(needs)
            .access_key('C'),
    )?;
    registry.register(
        CommandSpec::new(SHOW_HISTORY, "History")
            .description("Show history")
            .gesture("Primary+2")
            .flags(needs)
            .access_key('H'),
    )?;
    registry.register(CommandSpec::new(OPEN_FOLDER, "Open the checkout folder").icon("IconFolderOpen").flags(needs))?;
    registry.register(
        CommandSpec::new(OPEN_TERMINAL, "Open a terminal in the checkout").icon("IconTerminal").flags(needs),
    )?;
    registry.register(
        CommandSpec::new(CANCEL_OPERATION, "Cancel")
            .description("Cancel the running operation")
            .access_key('n')
            .access_scope("status"),
    )?;
    registry.register(
        CommandSpec::new(SHOW_ERROR_DETAILS, "Details")
            .description("Show the full error")
            .access_key('D')
            .access_scope("status"),
    )?;
    registry.register(CommandSpec::new(DISMISS_ERROR, "Dismiss").description("Dismiss the error").icon("IconClose"))?;
    registry.register(
        CommandSpec::new(GET_GIT, "Get Git…").description("Open the Git download page at git-scm.com in the browser"),
    )?;
    registry.register(
        CommandSpec::new(CHECK_GIT, "Check again").description("Look for Git again, for example after installing it"),
    )?;
    registry.register(
        CommandSpec::new(OPEN_PROJECT_PAGE, "Simple Git Desktop on GitHub")
            .description("Open the Simple Git Desktop page on GitHub in the browser"),
    )?;
    Ok(())
}
