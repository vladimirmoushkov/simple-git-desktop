using System.Diagnostics;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// A slowed-down Git for the header and history self-checks: the self-check sets <see cref="Variable"/> to
/// "&lt;delay ms&gt;|&lt;real Git&gt;" in its own environment and points the app's Git at <see cref="Executable"/>. On
/// Windows that is this executable: each Git command Core starts then runs it, and it waits for the delay and runs the
/// real Git with the same arguments, relaying its standard streams and exit code. On macOS and Linux it is a temporary
/// shell script that does the same. Started only by the self-check's own Git
/// commands (children inherit the variable); it never shows a window.
/// </summary>
internal static class SlowGit
{
    public const string Variable = "SIMPLE_GIT_DESKTOP_SELFCHECK_SLOW_GIT";

    /// <summary>
    /// What the self-check points the app's Git at (with <see cref="Variable"/> set): this executable on Windows; on macOS
    /// and Linux a shell script that sleeps and then runs the real Git. Starting this .NET executable for every Git command
    /// cost a few hundred milliseconds of CPU each on the 3-core macOS runner, which starved the UI thread whose timing the
    /// checks measure (a dialog shown after 249 ms); a sleeping shell costs nothing.
    /// </summary>
    public static string Executable(string self, string git, int delayMs)
    {
        if (OperatingSystem.IsWindows())
            return self;
        var script = Path.Combine(Path.GetTempPath(), $"simplegit-slowed-git-{Environment.ProcessId}.sh");
        var seconds = (delayMs / 1000.0).ToString("0.###", System.Globalization.CultureInfo.InvariantCulture);
        File.WriteAllText(script, $"#!/bin/sh\nsleep {seconds}\nexec '{git.Replace("'", "'\\''")}' \"$@\"\n");
        File.SetUnixFileMode(script, UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute);
        return script;
    }

    /// <summary>Deletes the script <see cref="Executable"/> wrote (nothing on Windows).</summary>
    public static void Remove(string executable)
    {
        if (!OperatingSystem.IsWindows() && executable.EndsWith(".sh", StringComparison.Ordinal))
            File.Delete(executable);
    }

    /// <summary>Runs as the slowed Git when the self-check started this process for it; false otherwise.</summary>
    public static bool TryRun(string[] args, out int exitCode)
    {
        exitCode = 0;
        if (Environment.GetEnvironmentVariable(Variable) is not { Length: > 0 } setting || setting.Split('|', 2) is not [var delay, var git] ||
            !int.TryParse(delay, out var milliseconds) || !File.Exists(git))
            return false;
        Thread.Sleep(milliseconds);
        var info = new ProcessStartInfo(git)
        {
            UseShellExecute = false,
            CreateNoWindow = true,
            RedirectStandardInput = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true
        };
        foreach (var argument in args)
            info.ArgumentList.Add(argument);
        using var child = Process.Start(info)!;
        _ = Relay(Console.OpenStandardInput(), child.StandardInput.BaseStream, closeTarget: true);
        var output = Relay(child.StandardOutput.BaseStream, Console.OpenStandardOutput(), closeTarget: false);
        var error = Relay(child.StandardError.BaseStream, Console.OpenStandardError(), closeTarget: false);
        Task.WaitAll(output, error);
        child.WaitForExit();
        exitCode = child.ExitCode;
        return true;
    }

    /// <summary>Copies as data arrives (Git's helpers answer requests interactively), flushing each chunk.</summary>
    private static async Task Relay(Stream from, Stream to, bool closeTarget)
    {
        var buffer = new byte[65536];
        try
        {
            int read;
            while ((read = await from.ReadAsync(buffer).ConfigureAwait(false)) > 0)
            {
                await to.WriteAsync(buffer.AsMemory(0, read)).ConfigureAwait(false);
                await to.FlushAsync().ConfigureAwait(false);
            }
        }
        catch (IOException) { }
        catch (ObjectDisposedException) { }
        if (closeTarget)
            to.Dispose();
    }
}
