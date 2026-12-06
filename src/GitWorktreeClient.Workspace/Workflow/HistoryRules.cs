using GitWorktreeClient.Core;

namespace GitWorktreeClient.Workspace.Workflow;

/// <summary>Whether a History action is possible right now, and the sentence the tooltip shows either way.</summary>
public sealed record Eligibility(bool Allowed, string Reason)
{
    public static Eligibility Yes(string description) => new(true, description);
    public static Eligibility No(string reason) => new(false, reason);
}

/// <summary>The commits a squash replaces (oldest first), the tip it expects and the branch it rewrites.</summary>
public sealed record SquashPlan(IReadOnlyList<Commit> OldestFirst, string ExpectedHead, string Branch)
{
    public Commit Oldest => OldestFirst[0];
    public Commit Newest => OldestFirst[^1];
    public IReadOnlyList<string> Ids => OldestFirst.Select(commit => commit.Id).ToArray();

    /// <summary>"a1b2c3d4 … e5f6a7b8 (3 commits) on main".</summary>
    public string RangeText => $"{Oldest.ShortId} … {Newest.ShortId} ({OldestFirst.Count} commits) on {Branch}";
}

/// <summary>
/// Undo and squash eligibility, decided here and again by Core when the write runs (Core re-reads HEAD and the branch,
/// so a checkout that moved underneath is rejected there). Pure functions of the loaded commits and the status.
/// </summary>
public static class HistoryRules
{
    public const string UndoDescription = "Undo the latest commit and keep its changes in this checkout";

    /// <summary>R32's conditions for editing history: a worktree on a branch with a HEAD, no operation in progress.</summary>
    public static Eligibility CanEditHistory(RepositoryStatus status, bool isBare, bool isWriting)
    {
        if (isBare)
            return Eligibility.No("History can't be edited in a bare repository");
        if (status.Head == null)
            return Eligibility.No("This checkout has no commits");
        if (status.Branch == null)
            return Eligibility.No("Check out a branch to edit its history (HEAD is detached)");
        if (status.Operation is { Length: > 0 } operation)
            return Eligibility.No($"Finish the {operation.ToLowerInvariant()} in progress first");
        if (isWriting)
            return Eligibility.No("Wait for the running Git operation to finish");
        return Eligibility.Yes("");
    }

    /// <summary>Undo: exactly one commit selected and it is the current tip of the checked-out branch.</summary>
    public static Eligibility CanUndo(IReadOnlyList<Commit> selected, RepositoryStatus status, bool isBare, bool isWriting)
    {
        if (selected.Count != 1)
            return Eligibility.No(selected.Count == 0 ? "Select the latest commit to undo it" : "Undo works on one commit at a time");
        var edit = CanEditHistory(status, isBare, isWriting);
        if (!edit.Allowed)
            return edit;
        if (!string.Equals(selected[0].Id, status.Head, StringComparison.OrdinalIgnoreCase))
            return Eligibility.No("Undo is available for the latest commit on the current branch");
        return Eligibility.Yes(UndoDescription);
    }

