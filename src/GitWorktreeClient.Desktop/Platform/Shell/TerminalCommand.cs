using System.ComponentModel;
using System.Diagnostics;
using System.Text;
using GitWorktreeClient.Workspace.Platform;

namespace GitWorktreeClient.Desktop.Platform.Shell;

/// <summary>
/// Runs a command in a new terminal window that stays open afterwards (R32's "Show commit in Terminal", which ran
/// <c>git show</c> in PowerShell). Arguments are quoted for the one shell that interprets them; nothing is built from
/// user text other than paths and object IDs. Owner: history feature. Windows is verified; Linux and macOS are not run.
/// </summary>
internal static class TerminalCommand
{
    /// <summary>PowerShell with an encoded command: Set-Location, then the program with single-quoted arguments.</summary>
    public static Task RunWindowsAsync(string directory, string program, IReadOnlyList<string> arguments) => ProcessLauncher.RunAsync(() =>
    {
        var folder = ProcessLauncher.RequireFolder(directory);
        var script = new StringBuilder();
        script.Append("Set-Location -LiteralPath ").Append(Quote(folder)).Append("; & ").Append(Quote(program));
        foreach (var argument in arguments)
            script.Append(' ').Append(Quote(argument));
        var encoded = Convert.ToBase64String(Encoding.Unicode.GetBytes(script.ToString()));
        var shell = ProcessLauncher.FindOnPath("pwsh.exe") ?? ProcessLauncher.FindOnPath("powershell.exe")
                    ?? throw new ShellLaunchException("PowerShell was not found.");
        // ShellExecute gives the console program its own window when started from a GUI process.
        var info = new ProcessStartInfo(shell)
        {
            UseShellExecute = true,
            WorkingDirectory = folder,
            Arguments = $"-NoLogo -NoProfile -NoExit -EncodedCommand {encoded}"
        };
        using var process = Process.Start(info);

        static string Quote(string value) => "'" + value.Replace("'", "''", StringComparison.Ordinal) + "'";
    });

    /// <summary>The first terminal found, running <c>sh -c</c> that runs the program and then the user's shell.</summary>
    public static Task RunLinuxAsync(string directory, string program, IReadOnlyList<string> arguments) => ProcessLauncher.RunAsync(() =>
    {
        var folder = ProcessLauncher.RequireFolder(directory);
        string[] command = ["sh", "-c", "\"$0\" \"$@\"; exec \"${SHELL:-sh}\"", program, .. arguments];
        (string Name, string[] Prefix)[] terminals =
        [
            ("x-terminal-emulator", ["-e"]), ("gnome-terminal", ["--"]), ("konsole", ["-e"]), ("xfce4-terminal", ["-x"]),
            ("alacritty", ["-e"]), ("kitty", []), ("xterm", ["-e"])
        ];
        foreach (var (name, prefix) in terminals)
        {
            if (ProcessLauncher.FindOnPath(name) is not { } executable)
                continue;
            try
            {
                ProcessLauncher.Start(executable, [.. prefix, .. command], folder);
                return;
            }
            catch (Win32Exception) { }
        }
        throw new ShellLaunchException("No terminal was found. Install a terminal such as GNOME Terminal, Konsole or xterm.");
    });

    /// <summary>Terminal.app through AppleScript: <c>cd</c> to the folder, then the program with single-quoted arguments.</summary>
    public static Task RunMacAsync(string directory, string program, IReadOnlyList<string> arguments) => ProcessLauncher.RunAsync(() =>
    {
        var folder = ProcessLauncher.RequireFolder(directory);
        var shell = new StringBuilder("cd ").Append(Quote(folder)).Append(" && ").Append(Quote(program));
        foreach (var argument in arguments)
            shell.Append(' ').Append(Quote(argument));
        var script = "tell application \"Terminal\" to do script \"" +
                     shell.ToString().Replace("\\", "\\\\", StringComparison.Ordinal).Replace("\"", "\\\"", StringComparison.Ordinal) + "\"";
        ProcessLauncher.Start("/usr/bin/osascript", ["-e", script, "-e", "tell application \"Terminal\" to activate"]);

        static string Quote(string value) => "'" + value.Replace("'", "'\\''", StringComparison.Ordinal) + "'";
    });
}
