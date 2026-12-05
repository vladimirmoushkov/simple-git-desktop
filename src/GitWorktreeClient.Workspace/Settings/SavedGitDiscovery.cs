using GitWorktreeClient.Workspace.Platform;

namespace GitWorktreeClient.Workspace.Settings;

/// <summary>
/// The Git the app uses: the executable saved in Settings when it still exists, else the platform's discovery
/// (R32: the saved <c>GitPath</c>, or <c>FindGit()</c> when none is saved). <see cref="FindGit"/> runs on a worker and
/// waits for the settings read that started with the process.
/// </summary>
public sealed class SavedGitDiscovery(IGitDiscovery platform, SettingsStore settings, Task settingsLoaded) : IGitDiscovery
{
    private volatile string? _current;

    /// <summary>The path the last <see cref="FindGit"/> returned (or <see cref="Use"/> set).</summary>
    public string? Current => _current;

    public string? FindGit()
    {
        try { settingsLoaded.Wait(TimeSpan.FromSeconds(10)); }
        catch (AggregateException) { }
        var saved = settings.Current.GitPath;
        var path = !string.IsNullOrWhiteSpace(saved) && Path.IsPathFullyQualified(saved) && File.Exists(saved) ? saved : platform.FindGit();
        _current = path;
        return path;
    }

    public IReadOnlyList<string> Candidates() => platform.Candidates();

    /// <summary>Records the Git chosen in Settings (the workspace then reopens with it).</summary>
    public void Use(string? path) => _current = path;
}
