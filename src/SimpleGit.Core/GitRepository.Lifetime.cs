namespace SimpleGit.Core;

public sealed partial class GitRepository : IDisposable
{
    /// <summary>
    /// Starts the long-lived read helpers for <paramref name="repository"/> ahead of the first History
    /// selection, so the first commit file list and syntax source do not wait for a process start.
    /// Optional: every read starts what it needs. Safe to call repeatedly.
    /// </summary>
    public async Task WarmUpAsync(RepositoryLocation repository, CancellationToken token = default)
    {
        await Task.WhenAll(
            _helpers.TryUseAsync<CatFileHelper, int>(repository, static (_, _) => Task.FromResult(0), token),
            _helpers.TryUseAsync<DiffTreeHelper, int>(repository, static (_, _) => Task.FromResult(0), token)).ConfigureAwait(false);
    }

    /// <summary>
    /// Stops this library's helper processes and closes its cached handles for every checkout of the
    /// repository. Call when the UI closes a repository. Later reads reopen what they need.
    /// </summary>
    public void CloseRepository(RepositoryLocation repository) => ReleaseReaders(repository);

    /// <summary>Waits until the selected Git's file locations are confirmed (tests, benchmark).</summary>
    internal Task<GitLocations?> ConfirmLocationsAsync() => _git.Locations.ConfirmedAsync();

    internal int NativeHandlesOpened => _handles.Opened;
    internal int HelpersStarted => _helpers.Started;
    internal int ProcessesStarted => _git.Started;

    private void ReleaseReaders(RepositoryLocation repository)
    {
        _helpers.Release(repository);
        _handles.Release(repository);
    }

    /// <summary>Stops every helper process and closes every cached handle.</summary>
    public void Dispose()
    {
        _helpers.Dispose();
        _handles.Dispose();
    }
}
