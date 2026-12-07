using SimpleGit.Workspace.Platform;

namespace SimpleGit.Desktop.Platform;

/// <summary>
/// Git discovery per OS through <see cref="ToolDiscovery"/>: Git for Windows locations on Windows; Homebrew
/// (<c>/opt/homebrew/bin</c>, <c>/usr/local/bin</c>) and the Xcode command-line tools on macOS without triggering their
/// install prompt; PATH and the distribution paths on Linux. <c>SIMPLE_GIT_DESKTOP_GIT</c> (diagnostics) overrides it. The Git saved
/// in Settings takes precedence over both (<see cref="Workspace.Settings.SavedGitDiscovery"/>).
/// </summary>
internal sealed class SystemGitDiscovery(ToolDiscovery discovery) : IGitDiscovery
{
    public SystemGitDiscovery() : this(ToolDiscovery.Current) { }

    public string? FindGit() =>
        Environment.GetEnvironmentVariable("SIMPLE_GIT_DESKTOP_GIT") is { Length: > 0 } configured && File.Exists(configured)
            ? configured : discovery.GitCandidates().FirstOrDefault();

    public IReadOnlyList<string> Candidates() => discovery.GitCandidates();
}
