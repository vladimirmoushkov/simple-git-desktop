using System.Runtime.Versioning;
using GitWorktreeClient.Workspace.Platform;

namespace GitWorktreeClient.Desktop.Platform.Shell;

/// <summary>Finder and Terminal through <c>/usr/bin/open</c>. Not run on a Mac yet.</summary>
[SupportedOSPlatform("macos")]
internal sealed class MacShellLauncher : IShellLauncher
{
    private const string Open = "/usr/bin/open";

    public Task OpenFolderAsync(string path) => ProcessLauncher.RunAsync(() =>
        ProcessLauncher.Start(Open, [ProcessLauncher.RequireFolder(path)]));

    public Task RevealFileAsync(string path) => ProcessLauncher.RunAsync(() =>
        ProcessLauncher.Start(Open, ["-R", ProcessLauncher.RequireItem(path)]));

    public Task OpenTerminalAsync(string directory) => ProcessLauncher.RunAsync(() =>
    {
        var folder = ProcessLauncher.RequireFolder(directory);
        ProcessLauncher.Start(Open, ["-a", "Terminal", folder], folder);
    });

    public Task OpenFileAsync(string path) => ProcessLauncher.RunAsync(() =>
        ProcessLauncher.Start(Open, [ProcessLauncher.RequireFile(path)]));

    public Task OpenUriAsync(Uri uri) => ProcessLauncher.RunAsync(() =>
        ProcessLauncher.Start(Open, [ProcessLauncher.RequireWebUri(uri).AbsoluteUri]));

    // History feature: the configured editor may be an application bundle; "Show commit in terminal".
    public Task OpenWithAsync(string program, string path) => ProcessLauncher.RunAsync(() =>
    {
        if (program.EndsWith(".app", StringComparison.OrdinalIgnoreCase) || Directory.Exists(program))
            ProcessLauncher.Start(Open, ["-a", program, ProcessLauncher.RequireFile(path)]);
        else
            ProcessLauncher.Start(program, [ProcessLauncher.RequireFile(path)]);
    });

    public bool CanRunInTerminal => true;

    public Task RunInTerminalAsync(string directory, string program, IReadOnlyList<string> arguments) =>
        TerminalCommand.RunMacAsync(directory, program, arguments);
}
