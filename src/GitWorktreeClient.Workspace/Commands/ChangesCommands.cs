namespace GitWorktreeClient.Workspace.Commands;

/// <summary>Changes lists, staging and the commit composer. Owner: changes feature (Changes + composer + commit).</summary>
public static class ChangesCommands
{
    public const string StageAll = "changes.stageAll";
    public const string UnstageAll = "changes.unstageAll";
    public const string StageSelected = "changes.stageSelected";
    public const string UnstageSelected = "changes.unstageSelected";
    /// <summary>Row action; parameter: the FileItem.</summary>
    public const string StageFile = "changes.stageFile";
    /// <summary>Row action; parameter: the FileItem.</summary>
    public const string UnstageFile = "changes.unstageFile";
    public const string SelectAll = "changes.selectAll";
    public const string InvertSelection = "changes.invertSelection";
    public const string ClearSelection = "changes.clearSelection";
    public const string Commit = "changes.commit";
    public const string ExpandEditor = "changes.expandEditor";
    public const string ChooseIdentity = "changes.chooseIdentity";
    public const string UndoLastCommit = "changes.undoLastCommit";

    public static void Register(CommandRegistry registry)
    {
        registry.Register(StageAll, "Stage all", "Stage all", null, "IconPlus", CommandFlags.Write);
        registry.Register(UnstageAll, "Unstage all", "Unstage all", null, "IconMinus", CommandFlags.Write);
        registry.Register(StageSelected, "Stage selected files", "Stage the selected files", null, "IconPlus", CommandFlags.Write,
            accessKey: 'S', accessScope: "changes-menu");
        registry.Register(UnstageSelected, "Unstage selected files", "Unstage the selected files", null, "IconMinus", CommandFlags.Write,
            accessKey: 'U', accessScope: "changes-menu");
        registry.Register(StageFile, "Stage", "Stage this file", null, "IconPlus", CommandFlags.Write);
        registry.Register(UnstageFile, "Unstage", "Unstage this file", null, "IconMinus", CommandFlags.Write);
        registry.Register(SelectAll, "Select all", "Select every file in this section", null, "IconSelectAll", CommandFlags.NeedsWorkspace);
        registry.Register(InvertSelection, "Invert selection", null, null, null, CommandFlags.NeedsWorkspace);
        registry.Register(ClearSelection, "Clear selection", null, null, null, CommandFlags.NeedsWorkspace);
        registry.Register(Commit, "Commit", "Commit the staged files", "Primary+Enter", null, CommandFlags.Write,
            accessKey: 'm', accessScope: "composer");
        registry.Register(ExpandEditor, "Expand the commit editor", null, null, "IconExpand", CommandFlags.NeedsWorkspace);
        registry.Register(ChooseIdentity, "Commit identity", "Choose the commit identity", null, "IconUser",
            CommandFlags.NeedsWorkspace);
        registry.Register(UndoLastCommit, "Undo the latest local commit", null, null, "IconUndo", CommandFlags.Write);
    }
}
