using Avalonia.Controls;
using SimpleGit.Desktop.Platform.Shell;
using SimpleGit.Workspace.Platform;

namespace SimpleGit.Desktop.Platform;

/// <summary>Builds the adapters for the running OS. Call on the UI thread after the application is initialised.</summary>
public static class PlatformServicesFactory
{
    /// <param name="top">The window that owns the clipboard and the pickers (resolved at call time).</param>
    /// <param name="theme">The saved theme choice.</param>
    /// <param name="git">Git discovery; the system's when null (the headless checks pass their own).</param>
    public static PlatformServices Create(Func<TopLevel?> top, ThemePreference theme = ThemePreference.System, IGitDiscovery? git = null) =>
        new(git ?? new SystemGitDiscovery(),
            ShellLauncher.Create(),
            new AvaloniaClipboardService(top),
            new AvaloniaFilePicker(top),
            new ThemeService(theme),
            WindowChrome.Current,
            new FileSystemFileWatcher());
}
