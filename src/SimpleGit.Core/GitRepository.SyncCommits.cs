using System.Globalization;
using LibGit2Sharp;

namespace SimpleGit.Core;

/// <summary>
/// The two commits a sync compares: the checkout's HEAD and its upstream (<c>@{upstream}</c>). Either is null when it
/// does not resolve: an unborn HEAD, a detached HEAD or a branch without an upstream, an upstream ref that is gone.
/// </summary>
public sealed record GitSyncTips(string? Head, string? Upstream)
{
    public static GitSyncTips None { get; } = new(null, null);
}

/// <summary>
/// One side of a sync: the commits a push sends or a pull brings, newest first (Git's default order), with subject,
/// author and date. <see cref="Commits"/> holds at most the requested limit and <see cref="Count"/> is the number of
/// commits in the whole range. <see cref="Head"/> and <see cref="Upstream"/> are the commit IDs the range was read
/// between (the upstream is null for <see cref="GitRepository.ListUnpublishedCommitsAsync"/>, which compares HEAD with
/// every remote-tracking branch).
/// </summary>
public sealed record GitCommitRange(string? Head, string? Upstream, IReadOnlyList<Commit> Commits, int Count)
{
    public static GitCommitRange None { get; } = new(null, null, [], 0);

    /// <summary>More commits exist than <see cref="Commits"/> holds.</summary>
    public bool Truncated => Count > Commits.Count;
}

public sealed partial class GitRepository
{
    /// <summary>Default for the sync ranges: the commits card shows six rows per side.</summary>
    public const int SyncCommitLimit = 6;

    /// <summary>
    /// HEAD and its upstream as commit IDs, what <c>git rev-parse --verify HEAD^{commit}</c> and
    /// <c>git rev-parse --verify @{upstream}^{commit}</c> return. Read in-process (libgit2 resolves the upstream from
    /// <c>branch.&lt;name&gt;.remote</c> and <c>.merge</c> through the remote's fetch refspec, as Git does), with Git as the
    /// fallback when libgit2 cannot open the repository. No Git process on the usual path, so a caller can check a cache
    /// keyed by the two IDs before it reads anything else.
    /// </summary>
    public async Task<GitSyncTips> ReadSyncTipsAsync(RepositoryLocation repository, CancellationToken token = default)
    {
        if (ReadOptions.SyncTips != ReadRoute.Command &&
            await Task.Run(() => TryReadSyncTips(repository), token).ConfigureAwait(false) is { } native)
            return native;
        var directory = repository.CommandDirectory;
        var head = await _git.RunAsync(directory, ["rev-parse", "--verify", "--quiet", "HEAD^{commit}"], token).ConfigureAwait(false);
        head.EnsureSuccess(1);
        if (head.ExitCode != 0 || repository.WorktreePath == null)
            return new GitSyncTips(head.ExitCode == 0 ? head.Output.Trim() : null, null);
        var upstream = await _git.RunAsync(directory, ["rev-parse", "--verify", "--quiet", "@{upstream}^{commit}"], token)
            .ConfigureAwait(false);
        // Exit 1 without output: detached, no upstream configured, or its ref is gone. Older Git (2.39, the Git of
        // Debian 12 and of Apple's Command Line Tools) exits 128 with a message for the first two instead.
        if (upstream.ExitCode == 128 && IsMissingUpstream(upstream.Error))
            return new GitSyncTips(head.Output.Trim(), null);
        upstream.EnsureSuccess(1);
        return new GitSyncTips(head.Output.Trim(), upstream.ExitCode == 0 ? upstream.Output.Trim() : null);
    }

    private GitSyncTips? TryReadSyncTips(RepositoryLocation repository)
    {
        try
        {
            using var lease = _handles.Open(repository.CommandDirectory, repository);
            var repo = lease.Repository;
            if (repo.Info.IsHeadUnborn)
                return GitSyncTips.None;
            var head = repo.Head;
            if (head.Tip is not { } tip)
                return null;
            // A bare repository has no checkout to compare; a detached HEAD has no upstream.
            if (repository.WorktreePath == null || repo.Info.IsHeadDetached)
                return new GitSyncTips(tip.Sha, null);
            return new GitSyncTips(tip.Sha, head.TrackedBranch?.Tip?.Sha);
        }
        catch (Exception ex) when (IsNativeWorkspaceReadError(ex))
        {
            return null;
        }
    }

    /// <summary>
    /// What a pull brings: commits on the upstream that HEAD does not contain (<c>git log HEAD..@{upstream}</c>), at most
    /// <paramref name="limit"/> of them with the exact <see cref="GitCommitRange.Count"/>. The range is read between the
    /// IDs of <see cref="ReadSyncTipsAsync"/>, which the result names, so a cache keyed by them never holds a range read
    /// for other tips. Empty when HEAD is unborn or detached or the branch has no upstream (or its ref is gone).
    /// </summary>
    public async Task<GitCommitRange> ListIncomingCommitsAsync(RepositoryLocation repository, int limit = SyncCommitLimit,
        CancellationToken token = default)
    {
        ArgumentOutOfRangeException.ThrowIfNegativeOrZero(limit);
        var tips = await ReadSyncTipsAsync(repository, token).ConfigureAwait(false);
        if (tips is not { Head: { } head, Upstream: { } upstream })
            return new GitCommitRange(tips.Head, tips.Upstream, [], 0);
        return await ReadRangeAsync(repository, head, upstream, [$"{head}..{upstream}"], limit, token).ConfigureAwait(false);
    }

