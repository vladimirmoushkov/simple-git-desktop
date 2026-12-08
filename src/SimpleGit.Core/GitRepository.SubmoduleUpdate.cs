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
}