    /// <summary>
    /// Squash: two or more non-merge commits that are consecutive on the first-parent chain from the branch tip, with only
    /// non-merge commits between the newest selected commit and the tip (Core replays those after the squash).
    /// </summary>
    /// <param name="chainFromTip">The first-parent chain from the tip as far as it is loaded, tip first.</param>
    public static (Eligibility Eligibility, SquashPlan? Plan) CanSquash(IReadOnlyList<Commit> selected,
        IReadOnlyList<Commit> chainFromTip, RepositoryStatus status, bool isBare, bool isWriting)
    {
        if (selected.Count < 2)
            return (Eligibility.No("Select two or more consecutive commits to squash them"), null);
        if (selected.FirstOrDefault(commit => commit.Parents.Count > 1) is { } merge)
            return (Eligibility.No($"{merge.ShortId} is a merge commit; merge commits can't be squashed"), null);
        var edit = CanEditHistory(status, isBare, isWriting);
        if (!edit.Allowed)
            return (edit, null);
        if (chainFromTip.Count == 0 || !string.Equals(chainFromTip[0].Id, status.Head, StringComparison.OrdinalIgnoreCase))
            return (Eligibility.No("Show the branch's history from its tip to squash (clear the search)"), null);

        var positions = new Dictionary<string, int>(StringComparer.OrdinalIgnoreCase);
        for (var index = 0; index < chainFromTip.Count; index++)
            positions.TryAdd(chainFromTip[index].Id, index);
        var indexes = new List<int>(selected.Count);
        foreach (var commit in selected)
        {
            if (!positions.TryGetValue(commit.Id, out var position))
                return (Eligibility.No(chainFromTip[^1].Parents.Count > 0
                    // The loaded chain ends before the root: the commit may be further down, on a page not read yet.
                    ? $"{commit.ShortId} is not among the loaded commits of {status.Branch}'s first-parent history"
                    : $"{commit.ShortId} is not on the first-parent history of {status.Branch}"), null);
            indexes.Add(position);
        }
        indexes.Sort();
        for (var index = 1; index < indexes.Count; index++)
            if (indexes[index] != indexes[index - 1] + 1)
                return (Eligibility.No("Select consecutive commits to squash them"), null);
        for (var index = 0; index < indexes[0]; index++)
            if (chainFromTip[index].Parents.Count > 1)
                return (Eligibility.No($"The merge {chainFromTip[index].ShortId} between the selection and the tip prevents squashing"), null);

        var oldestFirst = indexes.AsEnumerable().Reverse().Select(index => chainFromTip[index]).ToArray();
        var plan = new SquashPlan(oldestFirst, status.Head!, status.Branch!);
        return (Eligibility.Yes($"Combine {oldestFirst.Length} commits into one ({plan.RangeText})"), plan);
    }

    /// <summary>The first-parent chain from <paramref name="tip"/> through the loaded commits, tip first.</summary>
    public static IReadOnlyList<Commit> FirstParentChain(string tip, IEnumerable<Commit> loaded)
    {
        var byId = new Dictionary<string, Commit>(StringComparer.OrdinalIgnoreCase);
        foreach (var commit in loaded)
            byId.TryAdd(commit.Id, commit);
        var chain = new List<Commit>();
        var next = tip;
        while (next != null && byId.TryGetValue(next, out var commit))
        {
            chain.Add(commit);
            next = commit.Parents.Count > 0 ? commit.Parents[0] : null;
            if (chain.Count > byId.Count)
                break;
        }
        return chain;
    }

    /// <summary>
    /// The unpushed mark: walking the first-parent chain from the tip, the first <paramref name="ahead"/> commits are not
    /// on the upstream, stopping after a merge (the merge's side commits are counted in "ahead" but are not on the chain,
    /// so the walk stops rather than mark pushed commits). No upstream: no marks.
    /// </summary>
    public static IReadOnlySet<string> Unpushed(IReadOnlyList<Commit> chainFromTip, RepositoryStatus status)
    {
        var result = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        if (status.Upstream == null || status.Ahead <= 0)
            return result;
        var remaining = status.Ahead;
        foreach (var commit in chainFromTip)
        {
            if (remaining-- <= 0)
                break;
            result.Add(commit.Id);
            if (commit.Parents.Count > 1)
                break;
        }
        return result;
    }

    /// <summary>A Git object ID the terminal command accepts (40 or 64 hexadecimal digits).</summary>
    public static bool IsFullObjectId(string id) => id.Length is 40 or 64 && id.All(Uri.IsHexDigit);

    /// <summary>The selected commits in history (list) order, for copying.</summary>
    public static IReadOnlyList<T> InListOrder<T>(IEnumerable<T> selected, IReadOnlyList<T> list) where T : class
    {
        var order = new Dictionary<T, int>(ReferenceEqualityComparer.Instance);
        for (var index = 0; index < list.Count; index++)
            order.TryAdd(list[index], index);
        return selected.OrderBy(item => order.TryGetValue(item, out var position) ? position : int.MaxValue).ToArray();
    }
}
