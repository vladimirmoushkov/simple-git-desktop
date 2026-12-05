using System.ComponentModel;
using System.Diagnostics;
using GitWorktreeClient.Workspace.Platform;

namespace GitWorktreeClient.Desktop.Platform.Shell;

/// <summary>Process start helpers shared by the per-OS launchers. Nothing here blocks the UI thread.</summary>
internal static class ProcessLauncher
{
    /// <summary>Runs <paramref name="launch"/> on a worker thread; launch failures surface as <see cref="ShellLaunchException"/>.</summary>
    public static Task RunAsync(Action launch) => Task.Run(() =>
    {
        try { launch(); }
        catch (ShellLaunchException) { throw; }
        catch (Exception ex) when (ex is Win32Exception or InvalidOperationException or IOException or UnauthorizedAccessException)
        {
            throw new ShellLaunchException(ex.Message, ex);
        }
    });

    /// <summary>Starts a program with arguments passed one by one (no command-line string building) and releases it.</summary>
    public static void Start(string fileName, IEnumerable<string> arguments, string? workingDirectory = null, string? rawArguments = null)
    {
        var info = new ProcessStartInfo(fileName) { UseShellExecute = false };
        if (rawArguments != null)
            info.Arguments = rawArguments;
        else
            foreach (var argument in arguments)
                info.ArgumentList.Add(argument);
        if (workingDirectory != null)
            info.WorkingDirectory = workingDirectory;
        using var process = Process.Start(info) ?? throw new ShellLaunchException($"Unable to start {Path.GetFileName(fileName)}.");
    }

    /// <summary>Starts a program and waits up to <paramref name="timeout"/> for its exit code (null when it is still running).</summary>
    public static int? StartAndWait(string fileName, IEnumerable<string> arguments, TimeSpan timeout)
    {
        var info = new ProcessStartInfo(fileName)
        {
            UseShellExecute = false,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            CreateNoWindow = true
        };
        foreach (var argument in arguments)
            info.ArgumentList.Add(argument);
        using var process = Process.Start(info);
        if (process == null)
            return null;
        // Drain the pipes so the child never blocks on a full buffer.
        process.StandardOutput.ReadToEndAsync();
        process.StandardError.ReadToEndAsync();
        return process.WaitForExit(timeout) ? process.ExitCode : null;
    }

    /// <summary>Opens a document, folder or URL with the OS default handler (Windows ShellExecute).</summary>
    public static void ShellOpen(string target, string? workingDirectory = null)
    {
        var info = new ProcessStartInfo(target) { UseShellExecute = true };
        if (workingDirectory != null)
            info.WorkingDirectory = workingDirectory;
        using var process = Process.Start(info);
    }

    /// <summary>Finds an executable on PATH (adds .exe on Windows when the name has no extension).</summary>
    public static string? FindOnPath(string name)
    {
        if (Path.IsPathFullyQualified(name))
            return File.Exists(name) ? name : null;
        var file = OperatingSystem.IsWindows() && !Path.HasExtension(name) ? name + ".exe" : name;
        var path = Environment.GetEnvironmentVariable("PATH");
        if (string.IsNullOrEmpty(path))
            return null;
        foreach (var directory in path.Split(Path.PathSeparator, StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries))
        {
            try
            {
                var candidate = Path.Combine(directory.Trim('"'), file);
                if (File.Exists(candidate))
                    return candidate;
            }
            catch (ArgumentException) { }
        }
        return null;
    }

    public static string RequireFolder(string path)
    {
        var full = FullPath(path);
        if (!Directory.Exists(full))
            throw new ShellLaunchException($"The folder {full} does not exist.");
        return full;
    }

    public static string RequireFile(string path)
    {
        var full = FullPath(path);
        if (!File.Exists(full))
            throw new ShellLaunchException($"The file {full} does not exist.");
        return full;
    }

    /// <summary>A file or a folder (reveal accepts both).</summary>
    public static string RequireItem(string path)
    {
        var full = FullPath(path);
        if (!File.Exists(full) && !Directory.Exists(full))
            throw new ShellLaunchException($"{full} does not exist.");
        return full;
    }

    public static Uri RequireWebUri(Uri uri)
    {
        if (!uri.IsAbsoluteUri || uri.Scheme != Uri.UriSchemeHttp && uri.Scheme != Uri.UriSchemeHttps)
            throw new ShellLaunchException("Only http and https links can be opened.");
        return uri;
    }

    private static string FullPath(string path)
    {
        if (string.IsNullOrWhiteSpace(path))
            throw new ShellLaunchException("No path was given.");
        try
        {
            var full = Path.GetFullPath(path);
            var trimmed = Path.TrimEndingDirectorySeparator(full);
            return trimmed.Length > 0 ? trimmed : full;
        }
        catch (Exception ex) when (ex is ArgumentException or NotSupportedException or PathTooLongException)
        {
            throw new ShellLaunchException($"{path} is not a valid path.", ex);
        }
    }
}
