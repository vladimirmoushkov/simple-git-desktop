using System.Diagnostics;
using System.Text;

namespace GitWorktreeClient.Bench;

/// <summary>Runs the git command line for fixture generation and inspection.</summary>
internal static class GitCli
{
    public static string Executable { get; set; } = "git";

    /// <summary>Fixed environment that keeps fixture generation independent of the caller's Git configuration.</summary>
    private static readonly Dictionary<string, string?> FixedEnvironment = new()
    {
        ["GIT_AUTHOR_NAME"] = "Bench Author",
        ["GIT_AUTHOR_EMAIL"] = "bench@example.invalid",
        ["GIT_COMMITTER_NAME"] = "Bench Author",
        ["GIT_COMMITTER_EMAIL"] = "bench@example.invalid",
        ["GIT_TERMINAL_PROMPT"] = "0",
        ["LC_ALL"] = "C",
        ["GIT_DIR"] = null,
        ["GIT_WORK_TREE"] = null,
        ["GIT_INDEX_FILE"] = null,
    };

    public static string Run(string directory, params string[] args) => Run(directory, null, args);

    public static string Run(string directory, IDictionary<string, string?>? environment, params string[] args)
    {
        var (exit, output, error) = RunRaw(directory, environment, args);
        if (exit != 0)
            throw new InvalidOperationException($"git {string.Join(' ', args)} failed in {directory} ({exit}): {error.Trim()}");
        return output;
    }

    public static (int Exit, string Output, string Error) RunRaw(string directory, IDictionary<string, string?>? environment,
        params string[] args)
    {
        using var process = Start(directory, environment, args, redirectInput: false);
        var output = process.StandardOutput.ReadToEndAsync();
        var error = process.StandardError.ReadToEndAsync();
        process.WaitForExit();
        return (process.ExitCode, output.Result, error.Result);
    }

    public static Process Start(string directory, IDictionary<string, string?>? environment, IReadOnlyList<string> args,
        bool redirectInput)
    {
        var info = new ProcessStartInfo(Executable)
        {
            WorkingDirectory = directory,
            UseShellExecute = false,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            RedirectStandardInput = redirectInput,
            StandardOutputEncoding = new UTF8Encoding(false),
            StandardErrorEncoding = new UTF8Encoding(false),
            CreateNoWindow = true,
        };
        foreach (var arg in args)
            info.ArgumentList.Add(arg);
        foreach (var (key, value) in FixedEnvironment)
            Set(info, key, value);
        if (environment != null)
            foreach (var (key, value) in environment)
                Set(info, key, value);
        return Process.Start(info) ?? throw new InvalidOperationException("git failed to start");

        static void Set(ProcessStartInfo info, string key, string? value)
        {
            if (value == null)
                info.Environment.Remove(key);
            else
                info.Environment[key] = value;
        }
    }

    public static string Version()
    {
        try { return Run(Environment.CurrentDirectory, "--version").Trim(); }
        catch (Exception ex) { return "unknown: " + ex.Message; }
    }
}
