using GitWorktreeClient.Core;

namespace GitWorktreeClient.Workspace.Header;

/// <summary>A local branch's upstream and its ahead/behind counts at the last fetch.</summary>
public sealed record BranchTracking(string Upstream, int? Ahead, int? Behind)
{
    /// <summary>The upstream ref no longer exists (deleted on the remote and pruned).</summary>
    public bool IsGone => Ahead == null;
}

/// <summary>Upstream details of every local branch, and the remote-tracking branch names.</summary>
public sealed record BranchDetails(IReadOnlyDictionary<string, BranchTracking> Tracking, IReadOnlyList<string> RemoteBranches)
{
    public static BranchDetails Empty { get; } = new(new Dictionary<string, BranchTracking>(StringComparer.Ordinal), []);
}

/// <summary>
/// Reads branch upstreams, ahead/behind counts and remote-tracking branches, off the UI thread.
/// <para>
/// Core's <see cref="GitRepository.ListBranchesAsync"/> returns only names and worktrees. Until Core reports upstream
/// and track information (<c>for-each-ref %(upstream:short) %(upstream:track)</c>), this reads them with a short-lived,
/// read-only libgit2 handle that is disposed before returning, so no pack file stays open across a write. When libgit2
/// cannot read the repository the flyout simply shows branches without upstream details.
/// </para>
/// </summary>
public static class BranchInventory
{
    public static Task<BranchDetails> ReadAsync(RepositoryLocation location, CancellationToken token) =>
        Task.Run(() => Read(location, token), token);

    public static BranchDetails Read(RepositoryLocation location, CancellationToken token)
    {
        try
        {
            using var repository = new LibGit2Sharp.Repository(location.GitDirectory);
            var tracking = new Dictionary<string, BranchTracking>(StringComparer.Ordinal);
            var remotes = new List<string>();
            foreach (var branch in repository.Branches)
            {
                token.ThrowIfCancellationRequested();
                if (branch.IsRemote)
                {
                    if (!branch.FriendlyName.EndsWith("/HEAD", StringComparison.Ordinal))
                        remotes.Add(branch.FriendlyName);
                    continue;
                }
                if (!branch.IsTracking || branch.TrackedBranch is not { } upstream)
                    continue;
                int? ahead = null, behind = null;
                if (upstream.Tip != null && branch.Tip != null)
                {
                    var details = branch.TrackingDetails;
                    ahead = details.AheadBy;
                    behind = details.BehindBy;
                }
                tracking[branch.FriendlyName] = new BranchTracking(upstream.FriendlyName, ahead, behind);
            }
            remotes.Sort(StringComparer.Ordinal);
            return new BranchDetails(tracking, remotes);
        }
        catch (OperationCanceledException)
        {
            throw;
        }
        catch (Exception ex) when (ex is LibGit2Sharp.LibGit2SharpException or IOException or UnauthorizedAccessException
                                       or DllNotFoundException or TypeInitializationException or InvalidOperationException)
        {
            return BranchDetails.Empty;
        }
    }
}
