using System.ComponentModel;
using GitWorktreeClient.Workspace.Platform;

namespace GitWorktreeClient.Desktop.Platform.Shell;

/// <summary>
/// Runs the launch plans built by <see cref="LaunchPlanner"/> (Explorer / Finder / the Linux file manager, terminals,
/// editors, links): each step is tried in order until one starts. Every launch runs on a worker thread; failures become
/// <see cref="ShellLaunchException"/> with the plan's user-facing message.
/// </summary>
internal sealed class PlannedShellLauncher(LaunchPlanner planner) : IShellLauncher, IEditorLauncher
{
    private static readonly TimeSpan CheckTimeout = TimeSpan.FromSeconds(2);

    public Task OpenFolderAsync(string path) => ProcessLauncher.RunAsync(() =>
        Execute(planner.OpenFolder(ProcessLauncher.RequireFolder(path))));

    public Task RevealFileAsync(string path) => ProcessLauncher.RunAsync(() =>
        Execute(planner.RevealFile(ProcessLauncher.RequireItem(path))));

    public Task OpenTerminalAsync(string directory) => ProcessLauncher.RunAsync(() =>
        Execute(planner.OpenTerminal(ProcessLauncher.RequireFolder(directory))));

    public Task OpenFileAsync(string path) => ProcessLauncher.RunAsync(() =>
        Execute(planner.OpenFile(ProcessLauncher.RequireFile(path))));

    public Task OpenUriAsync(Uri uri) => ProcessLauncher.RunAsync(() =>
        Execute(planner.OpenUri(ProcessLauncher.RequireWebUri(uri))));

    public Task OpenInEditorAsync(string? editorPath, string file) => ProcessLauncher.RunAsync(() =>
        Execute(planner.OpenInEditor(editorPath, ProcessLauncher.RequireFile(file))));

    // History feature: "Show commit in terminal" (TerminalCommand; Windows verified, Linux and macOS not run).
    public bool CanRunInTerminal => true;

    public Task RunInTerminalAsync(string directory, string program, IReadOnlyList<string> arguments) =>
        OperatingSystem.IsWindows() ? TerminalCommand.RunWindowsAsync(directory, program, arguments)
        : OperatingSystem.IsMacOS() ? TerminalCommand.RunMacAsync(directory, program, arguments)
        : TerminalCommand.RunLinuxAsync(directory, program, arguments);

    private static void Execute(LaunchPlan plan)
    {
        Exception? last = null;
        foreach (var step in plan.Steps)
        {
            try
            {
                switch (step.Mode)
                {
                    case LaunchMode.ShellOpen:
                        ProcessLauncher.ShellOpen(step.FileName, step.WorkingDirectory);
                        return;
                    case LaunchMode.StartAndCheck:
                        if (ProcessLauncher.StartAndWait(step.FileName, step.Arguments, CheckTimeout) == 0)
                            return;
                        break;
                    default:
                        ProcessLauncher.Start(step.FileName, step.Arguments, step.WorkingDirectory, step.RawArguments);
                        return;
                }
            }
            catch (Exception ex) when (ex is Win32Exception or InvalidOperationException or IOException)
            {
                last = ex;
            }
        }
        throw new ShellLaunchException(plan.FailureMessage, last);
    }
}
