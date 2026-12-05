using Avalonia.Threading;
using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Platform;
using GitWorktreeClient.Workspace.Threading;

namespace GitWorktreeClient.Desktop.Platform;

/// <summary>Posts workflow results to Avalonia's UI thread.</summary>
internal sealed class AvaloniaUiDispatcher : IUiDispatcher
{
    public bool CheckAccess() => Dispatcher.UIThread.CheckAccess();
    public void Post(Action action) => Dispatcher.UIThread.Post(action);
}

/// <summary>Git discovery: Git for Windows locations on Windows, PATH and the usual prefixes elsewhere.</summary>
internal sealed class SystemGitDiscovery : IGitDiscovery
{
    public string? FindGit() =>
        Environment.GetEnvironmentVariable("GWC_GIT") is { Length: > 0 } configured && File.Exists(configured)
            ? configured : GitRepository.FindGit();

    public IReadOnlyList<string> Candidates() => GitRepository.FindGitExecutables();
}

/// <summary>Title-row chrome placement per OS (docs/DESIGN.md, "Title").</summary>
internal sealed class WindowChrome : IWindowChrome
{
    public static WindowChrome Current { get; } = new();

    private WindowChrome()
    {
        if (OperatingSystem.IsMacOS())
        {
            Kind = ChromeKind.NativeLeft;
            LeadingInset = 78;
        }
        else if (OperatingSystem.IsWindows())
            Kind = ChromeKind.CustomRight;
        else
            // Linux: client-side decorations depend on the window manager; the prototype keeps the system frame.
            Kind = Environment.GetEnvironmentVariable("GWC_LINUX_CSD") == "1" ? ChromeKind.CustomRight : ChromeKind.SystemFrame;
    }

    public ChromeKind Kind { get; }
    public double LeadingInset { get; }
}
