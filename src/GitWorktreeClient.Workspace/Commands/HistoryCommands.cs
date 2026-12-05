namespace GitWorktreeClient.Workspace.Commands;

/// <summary>History list, commit actions and the comparison toolbar. Owner: history feature (History + comparison).</summary>
public static class HistoryCommands
{
    public const string CopyCommitId = "history.copyCommitId";
    public const string NewerCommits = "history.newer";
    public const string OlderCommits = "history.older";
    public const string Search = "history.search";
    public const string UndoCommit = "history.undoCommit";
    public const string SquashCommits = "history.squash";

    // Comparison toolbar and overflow menu (act on the visible comparison)
    public const string PreviousChange = "comparison.previousChange";
    public const string NextChange = "comparison.nextChange";
    public const string RevealFile = "comparison.revealFile";
    public const string OpenFileExternally = "comparison.openExternally";
    public const string CopyPath = "comparison.copyPath";
    public const string ExportPatch = "comparison.exportPatch";

    public static void Register(CommandRegistry registry)
    {
        registry.Register(CopyCommitId, "Copy commit ID", "Copy the commit ID", null, "IconCopy", CommandFlags.NeedsWorkspace);
        registry.Register(NewerCommits, "Newer commits", null, null, "IconChevronLeft", CommandFlags.NeedsWorkspace);
        registry.Register(OlderCommits, "Older commits", null, null, "IconChevronRight", CommandFlags.NeedsWorkspace);
        registry.Register(Search, "Search commits", "Search commits by ID or message", "Primary+F", "IconSearch",
            CommandFlags.NeedsWorkspace);
        registry.Register(UndoCommit, "Undo commit…", "Undo this commit and keep its changes", null, "IconUndo", CommandFlags.Write);
        registry.Register(SquashCommits, "Squash…", "Squash the selected commits", null, "IconSquash", CommandFlags.Write);

        registry.Register(PreviousChange, "Previous change", null, "Shift+F7", "IconArrowUp", CommandFlags.NeedsWorkspace);
        registry.Register(NextChange, "Next change", null, "F7", "IconArrowDown", CommandFlags.NeedsWorkspace);
        registry.Register(RevealFile, "Reveal in the file manager", null, null, "IconFolderOpen", CommandFlags.NeedsWorkspace);
        registry.Register(OpenFileExternally, "Open with the default app", null, null, "IconOpenExternal", CommandFlags.NeedsWorkspace);
        registry.Register(CopyPath, "Copy path", "Copy the file path", null, "IconCopy", CommandFlags.NeedsWorkspace);
        registry.Register(ExportPatch, "Export patch…", "Save this comparison as a patch", null, null, CommandFlags.NeedsWorkspace);
    }
}
