namespace GitWorktreeClient.Core;

/// <summary>
/// Long operations with progress and phase-aware cancellation. Transfers (fetch, pull, push, clone) can be
/// cancelled while data is moving; once Git updates local state (references, the index, the working tree)
/// the operation runs to completion and <see cref="GitProgress.CanCancel"/> is false. Local writes can be
/// cancelled only while they wait for another write to the same repository.
/// </summary>
public sealed partial class GitRepository
{
    /// <summary>Fetch with progress. Cancellation stops the transfer; references are updated atomically or not at all.</summary>
    public Task FetchAsync(RepositoryLocation repository, IProgress<GitProgress>? progress, CancellationToken token,
        IReadOnlyDictionary<string, GitAuthentication>? authentication = null) =>
        InWriteLockAsync(repository, async () =>
        {
            var directory = repository.CommandDirectory;
            var remote = authentication is { Count: > 0 } ? await FetchRemoteAsync(directory, token).ConfigureAwait(false) : null;
            var profile = AuthenticationFor(authentication, remote);
            await RunTrackedAsync(repository, directory, profile == null ? ["fetch", "--progress", "--atomic"] : ["fetch", "--progress", "--atomic", "--", remote!],
                TrackedOperation.Fetch, progress, token, profile).ConfigureAwait(false);
        }, token, progress);

    /// <summary>Fast-forward pull with progress. Cancellable during the fetch; the working tree update runs to completion.</summary>
    public Task PullAsync(RepositoryLocation repository, IProgress<GitProgress>? progress, CancellationToken token,
        IReadOnlyDictionary<string, GitAuthentication>? authentication = null) =>
        InWriteLockAsync(repository, async () =>
        {
            var directory = RequireWorktree(repository);
            var remote = authentication is { Count: > 0 } ? await FetchRemoteAsync(directory, token).ConfigureAwait(false) : null;
            var profile = AuthenticationFor(authentication, remote);
            await RunTrackedAsync(repository, directory, profile == null
                    ? ["pull", "--progress", "--ff-only", "--no-rebase"]
                    : ["-c", "fetch.all=false", "pull", "--progress", "--ff-only", "--no-rebase"],
                TrackedOperation.Pull, progress, token, profile).ConfigureAwait(false);
        }, token, progress);

    /// <summary>Push with progress. Cancellable until every object has been sent; the remote then decides.</summary>
    public Task PushAsync(RepositoryLocation repository, string branch, string? firstRemote, IProgress<GitProgress>? progress,
        CancellationToken token, IReadOnlyDictionary<string, GitAuthentication>? authentication = null) =>
        InWriteLockAsync(repository, async () =>
        {
            var directory = RequireWorktree(repository);
            var tracking = await FindUpstreamAsync(directory, branch, token).ConfigureAwait(false);
            if (tracking != null)
            {
                await RunTrackedAsync(repository, directory, ["push", "--progress", "--", tracking.Remote, $"refs/heads/{branch}:{tracking.RemoteRef}"],
                    TrackedOperation.Push, progress, token, AuthenticationFor(authentication, tracking.Remote)).ConfigureAwait(false);
                return;
            }
            if (string.IsNullOrWhiteSpace(firstRemote))
                throw new GitException("Choose a remote to publish this branch.", -1);
            await RunTrackedAsync(repository, directory, ["push", "--progress", "--set-upstream", "--", firstRemote, $"refs/heads/{branch}:refs/heads/{branch}"],
                TrackedOperation.Push, progress, token, AuthenticationFor(authentication, firstRemote)).ConfigureAwait(false);
        }, token, progress);

