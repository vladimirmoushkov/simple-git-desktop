using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Platform;
using GitWorktreeClient.Workspace.Settings;

namespace GitWorktreeClient.Workspace.Workflow;

/// <summary>
/// The first checkout's open and status read, started from <c>Main</c> before the UI framework initializes, so the
/// Git work overlaps platform setup, XAML loading and the first layout instead of following them. It reads exactly
/// what <see cref="WorkspaceController.Open"/> reads first (Git discovery, the repository location, the status);
/// the controller adopts it once, for the same path, and otherwise ignores it. Nothing here touches the UI.
/// </summary>
public sealed class StartupRead
{
    private int _taken;

    private StartupRead(Task<GitRepository?> git, Task<string?> target, Task<StartupCheckout?> checkout)
    {
        Git = git;
        Target = target;
        Checkout = checkout;
        // Never consumed (another path was opened) or failed: observe the failure here; Open reports its own.
        _ = checkout.ContinueWith(task => _ = task.Exception, TaskContinuationOptions.OnlyOnFaulted | TaskContinuationOptions.ExecuteSynchronously);
    }

    /// <summary>The Git client the workspace uses (the same instance; discovery runs once).</summary>
    public Task<GitRepository?> Git { get; }

    /// <summary>The full path of the checkout read at startup, once settings are loaded; null when there is nothing to open.</summary>
    public Task<string?> Target { get; }

    /// <summary>The checkout read at startup; null when there is nothing to open (no path, no existing recent entry).</summary>
    public Task<StartupCheckout?> Checkout { get; }

    /// <summary>
    /// Starts the read on the thread pool. <paramref name="path"/> is the checkout given on the command line; without
    /// one the first registered checkout that still exists is read (the same rule as <c>ShellViewModel.Start</c>).
    /// </summary>
    public static StartupRead Start(IGitDiscovery platformDiscovery, SettingsStore settings, Task settingsLoaded, string? path)
    {
        var discovery = new SavedGitDiscovery(platformDiscovery, settings, settingsLoaded);
        var git = Task.Run(() => discovery.FindGit() is { } executable ? new GitRepository(executable) : null);
        var target = Task.Run(async () =>
        {
            await settingsLoaded.ConfigureAwait(false);
            return (path ?? FirstExistingRecent(settings)) is { } found ? Path.GetFullPath(found) : null;
        });
        var checkout = Task.Run(async () =>
        {
            if (await target.ConfigureAwait(false) is not { } full)
                return null;
            var instance = await git.ConfigureAwait(false)
                           ?? throw new GitException("Git was not found. Install Git and make sure it is on PATH.", -1);
            Diagnostics.PerfTrace.Phase("startup-read-git");
            var remembered = WorkspaceController.FindRecent(settings, full);
            var location = remembered == null
                ? await instance.OpenAsync(full).ConfigureAwait(false)
                : await instance.ReopenWorkspaceAsync(full, remembered.CommonDirectory).ConfigureAwait(false);
            var status = await instance.ReadWorkspaceStatusAsync(location).ConfigureAwait(false);
            Diagnostics.PerfTrace.Phase("startup-read-status");
            return new StartupCheckout(instance, full, remembered, location, status);
        });
        return new StartupRead(git, target, checkout);
    }

    /// <summary>
    /// The startup read for <paramref name="fullPath"/>, once: a later open of the same path (a refresh, a reopen)
    /// reads again. Null when it was taken already or the path differs.
    /// </summary>
    internal async Task<StartupCheckout?> TakeAsync(string fullPath, GitRepository git, CancellationToken token)
    {
        // Only the first open may adopt it: a later one (a reopen, another checkout) reads for itself.
        if (Interlocked.Exchange(ref _taken, 1) != 0)
            return null;
        if (await Target.WaitAsync(token).ConfigureAwait(false) is not { } target || !PathKeys.Same(target, fullPath) ||
            !Git.IsCompletedSuccessfully || !ReferenceEquals(Git.Result, git))
            return null;
        // A failure here is the failure the open itself would have met: the caller reports it as such.
        return await Checkout.WaitAsync(token).ConfigureAwait(false);
    }

    /// <summary>The first registered checkout (or its main checkout) that still exists.</summary>
    internal static string? FirstExistingRecent(SettingsStore settings) =>
        settings.Current.Recent.ToArray().Select(entry =>
                Directory.Exists(entry.CheckoutPath) ? entry.CheckoutPath : Directory.Exists(entry.MainPath) ? entry.MainPath : null)
            .FirstOrDefault(candidate => candidate != null);
}

/// <summary>What <see cref="StartupRead"/> read: the checkout's location and status, with the registry entry it matched.</summary>
public sealed record StartupCheckout(GitRepository Git, string Path, RecentRepository? Remembered, RepositoryLocation Location,
    RepositoryStatus Status);
