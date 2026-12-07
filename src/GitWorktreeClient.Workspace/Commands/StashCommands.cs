namespace GitWorktreeClient.Workspace.Commands;

/// <summary>
/// Stashes: make one from the checkout's changes, and apply or delete the open one. Owner: changes feature (handlers in
/// <see cref="Workflow.StashActions"/>). "Stash changes…" keeps the changes area's id.
/// </summary>
public static class StashCommands
{
    public const string Stash = "changes.stash";
    public const string Apply = "stash.apply";
    public const string ApplyAndDelete = "stash.applyAndDelete";
    public const string Delete = "stash.delete";

    public static void Register(CommandRegistry registry)
    {
        registry.Register(Stash, "Stash changes…", "Put this checkout's changes aside in a stash", "Primary+Shift+S", "IconArchive",
            CommandFlags.Write);
        registry.Register(Apply, "Apply", "Apply this stash's changes to the checkout and keep the stash", null, null, CommandFlags.Write);
        registry.Register(ApplyAndDelete, "Apply and delete", "Apply this stash's changes, then delete it if they applied without conflicts",
            null, null, CommandFlags.Write);
        registry.Register(Delete, "Delete", "Delete this stash (asks first)", null, "IconDelete", CommandFlags.Write);
    }
}
