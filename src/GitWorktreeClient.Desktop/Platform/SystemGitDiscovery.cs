using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Platform;

namespace GitWorktreeClient.Desktop.Platform;

/// <summary>Git discovery: Git for Windows locations on Windows, PATH and the usual prefixes elsewhere.</summary>
internal sealed class SystemGitDiscovery : IGitDiscovery
{
    public string? FindGit() =>
        Environment.GetEnvironmentVariable("GWC_GIT") is { Length: > 0 } configured && File.Exists(configured)
            ? configured : GitRepository.FindGit();

    public IReadOnlyList<string> Candidates() => GitRepository.FindGitExecutables();
}
