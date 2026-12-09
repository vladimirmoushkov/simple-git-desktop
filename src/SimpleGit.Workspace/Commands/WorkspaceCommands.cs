namespace SimpleGit.Workspace.Commands;

/// <summary>Shell commands: refresh, pane focus, views, checkout launchers and the status row. Owner: shell.</summary>
public static class WorkspaceCommands
{
    public const string Refresh = "workspace.refresh";
    public const string NextPane = "workspace.nextPane";
    public const string PreviousPane = "workspace.previousPane";
    public const string ShowChanges = "workspace.showChanges";
    public const string ShowHistory = "workspace.showHistory";
    public const string OpenFolder = "workspace.openFolder";
    public const string OpenTerminal = "workspace.openTerminal";
    public const string CancelOperation = "workspace.cancelOperation";
    public const string ShowErrorDetails = "workspace.showErrorDetails";
    public const string DismissError = "workspace.dismissError";
    public const string GetGit = "workspace.getGit";
    public const string CheckGit = "workspace.checkGit";
    public const string OpenProjectPage = "workspace.openProjectPage";

    public static void Register(CommandRegistry registry)
    {
        registry.Register(Refresh, "Refresh", "Refresh", "F5", "IconRefresh", CommandFlags.NeedsWorkspace);
        registry.Register(NextPane, "Next pane", "Move focus to the next pane", "F6");
        registry.Register(PreviousPane, "Previous pane", "Move focus to the previous pane", "Shift+F6");
        registry.Register(ShowChanges, "Changes", "Show changes", "Primary+1", flags: CommandFlags.NeedsWorkspace,
            accessKey: 'C');
        registry.Register(ShowHistory, "History", "Show history", "Primary+2", flags: CommandFlags.NeedsWorkspace,
            accessKey: 'H');
        registry.Register(OpenFolder, "Open the checkout folder", null, null, "IconFolderOpen", CommandFlags.NeedsWorkspace);
        registry.Register(OpenTerminal, "Open a terminal in the checkout", null, null, "IconTerminal", CommandFlags.NeedsWorkspace);
        registry.Register(CancelOperation, "Cancel", "Cancel the running operation", accessKey: 'n', accessScope: "status");
        registry.Register(ShowErrorDetails, "Details", "Show the full error", accessKey: 'D', accessScope: "status");
        registry.Register(DismissError, "Dismiss", "Dismiss the error", icon: "IconClose");
        registry.Register(GetGit, "Get Git…", "Open the Git download page at git-scm.com in the browser");
        registry.Register(CheckGit, "Check again", "Look for Git again, for example after installing it");
        registry.Register(OpenProjectPage, "Simple Git Desktop on GitHub", "Open the Simple Git Desktop page on GitHub in the browser");
    }
}
