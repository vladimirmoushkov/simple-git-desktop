using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Header;
using GitWorktreeClient.Workspace.Settings;

namespace GitWorktreeClient.Workspace.Selectors;

/// <summary>
/// A registered repository: alias or folder name, then the main checkout path. <see cref="OpenPath"/> is the
/// remembered checkout if it exists, else the main path (R32 rule); it is decided off the UI thread when the rows are
/// read (<see cref="Check"/>). A repository whose folders are all gone shows a Missing tag and cannot be opened.
/// </summary>
public sealed class RepositoryItem : SelectorItem
{
    public RepositoryItem(RecentRepository entry, bool isCurrent, string? openPath = null, bool isMissing = false)
        : base(entry.CommonDirectory, entry.Caption, null, entry.MainPath)
    {
        Entry = entry;
        IsCurrent = isCurrent;
        OpenPath = openPath ?? entry.CheckoutPath;
        IsMissing = isMissing;
        IsEnabled = !isMissing;
        Tags = isMissing ? ["Missing"] : isCurrent ? ["Open"] : [];
        Tooltip = isMissing ? $"Missing: {entry.MainPath}" : entry.MainPath;
    }

    public RecentRepository Entry { get; }

    /// <summary>The checkout to open.</summary>
    public string OpenPath { get; }

    public bool IsMissing { get; }

    /// <summary>Checks which folder exists (disk access: call off the UI thread).</summary>
    public static RepositoryItem Check(RecentRepository entry, bool isCurrent)
    {
        string? open = null;
        try
        {
            open = Directory.Exists(entry.CheckoutPath) ? entry.CheckoutPath
                : Directory.Exists(entry.MainPath) ? entry.MainPath : null;
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { }
        return new RepositoryItem(entry, isCurrent, open ?? entry.CheckoutPath, isMissing: open == null && !isCurrent);
    }
}

/// <summary>A worktree: folder name and branch or detached commit, then the path, with Main, Bare, Locked and Missing tags.</summary>
public sealed class WorktreeItem : SelectorItem
{
    public WorktreeItem(Worktree tree, bool isCurrent)
        : base(tree.Path, tree.Name, Describe(tree), tree.Path)
    {
        Tree = tree;
        IsCurrent = isCurrent;
        IsEnabled = !tree.IsPrunable;
        var tags = new List<string>(3);
        if (tree.IsMain) tags.Add("Main");
        if (tree.IsBare) tags.Add("Bare");
        if (tree.IsLocked) tags.Add("Locked");
        if (tree.IsPrunable) tags.Add("Missing");
        Tags = tags;
        Tooltip = tree.IsPrunable ? $"Missing: {tree.PruneReason ?? tree.Path}"
            : tree.IsLocked && tree.LockReason is { Length: > 0 } reason ? $"Locked: {reason}\n{tree.Path}" : tree.Path;
    }

    public Worktree Tree { get; }

    /// <summary>Lock, move and delete apply to linked worktrees only.</summary>
    public bool IsLinked => WorktreeRules.IsLinked(Tree);

    private static string? Describe(Worktree tree) =>
        tree.IsBare ? "bare repository"
        : tree.IsDetached && tree.Head is { Length: >= 8 } head ? $"{head[..8]} (detached)"
        : tree.Branch;
}

/// <summary>
/// A local branch: name with its upstream and ahead/behind counts, then the worktree that has it checked out.
/// Choosing a branch checked out in another worktree opens that worktree instead of switching (R32 routing).
/// </summary>
public sealed class BranchItem : SelectorItem
{
    public BranchItem(BranchReference branch, bool isCurrent, string? currentWorktree, BranchTracking? tracking = null)
        : base(branch.Name, branch.Name, DescribeTracking(branch.Name, tracking), DescribeWorktree(branch, isCurrent, currentWorktree))
    {
        Branch = branch;
        Tracking = tracking;
        IsCurrent = isCurrent;
        Tags = isCurrent ? ["Current"] : [];
        var lines = new List<string>(3) { branch.Name };
        if (tracking != null)
            lines.Add(tracking.IsGone ? $"Upstream {tracking.Upstream} is gone"
                : $"{tracking.Ahead:N0} ahead · {tracking.Behind:N0} behind {tracking.Upstream} at last fetch");
        if (branch.WorktreePath is { } path)
            lines.Add($"Checked out in {path}");
        Tooltip = string.Join('\n', lines);
    }

    public BranchReference Branch { get; }
    public BranchTracking? Tracking { get; }

