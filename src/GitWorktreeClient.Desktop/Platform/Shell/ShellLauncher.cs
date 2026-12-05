using GitWorktreeClient.Workspace.Platform;

namespace GitWorktreeClient.Desktop.Platform.Shell;

/// <summary>The launcher for the running OS: the command lines come from <see cref="LaunchPlanner"/> (unit tested per OS).</summary>
internal static class ShellLauncher
{
    public static IShellLauncher Create() => new PlannedShellLauncher(LaunchPlanner.Current);
}
