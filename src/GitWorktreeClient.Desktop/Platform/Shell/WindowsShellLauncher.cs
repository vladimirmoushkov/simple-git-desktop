using System.ComponentModel;
using System.Diagnostics;
using System.Runtime.Versioning;
using GitWorktreeClient.Workspace.Platform;

namespace GitWorktreeClient.Desktop.Platform.Shell;

/// <summary>Explorer, Windows Terminal (then PowerShell, then cmd) and ShellExecute.</summary>
[SupportedOSPlatform("windows")]
internal sealed class WindowsShellLauncher : IShellLauncher
{
    private static string Explorer => Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Windows), "explorer.exe");

    public Task OpenFolderAsync(string path) => ProcessLauncher.RunAsync(() =>
    {
        var folder = ProcessLauncher.RequireFolder(path);
        ProcessLauncher.Start(Explorer, [WithRootSeparator(folder)]);
    });

    public Task RevealFileAsync(string path) => ProcessLauncher.RunAsync(() =>
    {
        var item = ProcessLauncher.RequireItem(path);
        // Explorer parses "/select,<path>" itself and does not follow the usual argv quoting rules, so it gets one raw
        // argument. A Windows path cannot contain '"', so quoting it here cannot be broken out of.
        var info = new ProcessStartInfo(Explorer) { UseShellExecute = false, Arguments = $"/select,\"{item}\"" };
        using var process = Process.Start(info);
    });

    public Task OpenTerminalAsync(string directory) => ProcessLauncher.RunAsync(() =>
    {
        var folder = WithRootSeparator(ProcessLauncher.RequireFolder(directory));
        // Windows Terminal treats ';' as a command separator; "\;" is a literal semicolon.
        try
        {
            ProcessLauncher.Start("wt.exe", ["-d", folder.Replace(";", "\\;", StringComparison.Ordinal)], folder);
            return;
        }
        catch (Win32Exception) { }
        foreach (var shell in new[] { "pwsh.exe", "powershell.exe", "cmd.exe" })
        {
            if (ProcessLauncher.FindOnPath(shell) is not { } executable)
                continue;
            try
            {
                // ShellExecute gives a console application its own window when started from a GUI process.
                ProcessLauncher.ShellOpen(executable, folder);
                return;
            }
            catch (Win32Exception) { }
        }
        throw new ShellLaunchException("No terminal was found. Install Windows Terminal or PowerShell.");
    });

    public Task OpenFileAsync(string path) => ProcessLauncher.RunAsync(() =>
    {
        var file = ProcessLauncher.RequireFile(path);
        ProcessLauncher.ShellOpen(file, Path.GetDirectoryName(file));
    });

    public Task OpenUriAsync(Uri uri) => ProcessLauncher.RunAsync(() =>
        ProcessLauncher.ShellOpen(ProcessLauncher.RequireWebUri(uri).AbsoluteUri));

    // History feature: "Show commit in terminal".
    public bool CanRunInTerminal => true;

    public Task RunInTerminalAsync(string directory, string program, IReadOnlyList<string> arguments) =>
        TerminalCommand.RunWindowsAsync(directory, program, arguments);

    /// <summary>"C:" means "the current directory on C:"; keep the separator for drive roots.</summary>
    private static string WithRootSeparator(string folder) =>
        folder.Length == 2 && folder[1] == ':' ? folder + Path.DirectorySeparatorChar : folder;
}
