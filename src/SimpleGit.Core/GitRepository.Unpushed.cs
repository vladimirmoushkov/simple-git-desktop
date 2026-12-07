using System.Collections.Concurrent;

namespace SimpleGit.Core;

/// <summary>
/// Commits on the checkout's branch that its upstream does not contain: <c>git rev-list @{upstream}..HEAD</c>.
/// <see cref="Ids"/> are in Git's output order and hold at most the requested limit; <see cref="Truncated"/> says
/// that more exist. Empty when HEAD is unborn or detached, or the branch has no upstream (or its upstream ref is missing).
/// </summary>
public sealed record GitUnpushedCommits(IReadOnlyList<string> Ids, bool Truncated)
{
    public static GitUnpushedCommits None { get; } = new([], false);
}

public sealed partial class GitRepository
{
    /// <summary>Default for <see cref="ListUnpushedCommitsAsync"/>.</summary>
    public const int UnpushedCommitLimit = 2000;

    private readonly ConcurrentDictionary<string, (GitRepositoryStamp Stamp, int Limit, GitUnpushedCommits Result)> _unpushed =
        new(StringComparer.Ordinal);

    /// <summary>
    /// IDs reachable from HEAD and not from its upstream (<c>git rev-list --max-count=limit @{upstream}..HEAD</c>),
    /// including commits that arrived through merges. One Git process (the real binary, never on the calling thread);
    /// the answer is reused while HEAD, references and configuration are unchanged (<see cref="ReadRepositoryStamp"/>).
    /// </summary>
    public async Task<GitUnpushedCommits> ListUnpushedCommitsAsync(RepositoryLocation repository, int limit = UnpushedCommitLimit,
        CancellationToken token = default)
    {
        ArgumentOutOfRangeException.ThrowIfNegativeOrZero(limit);
        if (repository.WorktreePath == null)
            return GitUnpushedCommits.None;
        var stamp = await Task.Run(() => ReadRepositoryStamp(repository), token).ConfigureAwait(false);
        if (ReadOptions.CacheUnpushed && _unpushed.TryGetValue(repository.GitDirectory, out var cached) && cached.Limit == limit &&
            (stamp.CompareTo(cached.Stamp) & (GitRepositoryChanges.Head | GitRepositoryChanges.References | GitRepositoryChanges.Configuration)) == 0)
            return cached.Result;

        var result = await _git.RunAsync(repository.WorktreePath,
            ["rev-list", $"--max-count={limit + 1}", "@{upstream}..HEAD", "--"], token).ConfigureAwait(false);
        GitUnpushedCommits commits;
        if (result.ExitCode == 128 && IsMissingUpstream(result.Error))
            commits = GitUnpushedCommits.None;
        else
        {
            result.EnsureSuccess();
            var ids = Lines(result.Output);
            commits = ids.Length > limit ? new GitUnpushedCommits(ids[..limit], true) : new GitUnpushedCommits(ids, false);
        }
        _unpushed[repository.GitDirectory] = (stamp, limit, commits);
        return commits;
    }

    /// <summary>
    /// Git's answers (LC_ALL=C) when there is nothing to compare against: older Git (2.39) gives them with exit 128 even
    /// to <c>rev-parse --verify --quiet @{upstream}</c>, which newer Git answers with a quiet exit 1.
    /// </summary>
    internal static bool IsMissingUpstream(string error)
    {
        var message = error.Trim();
        return message.StartsWith("fatal: no upstream configured for branch ", StringComparison.Ordinal) ||
               message.StartsWith("fatal: HEAD does not point to a branch", StringComparison.Ordinal) ||
               message.StartsWith("fatal: no such branch: ", StringComparison.Ordinal) ||
               message.StartsWith("fatal: upstream branch ", StringComparison.Ordinal) && message.Contains("not stored as a remote-tracking branch", StringComparison.Ordinal) ||
               message == "fatal: bad revision '@{upstream}..HEAD'";
    }
}
