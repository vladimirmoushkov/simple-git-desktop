using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Caching;
using GitWorktreeClient.Workspace.Settings;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Workspace.Header;

/// <summary>
/// The commits card's reads, cached by repository and the commit IDs of HEAD and its upstream. Opening the card first
/// resolves the two IDs in-process (<see cref="GitRepository.ReadSyncTipsAsync"/>, no Git process); a side whose range
/// is cached for them is not read again, so reopening the card over an unchanged branch starts no Git process. A range
/// is stored under the IDs Core read it between, never under IDs resolved earlier. The commits no remote has depend on
/// every remote-tracking branch, so they are cached only until the next status refresh (<c>generation</c>). Worker
/// threads; the cache is thread-safe.
/// </summary>
public sealed class SyncCardReads
{
    private enum Side { Outgoing, Incoming, Unpublished }

    private sealed record Key(string Repository, Side Side, string? Head, string? Upstream, int Generation);

    private readonly LruCache<Key, GitCommitRange> _ranges = new(48, comparer: null);
    private int _rangeReads;

    /// <summary>Ranges read from Git so far (the self-checks and tests count cache misses with it).</summary>
    public int RangeReads => Volatile.Read(ref _rangeReads);

    /// <summary>Reads what <paramref name="needs"/> asks for. <paramref name="generation"/> is the workspace's refresh count.</summary>
    public async Task<SyncCardData> ReadAsync(WorkspaceSession session, SyncCardNeeds needs, int generation, CancellationToken token)
    {
        var git = session.Git;
        var location = session.Location;
        var repository = PathKeys.Normalize(location.CommonDirectory);
        var tips = await git.ReadSyncTipsAsync(location, token).ConfigureAwait(false);

        Task<GitCommitRange>? Range(Side side, SyncCardNeeds flag, Func<Task<GitCommitRange>> read)
        {
            if (!needs.HasFlag(flag))
                return null;
            var unpublished = side == Side.Unpublished;
            var key = new Key(repository, side, tips.Head, unpublished ? null : tips.Upstream, unpublished ? generation : 0);
            if (_ranges.TryGet(key, out var cached))
                return Task.FromResult(cached);
            return ReadAndStoreAsync();

            async Task<GitCommitRange> ReadAndStoreAsync()
            {
                var range = await read().ConfigureAwait(false);
                Interlocked.Increment(ref _rangeReads);
                _ranges.Set(key with { Head = range.Head, Upstream = unpublished ? null : range.Upstream }, range);
                return range;
            }
        }

        var outgoing = Range(Side.Outgoing, SyncCardNeeds.Outgoing,
            () => git.ListOutgoingCommitsAsync(location, SyncCardRules.RowLimit, token));
        var incoming = Range(Side.Incoming, SyncCardNeeds.Incoming,
            () => git.ListIncomingCommitsAsync(location, SyncCardRules.RowLimit, token));
        var unpublishedRead = Range(Side.Unpublished, SyncCardNeeds.Unpublished,
            () => git.ListUnpublishedCommitsAsync(location, SyncCardRules.RowLimit, token));
        // A diverged branch reads both sides at once (two processes in parallel).
        var outgoingRange = outgoing == null ? null : await outgoing.ConfigureAwait(false);
        var incomingRange = incoming == null ? null : await incoming.ConfigureAwait(false);
        var unpublishedRange = unpublishedRead == null ? null : await unpublishedRead.ConfigureAwait(false);
        DateTimeOffset? fetched = null;
        if (needs.HasFlag(SyncCardNeeds.Fetch))
        {
            token.ThrowIfCancellationRequested();
            fetched = GitRepository.ReadLastFetchTime(location);
        }
        return new SyncCardData(outgoingRange, incomingRange, unpublishedRange, fetched, tips);
    }
}
