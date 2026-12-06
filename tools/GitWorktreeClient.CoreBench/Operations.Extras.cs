using A = GitWorktreeClient.Core;

namespace GitWorktreeClient.CoreBench;

/// <summary>Strategy-specific series (forced native, helper or command line) for the current Core.</summary>
internal sealed partial class Operations
{
    private readonly Dictionary<A.ReadRoute, A.GitRepository> _forced = [];

    /// <summary>A separate Core instance whose reads all use one route (own handle and helper pools).</summary>
    private A.GitRepository Forced(A.ReadRoute route)
    {
        if (_forced.TryGetValue(route, out var repository))
            return repository;
        repository = new A.GitRepository(_git);
        repository.ReadOptions.Status = route == A.ReadRoute.Helper ? A.ReadRoute.Command : route;
        repository.ReadOptions.CommitFiles = route;
        repository.ReadOptions.ObjectContent = route == A.ReadRoute.Native ? A.ReadRoute.Command : route;
        return _forced[route] = repository;
    }

    private IEnumerable<Strategy> ExtraStatusStrategies()
    {
        if (_location.WorktreePath == null)
            yield break;
        yield return new Strategy("current: native", async token => Text(await Forced(A.ReadRoute.Native).ReadWorkspaceStatusAsync(_location, token)));
        yield return new Strategy("current: git status", async token => Text(await Forced(A.ReadRoute.Command).ReadWorkspaceStatusAsync(_location, token)));
    }

    private IEnumerable<Strategy> ExtraFileStrategies(A.Commit commit, string? parent)
    {
        yield return new Strategy("current: native", async token => Text(await Forced(A.ReadRoute.Native).ListCommitFilesAsync(_location, commit, parent, token)));
        yield return new Strategy("current: helper", async token => Text(await Forced(A.ReadRoute.Helper).ListCommitFilesAsync(_location, commit, parent, token)));
        yield return new Strategy("current: new process", async token => Text(await Forced(A.ReadRoute.Command).ListCommitFilesAsync(_location, commit, parent, token)));
    }

    private IEnumerable<Strategy> ExtraSideStrategies(A.DiffRequest request)
    {
        yield return new Strategy("current: helper", async token => Text([await Forced(A.ReadRoute.Helper).ReadDiffSideAsync(request, true, token) ?? "<null>",
            await Forced(A.ReadRoute.Helper).ReadDiffSideAsync(request, false, token) ?? "<null>"]));
        yield return new Strategy("current: new process", async token => Text([await Forced(A.ReadRoute.Command).ReadDiffSideAsync(request, true, token) ?? "<null>",
            await Forced(A.ReadRoute.Command).ReadDiffSideAsync(request, false, token) ?? "<null>"]));
    }

    private A.GitRepositoryInventory? _previousInventory;

    private IEnumerable<Strategy> ExtraInventoryStrategies()
    {
        static string Describe(A.GitRepositoryInventory inventory) =>
            Text([Text(inventory.Branches), Text(inventory.Worktrees), Text(inventory.Remotes)]);
        yield return new Strategy("current: ReadInventoryAsync", async token => Describe(await _after.ReadInventoryAsync(_location, token)));
        yield return new Strategy("current: unchanged since last read", async token =>
            Describe(_previousInventory = await _after.ReadInventoryAsync(_location, _previousInventory, token)));
    }

    private IEnumerable<Operation> ExtraOperations()
    {
        var uncached = new A.GitRepository(_git);
        uncached.ReadOptions.CacheUnpushed = false;
        _forced[(A.ReadRoute)100] = uncached;
        yield return new Operation(_name, "unpushed", "ListUnpushedCommitsAsync (@{upstream}..HEAD, limit 2000)",
            [new Strategy("current: git rev-list", async token => Text((await uncached.ListUnpushedCommitsAsync(_location, token: token)).Ids)),
             new Strategy("current: unchanged since last read", async token => Text((await _after.ListUnpushedCommitsAsync(_location, token: token)).Ids))]);
        yield return new Operation(_name, "stamp", "ReadRepositoryStamp",
            [new Strategy("current", _ => Task.FromResult(_after.ReadRepositoryStamp(_location).ToString()))]);
    }

    private void DisposeExtras()
    {
        foreach (var repository in _forced.Values)
            repository.Dispose();
        _after.Dispose();
    }
}
