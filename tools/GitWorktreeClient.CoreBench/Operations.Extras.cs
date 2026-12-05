using A = GitWorktreeClient.Core;

namespace GitWorktreeClient.CoreBench;

/// <summary>Strategy-specific series (forced native, forced command line, helpers) for the current Core.</summary>
internal sealed partial class Operations
{
    private A.GitRepository? _forcedNative, _forcedCommand;

    private A.GitRepository Forced(A.ReadRoute route)
    {
        if (route == A.ReadRoute.Native)
            return _forcedNative ??= Configure(new A.GitRepository(_git), route);
        return _forcedCommand ??= Configure(new A.GitRepository(_git), route);

        static A.GitRepository Configure(A.GitRepository repository, A.ReadRoute route)
        {
            repository.ReadOptions.Status = route;
            return repository;
        }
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
        yield break;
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
    }
}
