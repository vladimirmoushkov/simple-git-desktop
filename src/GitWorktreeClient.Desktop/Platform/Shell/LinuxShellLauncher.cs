using GitWorktreeClient.Workspace.Platform;

namespace GitWorktreeClient.Desktop.Platform.Shell;

/// <summary>
/// xdg-open for folders, files and links; the freedesktop FileManager1 DBus interface to reveal a file; the Debian
/// <c>x-terminal-emulator</c> alternative and then common terminals. Executables are looked up on PATH first.
/// </summary>
internal sealed class LinuxShellLauncher : IShellLauncher
{
    private static readonly TimeSpan DbusTimeout = TimeSpan.FromSeconds(2);

    /// <summary>Terminal candidates in order, with the arguments that set the working directory.</summary>
    private static readonly (string Name, Func<string, string[]> Arguments)[] Terminals =
    [
        ("x-terminal-emulator", _ => []),
        ("gnome-terminal", folder => [$"--working-directory={folder}"]),
        ("konsole", folder => ["--workdir", folder]),
        ("xfce4-terminal", folder => [$"--working-directory={folder}"]),
        ("kitty", folder => ["--directory", folder]),
        ("alacritty", folder => ["--working-directory", folder]),
        ("wezterm", folder => ["start", "--cwd", folder]),
        ("xterm", _ => [])
    ];

    public Task OpenFolderAsync(string path) => ProcessLauncher.RunAsync(() =>
        XdgOpen(ProcessLauncher.RequireFolder(path)));

    public Task RevealFileAsync(string path) => ProcessLauncher.RunAsync(() =>
    {
        var item = ProcessLauncher.RequireItem(path);
        if (ProcessLauncher.FindOnPath("dbus-send") is { } dbus)
        {
            var uri = new Uri(item).AbsoluteUri;
            int? exit = null;
            try
            {
                exit = ProcessLauncher.StartAndWait(dbus,
                [
                    "--session", "--dest=org.freedesktop.FileManager1", "--type=method_call",
                    "/org/freedesktop/FileManager1", "org.freedesktop.FileManager1.ShowItems",
                    $"array:string:{uri}", "string:"
                ], DbusTimeout);
            }
            catch (System.ComponentModel.Win32Exception) { }
            if (exit == 0)
                return;
        }
        XdgOpen(Path.GetDirectoryName(item) ?? item);
    });

    public Task OpenTerminalAsync(string directory) => ProcessLauncher.RunAsync(() =>
    {
        var folder = ProcessLauncher.RequireFolder(directory);
        foreach (var (name, arguments) in Terminals)
        {
            if (ProcessLauncher.FindOnPath(name) is not { } executable)
                continue;
            ProcessLauncher.Start(executable, arguments(folder), folder);
            return;
        }
        throw new ShellLaunchException("No terminal was found. Install a terminal such as GNOME Terminal, Konsole or xterm.");
    });

    public Task OpenFileAsync(string path) => ProcessLauncher.RunAsync(() =>
        XdgOpen(ProcessLauncher.RequireFile(path)));

    public Task OpenUriAsync(Uri uri) => ProcessLauncher.RunAsync(() =>
        XdgOpen(ProcessLauncher.RequireWebUri(uri).AbsoluteUri));

    // History feature: "Show commit in terminal".
    public bool CanRunInTerminal => true;

    public Task RunInTerminalAsync(string directory, string program, IReadOnlyList<string> arguments) =>
        TerminalCommand.RunLinuxAsync(directory, program, arguments);

    private static void XdgOpen(string target)
    {
        var xdg = ProcessLauncher.FindOnPath("xdg-open")
                  ?? throw new ShellLaunchException("xdg-open was not found. Install xdg-utils to open files and folders.");
        ProcessLauncher.Start(xdg, [target]);
    }
}
