namespace GitWorktreeClient.Workspace.Workflow;

/// <summary>
/// One of Git's unmerged states (the XY of <c>git status</c>), in the app's words: "here" is this checkout's side (HEAD,
/// "ours"), "the other side" is the commit being merged, rebased or picked ("theirs"). The comparison of a conflicted
/// file shows HEAD on the left and the working file on the right, as <c>git diff HEAD -- path</c> does, so conflict
/// markers read as added lines; <see cref="EmptyText"/> is what it says when the two have no textual difference.
/// </summary>
public sealed record ConflictKind(string Description, string EmptyText)
{
    private const string Resolve = "Resolve the conflict, then stage the result.";

    /// <summary>"Conflict · both modified": the comparison header's tag, the row's tooltip and status word.</summary>
    public string Label => $"Conflict · {Description}";

    /// <summary>The kind for Git's unmerged XY codes (UU, AA, UD, DU, AU, UA, DD).</summary>
    public static ConflictKind For(char index, char worktree) => (index, worktree) switch
    {
        ('U', 'U') => new("both modified", $"Both modified. The working file matches this side. {Resolve}"),
        ('A', 'A') => new("added by both", $"Added by both. The working file matches this side. {Resolve}"),
        ('U', 'D') => new("deleted on the other side", $"Deleted on the other side. This checkout still has the file. {Resolve}"),
        ('D', 'U') => new("deleted here", $"Deleted here and changed on the other side. {Resolve}"),
        ('A', 'U') => new("added here", $"Added here. The working file matches this side. {Resolve}"),
        ('U', 'A') => new("added on the other side", $"Added on the other side. {Resolve}"),
        ('D', 'D') => new("deleted on both sides", "Deleted on both sides. Stage the deletion to resolve the conflict."),
        _ => new("unmerged", $"This file has a conflict. {Resolve}")
    };
}
