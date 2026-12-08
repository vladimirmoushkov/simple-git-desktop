using SimpleGit.Core;

namespace SimpleGit.Workspace.Workflow;

/// <summary>
/// The commits a cherry-pick applies (oldest first, whatever the click order), the selected ones it leaves out because
/// the target already has them (the same commit, or the same change by patch ID), where they come from, the branch they
/// go to and the HEAD it expects.
/// </summary>
public sealed record CherryPickPlan(IReadOnlyList<Commit> OldestFirst, IReadOnlyList<Commit> AlreadyThere, string Source, string Target,
    string ExpectedHead)
{
    public IReadOnlyList<string> Ids => OldestFirst.Select(commit => commit.Id).ToArray();
    public bool HasMerge => OldestFirst.Any(commit => commit.Parents.Count > 1);

    /// <summary>"2 commits", "1 commit".</summary>
    public string CountText => CherryPickRules.Commits(OldestFirst.Count);
}

/// <summary>Whether the selected History commits can be cherry-picked to the checked-out branch, and the plan if so.</summary>
public static class CherryPickRules
{
    public const string Description = "Apply the selected commits to the checked-out branch as new commits";

    public static string Commits(int count) => count == 1 ? "1 commit" : $"{count:N0} commits";

    /// <summary>"Cherry-pick 2 commits to feature/x…" (the menu and the selection bar).</summary>
    public static string Label(int count, string target) => $"Cherry-pick {Commits(count)} to {target}…";

    /// <summary>The checked-out branch's name, or "detached HEAD".</summary>
    public static string TargetOf(RepositoryStatus status) => status.Branch ?? "detached HEAD";

    /// <param name="selectedNewestFirst">The selection in History order (newest first).</param>
    /// <param name="source">The branch History shows when it is not the checked-out one; null for this checkout's own history.</param>
    /// <param name="missing">The commits of the source the checkout lacks, when known for the current HEAD and source tip.</param>
    public static (Eligibility Eligibility, CherryPickPlan? Plan) CanCherryPick(IReadOnlyList<Commit> selectedNewestFirst,
        RepositoryStatus status, bool isBare, bool isWriting, string? source, MissingCommits? missing)
    {
        if (isBare)
            return (Eligibility.No("Cherry-picking needs a working checkout"), null);
        if (source == null)
            return (Eligibility.No("Choose another branch in History of… to cherry-pick its commits"), null);
        if (selectedNewestFirst.Count == 0)
            return (Eligibility.No("Select the commits to cherry-pick"), null);
        if (status.Head == null)
            return (Eligibility.No("This checkout has no commits yet"), null);
        if (status.Operation is { Length: > 0 } operation)
            return (Eligibility.No($"Finish the {operation.ToLowerInvariant()} first"), null);
        if (isWriting)
            return (Eligibility.No("Wait for the running Git operation to finish"), null);
        var target = TargetOf(status);
        // Commits the checkout has (also as an earlier copy) are left out; unknown ones (marks still reading, or past the
        // limit of the read) are picked, and Git stops on one that turns out empty.
        var there = missing == null ? [] : selectedNewestFirst.Where(commit => !missing.Missing.Contains(commit.Id) && missing.Complete).ToArray();
        var oldestFirst = selectedNewestFirst.Reverse().Where(commit => !there.Contains(commit)).ToArray();
        if (oldestFirst.Length == 0)
            return (Eligibility.No(there.Length == 1 ? $"This commit is already on {target}" : $"These commits are already on {target}"), null);
        var plan = new CherryPickPlan(oldestFirst, there.Reverse().ToArray(), source, target, status.Head);
        return (Eligibility.Yes($"Apply {plan.CountText} from {source} to {target} as new commits"), plan);
    }
}
