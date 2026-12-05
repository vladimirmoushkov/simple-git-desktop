using System.Text;
using LibGit2Sharp;

namespace GitWorktreeClient.Core;

public sealed partial class GitRepository
{
    /// <summary>
    /// File system fingerprint of the repository (no Git process). Compare two stamps with
    /// <see cref="GitRepositoryStamp.CompareTo"/>; <see cref="GitRepositoryChanges.Inventory"/> tells whether
    /// branches, worktrees or remotes can have changed.
    /// </summary>
    public GitRepositoryStamp ReadRepositoryStamp(RepositoryLocation repository) =>
        StampReader.Read(repository, SharedConfigFiles());

    /// <summary>
    /// Branches, worktrees and remotes, equal to <see cref="ListBranchesAsync"/>, <see cref="ListWorktreesAsync(RepositoryLocation, CancellationToken)"/>
    /// and <see cref="ListRemotesAsync"/>. Read in-process (no Git process) when the repository's layout and
    /// configuration are ones whose answer this library reproduces exactly; otherwise with the three Git commands in parallel.
    /// </summary>
    public Task<GitRepositoryInventory> ReadInventoryAsync(RepositoryLocation repository, CancellationToken token = default) =>
        ReadInventoryAsync(repository, null, token);

    /// <summary>
    /// As <see cref="ReadInventoryAsync(RepositoryLocation, CancellationToken)"/>, but returns <paramref name="previous"/>
    /// itself (no work beyond the stamp) when nothing that affects the inventory changed since it was read.
    /// </summary>
    public async Task<GitRepositoryInventory> ReadInventoryAsync(RepositoryLocation repository, GitRepositoryInventory? previous,
        CancellationToken token = default)
    {
        // The stamp is taken first: a change during the read makes the next comparison differ.
        var stamp = ReadRepositoryStamp(repository);
        if (previous != null && (stamp.CompareTo(previous.Stamp) & GitRepositoryChanges.Inventory) == 0)
            return previous with { Stamp = stamp };
        if (ReadOptions.Inventory != ReadRoute.Command &&
            await Task.Run(() => TryReadInventory(repository, stamp, token), token).ConfigureAwait(false) is { } native)
            return native;

        var branches = ListBranchesAsync(repository, token);
        var worktrees = ListWorktreesAsync(repository, token);
        var remotes = ListRemotesAsync(repository, token);
        await Task.WhenAll(branches, worktrees, remotes).ConfigureAwait(false);
        return new GitRepositoryInventory(branches.Result, worktrees.Result, remotes.Result, stamp);
    }