    /// <summary>
    /// <see cref="RewriteRemoteAsync(RepositoryLocation, RemoteRewrite, GitAuthentication?)"/> with progress. The checks
    /// (checkout, upstream, push URL, divergence) run first and honour <paramref name="token"/>; the push itself uses the
    /// same lease (<c>--force-with-lease</c>) and push phase rules: cancellable until every object is written. A stopped
    /// push changes neither repository, and the prepared rewrite stays valid for a later attempt.
    /// </summary>
    public Task RewriteRemoteAsync(RepositoryLocation repository, RemoteRewrite rewrite, IProgress<GitProgress>? progress,
        CancellationToken token, GitAuthentication? authentication = null) =>
        InWriteLockAsync(repository, async () =>
        {
            EnsureObjectId(rewrite.ExpectedRemoteCommit);
            token.ThrowIfCancellationRequested();
            var directory = await VerifyCheckoutAsync(repository, rewrite.Branch, rewrite.LocalCommit).ConfigureAwait(false);
            var upstream = await FindUpstreamAsync(directory, rewrite.Branch, token).ConfigureAwait(false);
            if (upstream == null || upstream.Remote == "." || upstream.Remote != rewrite.Remote || upstream.RemoteRef != rewrite.RemoteRef ||
                await ReadPushUrlAsync(directory, rewrite.Remote, token).ConfigureAwait(false) != rewrite.PushUrl)
                throw new GitException("The upstream changed. Review the current target before rewriting it.", 1);
            await RequireSmallRewriteAsync(directory, rewrite.LocalCommit, rewrite.ExpectedRemoteCommit, token).ConfigureAwait(false);
            await RunTrackedAsync(repository, directory,
                ["push", "--progress", $"--force-with-lease={rewrite.RemoteRef}:{rewrite.ExpectedRemoteCommit}", "--",
                    rewrite.Remote, $"{rewrite.LocalCommit}:{rewrite.RemoteRef}"],
                TrackedOperation.Push, progress, token, authentication).ConfigureAwait(false);
        }, token, progress);

