namespace SimpleGit.Workspace.Commands;

/// <summary>
/// Cherry-pick (from History of another branch), the stopped cherry-pick's banner, and the conflict tools under the
/// Changes lists. Owner: cherry-pick feature (<see cref="Workflow.CherryPickActions"/>).
/// </summary>
public static class CherryPickCommands
{
    /// <summary>"Cherry-pick 2 commits to feature/x…": the History menu, the selection bar and Ctrl+Shift+C (⇧⌘C).</summary>
    public const string Start = "history.cherryPick";
    public const string Continue = "cherryPick.continue";
    public const string Skip = "cherryPick.skip";
    public const string Abort = "cherryPick.abort";

    /// <summary>Conflict tools (for the selected conflicted file): keep this checkout's version, or the other side's.</summary>
    public const string UseOurs = "conflict.useOurs";
    public const string UseTheirs = "conflict.useTheirs";
    public const string MarkResolved = "conflict.markResolved";

    public static void Register(CommandRegistry registry)
    {
        // Ctrl+Shift+P (the mockup's) is Push; C is for cherry-pick and free on every OS.
        registry.Register(Start, "Cherry-pick…", Workflow.CherryPickRules.Description, "Primary+Shift+C", "IconCommit", CommandFlags.Write,
            accessKey: 'C', accessScope: HistoryCommands.MenuScope);
        registry.Register(Continue, "Continue", "Commit the resolved commit and pick the rest (git cherry-pick --continue)", null, null,
            CommandFlags.Write);
        registry.Register(Skip, "Skip this commit", "Leave this commit out and pick the rest (git cherry-pick --skip)", null, null,
            CommandFlags.Write);
        registry.Register(Abort, "Abort…", "Stop the cherry-pick and return the branch to where it was (git cherry-pick --abort)", null, null,
            CommandFlags.Write);
        registry.Register(UseOurs, "Use this checkout's version", "Resolve the conflict with this checkout's version and stage it", null,
            null, CommandFlags.Write);
        registry.Register(UseTheirs, "Use the other side's version", "Resolve the conflict with the other side's version and stage it", null,
            null, CommandFlags.Write);
        registry.Register(MarkResolved, "Mark resolved and stage", "Stage the file as it is now: the conflict is resolved", null, "IconPlus",
            CommandFlags.Write);
    }
}