    internal GitRepositoryInventory? TryReadInventory(RepositoryLocation repository, GitRepositoryStamp stamp, CancellationToken token)
    {
        try
        {
            if (_git.StandardAttributeFiles() == null)
                return null;
            // Opened on the common directory: a handle on a linked worktree lacks the repository configuration.
            using var lease = _handles.Open(repository.CommonDirectory, repository with { GitDirectory = repository.CommonDirectory });
            var repo = lease.Repository;
            var config = repo.Config;
            if (!PathText.Same(repo.Info.Path, repository.CommonDirectory, PathText.For(repo)) ||
                config.Get<string>("core.worktree") != null || config.Get<string>("extensions.relativeworktrees") != null ||
                config.Any(entry => entry.Key.StartsWith("include", StringComparison.OrdinalIgnoreCase)) ||
                HasEntries(Path.Combine(repository.CommonDirectory, "remotes")) ||
                HasEntries(Path.Combine(repository.CommonDirectory, "branches")) ||
                HasLinkInPath(repository.CommonDirectory))
                return null;
            token.ThrowIfCancellationRequested();

            if (ReadWorktrees(repo, repository, config) is not { } worktrees)
                return null;
            token.ThrowIfCancellationRequested();

            // for-each-ref --sort=refname refs/heads/ with %(worktreepath): byte order, symbolic refs left to Git.
            var occupied = new Dictionary<string, string>(StringComparer.Ordinal);
            foreach (var worktree in worktrees.Items)
                if (worktree.HeadRef is { } head && !occupied.ContainsKey(head))
                    occupied[head] = worktree.Worktree.Path;
            var branches = new List<(byte[] Key, BranchReference Branch)>();
            foreach (var reference in repo.Refs)
            {
                var name = reference.CanonicalName;
                if (!name.StartsWith("refs/heads/", StringComparison.Ordinal))
                    continue;
                if (reference is not DirectReference { Target: not null } || !Reference.IsValidName(name))
                    return null;
                branches.Add((Encoding.UTF8.GetBytes(name), new BranchReference(name["refs/heads/".Length..],
                    occupied.TryGetValue(name, out var path) ? Path.GetFullPath(path) : null)));
            }
            branches.Sort((left, right) => left.Key.AsSpan().SequenceCompareTo(right.Key));

            // `git remote`: every subsection name of remote.<name>.<key> at any level, sorted by bytes.
            var remotes = config.Select(entry => entry.Key)
                .Where(key => key.StartsWith("remote.", StringComparison.OrdinalIgnoreCase) && key.LastIndexOf('.') > "remote.".Length)
                .Select(key => key["remote.".Length..key.LastIndexOf('.')])
                .Distinct(StringComparer.Ordinal)
                .Select(name => (Key: Encoding.UTF8.GetBytes(name), Name: name)).ToList();
            remotes.Sort((left, right) => left.Key.AsSpan().SequenceCompareTo(right.Key));

            return new GitRepositoryInventory(branches.Select(item => item.Branch).ToArray(),
                worktrees.Items.Select(item => item.Worktree).ToArray(), remotes.Select(item => item.Name).ToArray(), stamp);
        }
        catch (Exception ex) when (IsNativeWorkspaceReadError(ex) || ex is FormatException)
        {
            return null;
        }
    }

    private sealed record NativeWorktree(Worktree Worktree, string? HeadRef);
    private sealed record NativeWorktrees(IReadOnlyList<NativeWorktree> Items);

    /// <summary>
    /// `git worktree list --porcelain -z` (builtin/worktree.c, worktree.c): the main worktree first, then the
    /// linked ones with a readable gitdir file, sorted by path with core.ignorecase's rule; prunable when the
    /// recorded location no longer exists (unless locked). Null for anything unusual.
    /// </summary>
    private static NativeWorktrees? ReadWorktrees(Repository repo, RepositoryLocation repository, Configuration config)
    {
        var common = Path.TrimEndingDirectorySeparator(repository.CommonDirectory);
        var bare = config.Get<bool>("core.bare")?.Value == true;
        if (bare != repo.Info.IsBare)
            return null;
        var mainPath = Path.GetFileName(common) == ".git" ? Path.GetDirectoryName(common)! : common;
        var items = new List<NativeWorktree>();
        if (bare)
            items.Add(new NativeWorktree(new Worktree(Path.GetFullPath(mainPath), null, null, true, true, false, false, null, false, null),
                ReadHeadRef(Path.Combine(common, "HEAD"))));
        else if (Head(repo, Path.Combine(common, "HEAD")) is { } mainHead)
            items.Add(new NativeWorktree(new Worktree(Path.GetFullPath(mainPath), mainHead.Id, ShortBranch(mainHead.Ref), true, false,
                mainHead.Ref == null, false, null, false, null), mainHead.Ref));
        else
            return null;

        var linked = new List<NativeWorktree>();
        var metadata = Path.Combine(common, "worktrees");
        if (Directory.Exists(metadata))
        {
            foreach (var entry in Directory.EnumerateDirectories(metadata))
            {
                var gitdir = Path.Combine(entry, "gitdir");
                if (!File.Exists(gitdir))
                    continue; // Git skips entries without a readable gitdir file.
                var recorded = File.ReadAllText(gitdir).TrimEnd();
                if (recorded.Length == 0 || !Path.IsPathFullyQualified(recorded))
                    return null;
                var path = recorded.EndsWith("/.git", StringComparison.Ordinal) ? recorded[..^5] : recorded;
                if (Head(repo, Path.Combine(entry, "HEAD")) is not { } head)
                    return null;
                var lockFile = Path.Combine(entry, "locked");
                var locked = File.Exists(lockFile);
                string? lockReason = null;
                if (locked)
                {
                    var reason = File.ReadAllText(lockFile);
                    if (reason.Contains('\n') && reason.TrimEnd('\n').Contains('\n'))
                        return null;
                    lockReason = reason.TrimEnd('\n');
                }
                var prunable = !locked && !File.Exists(recorded) && !Directory.Exists(recorded);
                linked.Add(new NativeWorktree(new Worktree(Path.GetFullPath(path), head.Id, ShortBranch(head.Ref), false, false,
                    head.Ref == null, locked, locked ? lockReason : null, prunable,
                    prunable ? "gitdir file points to non-existent location" : null), head.Ref));
            }
        }
        var ignoreCase = config.Get<bool>("core.ignorecase")?.Value == true;
        linked.Sort((left, right) => ComparePaths(left.Worktree.Path, right.Worktree.Path, ignoreCase));
        items.AddRange(linked);
        return new NativeWorktrees(items);
    }

