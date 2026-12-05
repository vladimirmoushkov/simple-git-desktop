using GitWorktreeClient.Workspace.Platform;

namespace GitWorktreeClient.Desktop.Platform.Shell;

/// <summary>Picks the launcher for the running OS.</summary>
internal static class ShellLauncher
{
    public static IShellLauncher Create() =>
        OperatingSystem.IsWindows() ? new WindowsShellLauncher()
        : OperatingSystem.IsMacOS() ? new MacShellLauncher()
        : new LinuxShellLauncher();
}