    /// <summary>Checked out in another worktree: choosing it opens that worktree instead of switching.</summary>
    public bool IsCheckedOutElsewhere(string? currentCheckout) =>
        Branch.WorktreePath != null && !PathKeys.Same(Branch.WorktreePath, currentCheckout);

    /// <summary>
    /// "origin ↑1 ↓2" when the upstream has the same name on its remote, else "origin/other ↑1"; "origin/old (gone)";
    /// null without an upstream. Short, so the counts stay visible in a narrow flyout.
    /// </summary>
    private static string? DescribeTracking(string name, BranchTracking? tracking)
    {
        if (tracking == null)
            return null;
        if (tracking.IsGone)
            return $"{tracking.Upstream} (gone)";
        var upstream = tracking.Upstream.EndsWith("/" + name, StringComparison.Ordinal) && tracking.Upstream.Length > name.Length + 1
            ? tracking.Upstream[..^(name.Length + 1)] : tracking.Upstream;
        var counts = (tracking.Ahead, tracking.Behind) switch
        {
            ( > 0, > 0) => $" ↑{tracking.Ahead:N0} ↓{tracking.Behind:N0}",
            ( > 0, _) => $" ↑{tracking.Ahead:N0}",
            (_, > 0) => $" ↓{tracking.Behind:N0}",
            _ => ""
        };
        return upstream + counts;
    }

    private static string? DescribeWorktree(BranchReference branch, bool isCurrent, string? currentWorktree)
    {
        if (branch.WorktreePath is not { } path || isCurrent || PathKeys.Same(path, currentWorktree))
            return null;
        var name = Path.GetFileName(Path.TrimEndingDirectorySeparator(path));
        return $"Checked out in {(name.Length > 0 ? name : path)}";
    }
}

/// <summary>
/// A cheap fingerprint of the refs and worktrees of a repository, read off the UI thread: when it is unchanged the
/// cached worktree and branch lists are still current. It also includes the workspace generation, which changes on
/// every open and refresh (F5, after writes).
/// </summary>
public static class RepositoryStamp
{
    public static string Read(RepositoryLocation location, int generation)
    {
        var parts = new List<string>(24) { location.CommonDirectory, generation.ToString(System.Globalization.CultureInfo.InvariantCulture) };
        Add(parts, Path.Combine(location.CommonDirectory, "packed-refs"));
        Add(parts, Path.Combine(location.CommonDirectory, "HEAD"));
        Add(parts, Path.Combine(location.CommonDirectory, "config"));
        Add(parts, Path.Combine(location.GitDirectory, "HEAD"));
        AddDirectory(parts, Path.Combine(location.CommonDirectory, "refs", "heads"));
        AddDirectory(parts, Path.Combine(location.CommonDirectory, "refs", "remotes"));
        var worktrees = Path.Combine(location.CommonDirectory, "worktrees");
        AddDirectory(parts, worktrees);
        try
        {
            if (Directory.Exists(worktrees))
                foreach (var directory in Directory.EnumerateDirectories(worktrees))
                {
                    AddDirectory(parts, directory);
                    Add(parts, Path.Combine(directory, "HEAD"));
                    Add(parts, Path.Combine(directory, "locked"));
                    Add(parts, Path.Combine(directory, "gitdir"));
                    // A worktree folder deleted by hand turns the row into Missing.
                    if (File.Exists(Path.Combine(directory, "gitdir")))
                        parts.Add(Directory.Exists(Path.GetDirectoryName(File.ReadAllText(Path.Combine(directory, "gitdir")).Trim())) ? "1" : "0");
                }
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or ArgumentException) { }
        return string.Join('|', parts);
    }

    private static void Add(List<string> parts, string file)
    {
        try
        {
            var info = new FileInfo(file);
            parts.Add(info.Exists ? $"{info.Length}:{info.LastWriteTimeUtc.Ticks}" : "-");
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { parts.Add("?"); }
    }

    private static void AddDirectory(List<string> parts, string directory)
    {
        try
        {
            var info = new DirectoryInfo(directory);
            parts.Add(info.Exists ? info.LastWriteTimeUtc.Ticks.ToString(System.Globalization.CultureInfo.InvariantCulture) : "-");
            if (info.Exists)
                foreach (var child in info.EnumerateDirectories())
                    parts.Add(child.LastWriteTimeUtc.Ticks.ToString(System.Globalization.CultureInfo.InvariantCulture));
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { parts.Add("?"); }
    }
}