    /// <summary>fspathcmp: strcmp, or strcasecmp (ASCII case folding) with core.ignorecase.</summary>
    private static int ComparePaths(string left, string right, bool ignoreCase)
    {
        var a = Encoding.UTF8.GetBytes(left.Replace('\\', '/'));
        var b = Encoding.UTF8.GetBytes(right.Replace('\\', '/'));
        for (var index = 0; index < Math.Min(a.Length, b.Length); index++)
        {
            int x = a[index], y = b[index];
            if (ignoreCase)
            {
                x = x is >= 'A' and <= 'Z' ? x + 32 : x;
                y = y is >= 'A' and <= 'Z' ? y + 32 : y;
            }
            if (x != y)
                return x - y;
        }
        return a.Length - b.Length;
    }

    private sealed record HeadState(string Id, string? Ref);

    /// <summary>A worktree's HEAD: (object ID or zeros when unborn, symbolic target or null when detached).</summary>
    private static HeadState? Head(Repository repo, string headFile)
    {
        var text = File.ReadAllText(headFile).TrimEnd('\n', '\r');
        if (text.StartsWith("ref: ", StringComparison.Ordinal))
        {
            var target = text[5..];
            if (!target.StartsWith("refs/heads/", StringComparison.Ordinal))
                return null;
            var reference = repo.Refs[target];
            if (reference == null)
                return new HeadState(new string('0', 40), target);
            return reference is DirectReference { TargetIdentifier: { Length: 40 } id } ? new HeadState(id, target) : null;
        }
        return text.Length == 40 && text.AsSpan().IndexOfAnyExcept("0123456789abcdef") < 0 ? new HeadState(text, null) : null;
    }

    private static string? ReadHeadRef(string headFile)
    {
        var text = File.ReadAllText(headFile).TrimEnd('\n', '\r');
        return text.StartsWith("ref: ", StringComparison.Ordinal) ? text[5..] : null;
    }

    private static bool HasEntries(string directory) =>
        Directory.Exists(directory) && Directory.EnumerateFileSystemEntries(directory).Any();

    /// <summary>Git reports real paths (symbolic links resolved); paths through links are left to Git.</summary>
    private static bool HasLinkInPath(string path)
    {
        for (var current = new DirectoryInfo(Path.GetFullPath(path)); current != null; current = current.Parent)
            if (current.Exists && current.LinkTarget != null)
                return true;
        return false;
    }
}
