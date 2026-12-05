using System.ComponentModel;
using System.IO;
using System.Windows.Threading;
using GitWorktreeClient.Core;

namespace GitWorktreeClient.App;

public partial class MainWindow
{
    private sealed record DiscoveredCheckout(string Path, GitRepository Git, RepositoryLocation Location, Task<RepositoryStatus> Status);
    private sealed record StartupDiscovery(CancellationTokenSource Cancellation, Task<DiscoveredCheckout?> Read);
    private StartupDiscovery? _startupDiscovery;
    private bool _closingStartup;

    private void StartStartupDiscovery()
    {
        var requested = _startupPath;
        var read = new CancellationTokenSource();
        var token = read.Token;
        var discovery = Task.Run(async () =>
        {
            var settings = await _startupSettings.ConfigureAwait(false);
            var ready = await _gitOnStartup.ConfigureAwait(false);
            token.ThrowIfCancellationRequested();
            if (ready.Repository is not { } git || FindStartupCheckout(requested, settings.Recent) is not { } path)
                return null;
            var remembered = settings.Recent.FirstOrDefault(entry => SamePath(entry.CheckoutPath, path) || SamePath(entry.MainPath, path));
            var location = remembered == null ? await git.OpenAsync(path, token).ConfigureAwait(false)
                : await git.ReopenWorkspaceAsync(path, remembered.CommonDirectory, token).ConfigureAwait(false);
            return new DiscoveredCheckout(path, git, location, git.ReadWorkspaceStatusAsync(location, token));
        }, token);
        _startupDiscovery = new StartupDiscovery(read, discovery);
    }

    private static string? FindStartupCheckout(string? requested, IReadOnlyList<RecentRepository> entries)
    {
        if (requested is { Length: > 0 })
            return requested;

        foreach (var entry in entries)
        {
            if (Directory.Exists(entry.CheckoutPath))
                return entry.CheckoutPath;
            if (Directory.Exists(entry.MainPath))
                return entry.MainPath;
        }
        return null;
    }

    private StartupDiscovery? TakeStartupDiscovery()
    {
        var discovery = _startupDiscovery;
        _startupDiscovery = null;
        return discovery;
    }

    private static async Task StopStartupDiscoveryAsync(StartupDiscovery discovery)
    {
        using var read = discovery.Cancellation;
        try
        {
            await read.CancelAsync().ConfigureAwait(false);
            if (await discovery.Read.ConfigureAwait(false) is { } checkout)
                await checkout.Status.ConfigureAwait(false);
        }
        catch (Exception ex) when (ex is OperationCanceledException || IsWorkflowError(ex)) { }
    }

    private bool FinishStartupReadBeforeClosing(CancelEventArgs e)
    {
        if (_closingStartup)
        {
            e.Cancel = true;
            return true;
        }
        if (TakeStartupDiscovery() is not { } discovery)
            return false;

        _closingStartup = true;
        _closed = true;
        e.Cancel = true;
        _ = CloseAfterStartupDiscoveryAsync(discovery);
        return true;
    }

    private async Task CloseAfterStartupDiscoveryAsync(StartupDiscovery discovery)
    {
        await Dispatcher.Yield(DispatcherPriority.Background);
        Hide();
        try { await StopStartupDiscoveryAsync(discovery); }
        finally
        {
            _closingStartup = false;
            Close();
        }
    }
}
