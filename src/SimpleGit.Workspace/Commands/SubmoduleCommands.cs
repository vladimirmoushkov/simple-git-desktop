namespace SimpleGit.Workspace.Commands;

/// <summary>
/// Submodules as sub-repositories: open one (and go back to its superproject), initialize, check out the recorded or the
/// latest commit, stage the new commit, and copy the URL from <c>.gitmodules</c>. Owner: changes feature (handlers in
/// <see cref="Workflow.SubmoduleActions"/>). The parameter, where one is given, is the list's
/// <see cref="Workflow.SubmoduleItem"/>; without one a command acts on the submodule the comparison area shows.
/// </summary>
public static class SubmoduleCommands
{
    public const string Open = "submodules.open";
    public const string BackToSuperproject = "submodules.back";
    public const string Initialize = "submodules.initialize";
    public const string InitializeAll = "submodules.initializeAll";
    public const string UpdateAll = "submodules.updateAll";
    public const string CheckOutRecorded = "submodules.checkOutRecorded";
    public const string PullLatest = "submodules.pullLatest";
    public const string StagePointer = "submodules.stagePointer";
    public const string SyncUrl = "submodules.syncUrl";

    public static void Register(CommandRegistry registry)
    {
        registry.Register(Open, "Open", "Open the submodule as a repository: Changes, History, branches and sync act on it",
            null, "IconRepository", CommandFlags.Write);
        registry.Register(BackToSuperproject, "Back", "Open the superproject this submodule belongs to", null, "IconChevronLeft",
            CommandFlags.Write);
        registry.Register(Initialize, "Initialize", "Clone the submodule and check out the commit the superproject records", null, null,
            CommandFlags.Write);
        registry.Register(InitializeAll, "Initialize all", "Clone every submodule that is not initialized and check out its recorded commit",
            null, null, CommandFlags.Write);
        registry.Register(UpdateAll, "Update all", "Check out the commit the superproject records in every initialized submodule",
            null, null, CommandFlags.Write);
        registry.Register(CheckOutRecorded, "Check out recorded", "Check out the commit the superproject records in this submodule",
            null, null, CommandFlags.Write);
        registry.Register(PullLatest, "Pull latest", "Fetch the submodule and check out the latest commit of the branch it follows",
            null, null, CommandFlags.Write);
        registry.Register(StagePointer, "Stage the new pointer", "Stage the submodule's checked-out commit, so the next commit records it",
            null, "IconPlus", CommandFlags.Write);
        registry.Register(SyncUrl, "Sync URL", "Copy the submodule's URL from .gitmodules into this repository's configuration", null, null,
            CommandFlags.Write);
    }
}
