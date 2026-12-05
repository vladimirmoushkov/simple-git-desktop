namespace GitWorktreeClient.Workspace.Commands;

/// <summary>History list, commit actions and the comparison toolbar. Owner: history feature (History + comparison).</summary>
public static class HistoryCommands
{
    public const string CopyCommitId = "history.copyCommitId";
    public const string CopyShownCommitId = "history.copyShownCommitId";
    public const string CopyCommitMessage = "history.copyCommitMessage";
    public const string ShowInTerminal = "history.showInTerminal";
    public const string NewerCommits = "history.newer";
    public const string OlderCommits = "history.older";
    public const string Search = "history.search";
    public const string ClearSearch = "history.clearSearch";
    public const string UndoCommit = "history.undoCommit";
    public const string SquashCommits = "history.squash";

    // Comparison toolbar and overflow menu (act on the visible comparison)
    public const string PreviousChange = "comparison.previousChange";
    public const string NextChange = "comparison.nextChange";
    public const string RevealFile = "comparison.revealFile";
    public const string OpenFileExternally = "comparison.openExternally";
    public const string OpenInEditor = "comparison.openInEditor";
    public const string OpenTerminalHere = "comparison.openTerminalHere";
    public const string CopyPath = "comparison.copyPath";
    public const string ExportPatch = "comparison.exportPatch";

    /// <summary>Access keys of the commit context menu (R32: "Copy commit _ID", "Copy commit _message", "Show commit in _Terminal").</summary>
    public const string MenuScope = "history-menu";

    public static void Register(CommandRegistry registry)
    {
        registry.Register(CopyCommitId, "Copy commit ID", "Copy the selected commit IDs in history order", null, "IconCopy",
            CommandFlags.NeedsWorkspace, accessKey: 'D', accessScope: MenuScope);
        registry.Register(CopyShownCommitId, "Copy commit ID", "Copy this commit's full ID", null, "IconCopy", CommandFlags.NeedsWorkspace);
        registry.Register(CopyCommitMessage, "Copy commit message", "Copy the selected commit messages in history order", null, null,
            CommandFlags.NeedsWorkspace, accessKey: 'g', accessScope: MenuScope);
        registry.Register(ShowInTerminal, "Show commit in terminal", "Run git show for this commit in a terminal", null, "IconTerminal",
            CommandFlags.NeedsWorkspace, accessKey: 'r', accessScope: MenuScope);
        registry.Register(NewerCommits, "Newer commits", "Show the previous page of newer commits", null, "IconChevronLeft",
            CommandFlags.NeedsWorkspace);
        registry.Register(OlderCommits, "Older commits", "Show the next page of older commits", null, "IconChevronRight",
            CommandFlags.NeedsWorkspace);
        registry.Register(Search, "Search commits", "Search commits by ID or message", "Primary+F", "IconSearch",
            CommandFlags.NeedsWorkspace);
        registry.Register(ClearSearch, "Clear search", "Clear the search and show the whole history (Esc)", null, "IconClose",
            CommandFlags.NeedsWorkspace);
        registry.Register(UndoCommit, "Undo commit…", "Undo the latest commit and keep its changes in this checkout", null, "IconUndo",
            CommandFlags.Write, accessKey: 'U', accessScope: MenuScope);
        registry.Register(SquashCommits, "Squash commits…", "Combine the selected commits into one", null, "IconSquash",
            CommandFlags.Write, accessKey: 'S', accessScope: MenuScope);

        registry.Register(PreviousChange, "Previous change", "Go to the previous change", "Shift+F7", "IconArrowUp", CommandFlags.NeedsWorkspace);
        registry.Register(NextChange, "Next change", "Go to the next change", "F7", "IconArrowDown", CommandFlags.NeedsWorkspace);
        registry.Register(RevealFile, "Reveal in the file manager", null, null, "IconFolderOpen", CommandFlags.NeedsWorkspace);
        registry.Register(OpenFileExternally, "Open with the default app", null, null, "IconOpenExternal", CommandFlags.NeedsWorkspace);
        registry.Register(OpenInEditor, "Open in editor", "Open the file in the editor chosen in Settings (or the default app)", null,
            "IconEdit", CommandFlags.NeedsWorkspace);
        registry.Register(OpenTerminalHere, "Open terminal here", "Open a terminal in the file's folder", null, "IconTerminal",
            CommandFlags.NeedsWorkspace);
        registry.Register(CopyPath, "Copy path", "Copy the file path", null, "IconCopy", CommandFlags.NeedsWorkspace);
        registry.Register(ExportPatch, "Export patch…", "Save this comparison as a patch file and open it", null, null,
            CommandFlags.NeedsWorkspace);
    }
}
