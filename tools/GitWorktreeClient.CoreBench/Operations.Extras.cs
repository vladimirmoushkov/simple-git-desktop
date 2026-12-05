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

    private IEnumerable<Strategy> ExtraInventoryStrategies()
    {
        yield break;
    }

    private IEnumerable<Operation> ExtraOperations()
    {
        yield break;
    }

    private void DisposeExtras()
    {
        foreach (var repository in _forced.Values)
            repository.Dispose();
        _after.Dispose();
    }
}