    /// <summary>
    /// What a push sends: commits on HEAD that its upstream does not contain (<c>git log @{upstream}..HEAD</c>, the set
    /// <see cref="ListUnpushedCommitsAsync"/> lists by ID), with subject, author and date. Same rules as
    /// <see cref="ListIncomingCommitsAsync"/>.
    /// </summary>
    public async Task<GitCommitRange> ListOutgoingCommitsAsync(RepositoryLocation repository, int limit = SyncCommitLimit,
        CancellationToken token = default)
    {
        ArgumentOutOfRangeException.ThrowIfNegativeOrZero(limit);
        var tips = await ReadSyncTipsAsync(repository, token).ConfigureAwait(false);
        if (tips is not { Head: { } head, Upstream: { } upstream })
            return new GitCommitRange(tips.Head, tips.Upstream, [], 0);
        return await ReadRangeAsync(repository, head, upstream, [$"{upstream}..{head}"], limit, token).ConfigureAwait(false);
    }

    /// <summary>
    /// What publishing a branch without an upstream sends that no remote has yet: commits on HEAD that no
    /// remote-tracking branch contains (<c>git log HEAD --not --remotes</c>, the rule of the composer's "Not published"
    /// strip). Empty when HEAD is unborn. <see cref="GitCommitRange.Upstream"/> is null.
    /// </summary>
    public async Task<GitCommitRange> ListUnpublishedCommitsAsync(RepositoryLocation repository, int limit = SyncCommitLimit,
        CancellationToken token = default)
    {
        ArgumentOutOfRangeException.ThrowIfNegativeOrZero(limit);
        var tips = await ReadSyncTipsAsync(repository, token).ConfigureAwait(false);
        if (tips.Head is not { } head)
            return GitCommitRange.None;
        return await ReadRangeAsync(repository, head, null, [head, "--not", "--remotes"], limit, token).ConfigureAwait(false);
    }

    /// <summary>
    /// One <c>git log</c> for up to <paramref name="limit"/> commits of the range, and a <c>git rev-list --count</c> only
    /// when the range holds more (so the usual short range costs one process).
    /// </summary>
    private async Task<GitCommitRange> ReadRangeAsync(RepositoryLocation repository, string head, string? upstream,
        IReadOnlyList<string> range, int limit, CancellationToken token)
    {
        var directory = repository.CommandDirectory;
        var result = await _git.RunAsync(directory, ["log", $"--max-count={limit + 1}", "-z", "--no-notes",
            "--format=%H%x00%P%x00%an%x00%aI%x00%s", "--encoding=UTF-8", .. range, "--"], token).ConfigureAwait(false);
        result.EnsureSuccess();
        var fields = result.Output.Split('\0');
        var commits = new List<Commit>(Math.Min(limit + 1, 16));
        for (var index = 0; index + 4 < fields.Length; index += 5)
            commits.Add(new Commit(fields[index].Trim('\n'), fields[index + 1].Split(' ', StringSplitOptions.RemoveEmptyEntries),
                fields[index + 2], fields[index + 3], fields[index + 4]));
        if (commits.Count <= limit)
            return new GitCommitRange(head, upstream, commits, commits.Count);

        var counted = await _git.RunAsync(directory, ["rev-list", "--count", .. range, "--"], token).ConfigureAwait(false);
        counted.EnsureSuccess();
        var count = int.Parse(counted.Output.AsSpan().Trim(), NumberStyles.Integer, CultureInfo.InvariantCulture);
        return new GitCommitRange(head, upstream, commits[..limit], Math.Max(count, limit + 1));
    }

    /// <summary>
    /// When this repository last fetched: the newest modification time of <c>FETCH_HEAD</c> in the common Git directory
    /// and in every linked worktree's Git directory (Git writes it where the fetch ran). Null when no fetch has run.
    /// File system only; call it off the UI thread.
    /// </summary>
    public static DateTimeOffset? ReadLastFetchTime(RepositoryLocation repository)
    {
        DateTime? newest = null;
        void Consider(string file)
        {
            try
            {
                var info = new FileInfo(file);
                if (info.Exists && (newest == null || info.LastWriteTimeUtc > newest))
                    newest = info.LastWriteTimeUtc;
            }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or ArgumentException or NotSupportedException)
            {
                // An unreadable entry does not count as a fetch.
            }
        }
        Consider(Path.Combine(repository.CommonDirectory, "FETCH_HEAD"));
        Consider(Path.Combine(repository.GitDirectory, "FETCH_HEAD"));
        var worktrees = Path.Combine(repository.CommonDirectory, "worktrees");
        try
        {
            if (Directory.Exists(worktrees))
                foreach (var entry in Directory.EnumerateDirectories(worktrees))
                    Consider(Path.Combine(entry, "FETCH_HEAD"));
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
        }
        return newest is { } time ? new DateTimeOffset(DateTime.SpecifyKind(time, DateTimeKind.Utc)) : null;
    }
}
