using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Settings;

namespace GitWorktreeClient.Workspace.Selectors;

/// <summary>A registered repository: alias or folder name, then the main checkout path.</summary>
public sealed class RepositoryItem : SelectorItem
{
    public RepositoryItem(RecentRepository entry, bool isCurrent)
        : base(entry.CommonDirectory, entry.Caption, null, entry.MainPath)
    {
        Entry = entry;
        IsCurrent = isCurrent;
        Tags = isCurrent ? ["Open"] : [];
        Tooltip = entry.MainPath;
    }

    public RecentRepository Entry { get; }

    /// <summary>The checkout to open: the remembered checkout if it exists, else the main path (R32 rule).</summary>
    public string OpenPath => Directory.Exists(Entry.CheckoutPath) ? Entry.CheckoutPath : Entry.MainPath;
}

/// <summary>A worktree: folder name and branch or detached commit, then the path, with Main, Locked and Missing tags.</summary>
public sealed class WorktreeItem : SelectorItem
{
    public WorktreeItem(Worktree tree, bool isCurrent)
        : base(tree.Path, tree.Name, tree.IsDetached && tree.Head is { Length: >= 8 } head ? $"{head[..8]} (detached)" : tree.Reference,
            tree.Path)
    {
        Tree = tree;
        IsCurrent = isCurrent;
        IsEnabled = !tree.IsPrunable;
        var tags = new List<string>(3);
        if (tree.IsMain) tags.Add("Main");
        if (tree.IsLocked) tags.Add("Locked");
        if (tree.IsPrunable) tags.Add("Missing");
        Tags = tags;
        Tooltip = tree.IsPrunable ? $"Missing: {tree.PruneReason ?? tree.Path}"
            : tree.IsLocked && tree.LockReason is { Length: > 0 } reason ? $"Locked: {reason}" : tree.Path;
    }

    public Worktree Tree { get; }

    /// <summary>Lock, move and delete apply to linked worktrees only.</summary>
    public bool IsLinked => !Tree.IsMain && !Tree.IsBare && !Tree.IsPrunable;
}

/// <summary>A local branch: name, then where it is checked out.</summary>
public sealed class BranchItem : SelectorItem
{
    public BranchItem(BranchReference branch, bool isCurrent, string? currentWorktree)
        : base(branch.Name, branch.Name, Describe(branch, isCurrent, currentWorktree), null)
    {
        Branch = branch;
        IsCurrent = isCurrent;
        Tags = isCurrent ? ["Current"] : [];
        Tooltip = branch.WorktreePath is { } path ? $"Checked out in {path}" : branch.Name;
    }

    public BranchReference Branch { get; }

    /// <summary>Checked out in another worktree: choosing it opens that worktree instead of switching.</summary>
    public bool IsCheckedOutElsewhere(string? currentCheckout) =>
        Branch.WorktreePath != null && !PathKeys.Same(Branch.WorktreePath, currentCheckout);

    private static string? Describe(BranchReference branch, bool isCurrent, string? currentWorktree)
    {
        if (branch.WorktreePath is not { } path || isCurrent || PathKeys.Same(path, currentWorktree))
            return null;
        var name = Path.GetFileName(Path.TrimEndingDirectorySeparator(path));
        return $"in {(name.Length > 0 ? name : path)}";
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
        var parts = new List<string>(16) { location.CommonDirectory, generation.ToString(System.Globalization.CultureInfo.InvariantCulture) };
        Add(parts, Path.Combine(location.CommonDirectory, "packed-refs"));
        Add(parts, Path.Combine(location.CommonDirectory, "HEAD"));
        Add(parts, Path.Combine(location.GitDirectory, "HEAD"));
        AddDirectory(parts, Path.Combine(location.CommonDirectory, "refs", "heads"));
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
                }
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { }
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
