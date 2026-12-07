using System.Diagnostics;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// A slowed-down Git for the header self-check (<c>--selfcheck --area header</c>), with no extra files: the self-check
/// sets <see cref="Variable"/> to "&lt;delay ms&gt;|&lt;real Git&gt;" in its own environment and points the app's Git at
/// this executable. Each Git command Core starts then runs this executable, which waits for the delay and runs the real
/// Git with the same arguments, relaying its standard streams and exit code. Started only by the self-check's own Git
/// commands (children inherit the variable); it never shows a window.
/// </summary>
internal static class SlowGit
{
    public const string Variable = "SIMPLE_GIT_DESKTOP_SELFCHECK_SLOW_GIT";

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