    /// <summary>Clone with progress. Cancellable throughout: the new directory is removed.</summary>
    public async Task<RepositoryLocation> CloneAsync(string remote, string directory, IProgress<GitProgress>? progress,
        CancellationToken token, GitAuthentication? authentication = null)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(remote);
        if (Uri.TryCreate(remote, UriKind.Absolute, out var uri) && uri.Scheme is "http" or "https"
            && (uri.UserInfo.Contains(':') || uri.Query.Length > 0))
            throw new ArgumentException("Enter the repository URL and sign in through Git Credential Manager.", nameof(remote));
        var path = Path.GetFullPath(directory);
        var parent = Path.GetDirectoryName(path) ?? throw new ArgumentException("Choose a parent folder.", nameof(directory));
        if (authentication != null)
            await Task.Run(() => authentication.Validate(remote), token).ConfigureAwait(false);
        var created = !Directory.Exists(path) || !Directory.EnumerateFileSystemEntries(path).Any();
        var existed = Directory.Exists(path);
        try
        {
            var environment = authentication == null ? null : await Task.Run(authentication.CommandEnvironment, token).ConfigureAwait(false);
            var args = authentication?.CommandArguments(["clone", "--progress", "--", remote, path]) ?? ["clone", "--progress", "--", remote, path];
            var result = await _git.RunTrackedAsync(parent, args, new ProgressTracker(TrackedOperation.Clone, progress), token,
                interactive: true, environment).ConfigureAwait(false);
            if (result == null)
                throw new OperationCanceledException(token);
            result.EnsureSuccess();
        }
        catch (OperationCanceledException) when (created)
        {
            RemoveClone(path, existed);
            throw;
        }
        return await OpenAsync(path, token).ConfigureAwait(false);
    }

    /// <summary>Switch with progress ("Updating files"). Runs to completion once started.</summary>
    public Task SwitchAsync(RepositoryLocation repository, string branch, IProgress<GitProgress>? progress, CancellationToken token) =>
        InWriteLockAsync(repository, () => RunTrackedAsync(repository, RequireWorktree(repository), ["switch", "--progress", "--", branch],
            TrackedOperation.Local, progress, CancellationToken.None, null), token, progress);

    /// <summary>Merge with progress. Runs to completion once started.</summary>
    public Task MergeBranchAsync(RepositoryLocation repository, string branch, string expectedHead, string source,
        IProgress<GitProgress>? progress, CancellationToken token) =>
        InWriteLockAsync(repository, async () =>
        {
            var directory = await VerifyCheckoutAsync(repository, branch, expectedHead).ConfigureAwait(false);
            await RunTrackedAsync(repository, directory, ["merge", "--progress", "--ff", "--no-edit", "--", $"refs/heads/{source}"],
                TrackedOperation.Local, progress, CancellationToken.None, null).ConfigureAwait(false);
        }, token, progress);

    /// <summary>Commit; <paramref name="token"/> applies only while waiting for another write to the repository.</summary>
    public Task CommitAsync(RepositoryLocation repository, string message, GitIdentity? defaultIdentity, IProgress<GitProgress>? progress,
        CancellationToken token)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(message);
        IReadOnlyList<string> args = defaultIdentity is { IsComplete: true } identity
            ? ["-c", $"user.name={identity.Name}", "-c", $"user.email={identity.Email}", "commit", "--message", message]
            : ["commit", "--message", message];
        return InWriteLockAsync(repository, () => RunTrackedAsync(repository, RequireWorktree(repository), args,
            TrackedOperation.Local, progress, CancellationToken.None, null), token, progress);
    }

    /// <summary>Adds a worktree; <paramref name="token"/> applies only while waiting for another write.</summary>
    public Task AddWorktreeAsync(RepositoryLocation repository, string path, string branch, string? startPoint,
        IProgress<GitProgress>? progress, CancellationToken token) =>
        InWriteLockAsync(repository, () => RunTrackedAsync(repository, repository.CommandDirectory, startPoint != null
                ? ["worktree", "add", "-b", branch, "--", Path.GetFullPath(path), startPoint]
                : ["worktree", "add", "--", Path.GetFullPath(path), branch],
            TrackedOperation.Local, progress, CancellationToken.None, null), token, progress);

    private async Task RunTrackedAsync(RepositoryLocation repository, string directory, IReadOnlyList<string> args,
        TrackedOperation operation, IProgress<GitProgress>? progress, CancellationToken token, GitAuthentication? authentication)
    {
        var environment = authentication == null ? null : await Task.Run(authentication.CommandEnvironment, token).ConfigureAwait(false);
        var started = DateTime.UtcNow;
        var result = await _git.RunTrackedAsync(directory, authentication?.CommandArguments(args) ?? args,
            new ProgressTracker(operation, progress), token, interactive: operation != TrackedOperation.Local, environment).ConfigureAwait(false);
        if (result == null)
        {
            if (LockResidue(repository, started) is { Count: > 0 } locks)
                throw new GitException("The operation was cancelled, but Git left these lock files: " + string.Join(", ", locks) +
                                       ". Remove them if no other Git command is running.", -1);
            throw new OperationCanceledException(token);
        }
        result.EnsureSuccess();
    }

    /// <summary>Lock files created since <paramref name="since"/> (what a stopped Git could leave behind).</summary>
    internal static IReadOnlyList<string> LockResidue(RepositoryLocation repository, DateTime since)
    {
        var found = new List<string>();
        void Check(string path)
        {
            var info = new FileInfo(path);
            if (info.Exists && info.CreationTimeUtc >= since.AddSeconds(-1))
                found.Add(path);
        }
        foreach (var root in new[] { repository.CommonDirectory, repository.GitDirectory }.Distinct(PathText.DefaultComparer))
        {
            foreach (var name in new[] { "index.lock", "packed-refs.lock", "config.lock", "shallow.lock", "HEAD.lock", "FETCH_HEAD.lock" })
                Check(Path.Combine(root, name));
            var refs = Path.Combine(root, "refs");
            if (Directory.Exists(refs))
                foreach (var file in Directory.EnumerateFiles(refs, "*.lock", SearchOption.AllDirectories))
                    Check(file);
        }
        return found;
    }

    private static void RemoveClone(string path, bool existed)
    {
        for (var attempt = 0; attempt < 10 && Directory.Exists(path); attempt++)
        {
            try
            {
                foreach (var file in Directory.EnumerateFiles(path, "*", new EnumerationOptions { RecurseSubdirectories = true, AttributesToSkip = FileAttributes.ReparsePoint }))
                    File.SetAttributes(file, FileAttributes.Normal);
                if (existed)
                {
                    foreach (var entry in Directory.EnumerateFileSystemEntries(path))
                    {
                        if (Directory.Exists(entry))
                            Directory.Delete(entry, recursive: true);
                        else
                            File.Delete(entry);
                    }
                    return;
                }
                Directory.Delete(path, recursive: true);
            }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
            {
                Thread.Sleep(200);
            }
        }
    }
}
