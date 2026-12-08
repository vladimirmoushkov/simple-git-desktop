namespace SimpleGit.Core;

/// <summary>
/// Submodule writes, each through the superproject's write lock and with Git's progress: initialize (clone and check out
/// the recorded commit), check out the recorded commit again, check out the latest commit of the tracked branch, and copy
/// the URL from <c>.gitmodules</c> into the configuration. A transfer can be cancelled while data moves (fetch rules);
/// once Git checks out files the write runs to completion.
/// </summary>
public sealed partial class GitRepository
{
    /// <summary>
    /// <c>git submodule update --init --recursive -- &lt;paths&gt;</c>: registers the submodules, clones them and checks out
    /// the commits the superproject records (and their own submodules).
    /// </summary>
    public Task InitializeSubmodulesAsync(RepositoryLocation checkout, IReadOnlyList<string> paths, IProgress<GitProgress>? progress,
        CancellationToken token)
    {
        if (paths.Count == 0)
            throw new ArgumentException("Choose a submodule to initialize.", nameof(paths));
        return InWriteLockAsync(checkout, () => RunTrackedAsync(checkout, RequireWorktree(checkout),
            ["submodule", "update", "--init", "--recursive", "--progress", "--", .. paths], TrackedOperation.Fetch, progress, token, null),
            token, progress);
    }

    /// <summary>
    /// <c>git submodule update --recursive -- &lt;paths&gt;</c>: checks out the commit the superproject records in each
    /// initialized submodule (every one when <paramref name="paths"/> is empty), detached, as after a clone. Git fetches in
    /// a submodule that lacks the commit. Uninitialized submodules are left alone.
    /// </summary>
    public Task CheckOutRecordedSubmodulesAsync(RepositoryLocation checkout, IReadOnlyList<string> paths, IProgress<GitProgress>? progress,
        CancellationToken token) =>
        InWriteLockAsync(checkout, () => RunTrackedAsync(checkout, RequireWorktree(checkout),
            ["submodule", "update", "--recursive", "--progress", "--", .. paths], TrackedOperation.Fetch, progress, token, null),
            token, progress);

    /// <summary>
    /// <c>git submodule update --remote -- &lt;path&gt;</c>: fetches the submodule and checks out the tip of the branch
    /// <c>.gitmodules</c> names for it (the remote's HEAD without one), detached. The superproject then shows the
    /// submodule as moved, ready to stage.
    /// </summary>
    public Task CheckOutLatestSubmoduleAsync(RepositoryLocation checkout, string path, IProgress<GitProgress>? progress,
        CancellationToken token) =>
        InWriteLockAsync(checkout, () => RunTrackedAsync(checkout, RequireWorktree(checkout),
            ["submodule", "update", "--remote", "--progress", "--", path], TrackedOperation.Fetch, progress, token, null),
            token, progress);

    /// <summary><c>git submodule sync --recursive -- &lt;path&gt;</c>: the URL in <c>.gitmodules</c> replaces the configured one.</summary>
    public Task SyncSubmoduleUrlAsync(RepositoryLocation checkout, string path) =>
        MutateAsync(checkout, ["submodule", "sync", "--recursive", "--", path], workingTree: true);

    /// <summary>
    /// <c>git submodule add [-b &lt;branch&gt;] -- &lt;url&gt; &lt;path&gt;</c>: clones the repository into
    /// <paramref name="path"/> (relative to the checkout, '/'), records it in <c>.gitmodules</c> and stages both. Cancel
    /// works while data moves; Git writes <c>.gitmodules</c> and the index only after the clone, so a stopped add removes
    /// the folder and the submodule's Git directory it had made and leaves nothing staged.
    /// </summary>
    public Task AddSubmoduleAsync(RepositoryLocation checkout, string url, string path, string? branch, IProgress<GitProgress>? progress,
        CancellationToken token)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(url);
        var relative = SubmodulePath(path);
        return InWriteLockAsync(checkout, async () =>
        {
            var worktree = RequireWorktree(checkout);
            var folder = Path.GetFullPath(Path.Combine(worktree, relative));
            var where = await _git.RunAsync(worktree, ["rev-parse", "--path-format=absolute", "--git-path", $"modules/{relative}"], token)
                .ConfigureAwait(false);
            where.EnsureSuccess();
            var modules = Path.GetFullPath(where.Output.Trim());
            var folderExisted = Directory.Exists(folder);
            var modulesExisted = Directory.Exists(modules);
            IReadOnlyList<string> args = branch is { Length: > 0 }
                ? ["submodule", "add", "--progress", "-b", branch, "--", url, relative]
                : ["submodule", "add", "--progress", "--", url, relative];
            try
            {
                await RunTrackedAsync(checkout, worktree, args, TrackedOperation.Fetch, progress, token, null).ConfigureAwait(false);
            }
            catch (OperationCanceledException)
            {
                if (!modulesExisted)
                    RemoveClone(modules, existed: false);
                if (!folderExisted)
                    RemoveClone(folder, existed: false);
                throw;
            }
        }, token, progress);
    }

    /// <summary>
    /// Removes a submodule from the superproject: <c>git submodule deinit --force</c> (its checkout is emptied, changes
    /// inside it are discarded), then <c>git rm</c> (the gitlink and its <c>.gitmodules</c> section, staged). Git keeps the
    /// submodule's own repository under <c>.git/modules</c>, so its commits stay.
    /// </summary>
    public Task RemoveSubmoduleAsync(RepositoryLocation checkout, string path)
    {
        var relative = SubmodulePath(path);
        return InWriteLockAsync(checkout, async () =>
        {
            var worktree = RequireWorktree(checkout);
            await RunMutationAsync(worktree, ["submodule", "deinit", "--force", "--", relative], literal: true, interactive: false)
                .ConfigureAwait(false);
            await RunMutationAsync(worktree, ["rm", "--quiet", "--", relative], literal: true, interactive: false).ConfigureAwait(false);
        });
    }

    /// <summary>A submodule path inside the checkout, with '/': not empty, not rooted, no "." or ".." part.</summary>
    public static string SubmodulePath(string path)
    {
        var relative = (path ?? "").Trim().Replace('\\', '/').Trim('/');
        if (relative.Length == 0 || Path.IsPathRooted(relative) || relative.Contains(':', StringComparison.Ordinal) ||
            relative.Split('/').Any(part => part is "" or "." or ".." || part.Equals(".git", StringComparison.OrdinalIgnoreCase)))
            throw new ArgumentException("Choose a folder inside this checkout, such as libs/web.", nameof(path));
        return relative;
    }
}
