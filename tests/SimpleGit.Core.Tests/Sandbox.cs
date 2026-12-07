using System.Diagnostics;
using System.Runtime.CompilerServices;
using System.Text;
using SimpleGit.Core;

namespace SimpleGit.Core.Tests;

/// <summary>
/// Process-wide test environment: HOME and XDG_CONFIG_HOME point into a private temporary folder before
/// Git or libgit2 is first used, so the user's global configuration never takes part. System configuration
/// is left as installed: the fast paths must match Git under the configuration users really have.
/// </summary>
internal static class TestEnvironment
{
    public static string Root { get; private set; } = "";
    public static string Home { get; private set; } = "";
    public static string Git { get; private set; } = "";

    [ModuleInitializer]
    internal static void Initialize()
    {
        Root = Path.Combine(Path.GetTempPath(), $"simplegit-core-tests-{Environment.ProcessId}");
        Home = Path.Combine(Root, "home");
        Directory.CreateDirectory(Path.Combine(Home, ".config", "git"));
        File.WriteAllText(Path.Combine(Home, ".gitconfig"),
            "[user]\n\tname = Core Tests\n\temail = core-tests@example.invalid\n[init]\n\tdefaultBranch = main\n" +
            "[advice]\n\tdetachedHead = false\n[gc]\n\tauto = 0\n[maintenance]\n\tauto = false\n");
        Environment.SetEnvironmentVariable("HOME", Home);
        Environment.SetEnvironmentVariable("XDG_CONFIG_HOME", Path.Combine(Home, ".config"));
        Environment.SetEnvironmentVariable("GIT_TERMINAL_PROMPT", "0");
        Git = Environment.GetEnvironmentVariable("SIMPLE_GIT_DESKTOP_TEST_GIT") is { Length: > 0 } chosen ? chosen
            : GitRepository.FindGit() ?? throw new InvalidOperationException("Git is required for these tests.");
        AppDomain.CurrentDomain.ProcessExit += (_, _) => Sandbox.TryDelete(Root);
    }

    /// <summary>A Core instance whose locations are confirmed (so the native paths are allowed at once).</summary>
    public static async Task<GitRepository> CoreAsync(Action<GitReadOptions>? configure = null)
    {
        var core = new GitRepository(Git);
        configure?.Invoke(core.ReadOptions);
        await core.ConfirmLocationsAsync();
        return core;
    }
}

internal sealed class Sandbox : IDisposable
{
    private static int _counter;

    public Sandbox([CallerMemberName] string name = "")
    {
        Root = System.IO.Path.Combine(TestEnvironment.Root, $"{name}-{Interlocked.Increment(ref _counter)}");
        Directory.CreateDirectory(Root);
    }

    public string Root { get; }

    public string Path(params string[] parts) => System.IO.Path.Combine([Root, .. parts]);

    /// <summary>Creates a repository with deterministic settings and returns its checkout path.</summary>
    public string Init(string name = "repo", bool autocrlf = false)
    {
        var path = Path(name);
        Directory.CreateDirectory(path);
        Run(path, "init", "--quiet", "--initial-branch=main");
        Run(path, "config", "core.autocrlf", autocrlf ? "true" : "false");
        Run(path, "config", "core.safecrlf", "false");
        return path;
    }

    public string Write(string directory, string relative, string content) =>
        WriteBytes(directory, relative, new UTF8Encoding(false).GetBytes(content));

    public string WriteBytes(string directory, string relative, byte[] content)
    {
        var full = System.IO.Path.Combine(directory, relative);
        Directory.CreateDirectory(System.IO.Path.GetDirectoryName(full)!);
        File.WriteAllBytes(full, content);
        return full;
    }

    public string Commit(string directory, string message = "change")
    {
        Run(directory, "add", "-A");
        Run(directory, "commit", "--quiet", "--allow-empty", "-m", message);
        return Run(directory, "rev-parse", "HEAD").Trim();
    }

    public static string Run(string directory, params string[] args) => RunInput(directory, null, args);

    /// <summary>
    /// As <see cref="Run"/>, with variables (such as a fixed <c>GIT_COMMITTER_DATE</c>) for this one Git process. Never
    /// set them on the test process: tests run in parallel, and every Git process another test starts would inherit them.
    /// </summary>
    public static string RunWith(IReadOnlyDictionary<string, string> environment, string directory, params string[] args) =>
        RunProcess(directory, null, environment, args);

    public static string RunInput(string directory, string? input, params string[] args) => RunProcess(directory, input, null, args);

    private static string RunProcess(string directory, string? input, IReadOnlyDictionary<string, string>? environment, string[] args)
    {
        var info = new ProcessStartInfo(TestEnvironment.Git)
        {
            WorkingDirectory = directory, UseShellExecute = false, CreateNoWindow = true,
            RedirectStandardOutput = true, RedirectStandardError = true, RedirectStandardInput = input != null,
            StandardOutputEncoding = new UTF8Encoding(false)
        };
        info.Environment["LC_ALL"] = "C";
        info.Environment["GIT_OPTIONAL_LOCKS"] = "0";
        foreach (var (name, value) in environment ?? new Dictionary<string, string>())
            info.Environment[name] = value;
        foreach (var arg in args)
            info.ArgumentList.Add(arg);
        using var process = Process.Start(info)!;
        var output = process.StandardOutput.ReadToEndAsync();
        var error = process.StandardError.ReadToEndAsync();
        if (input != null)
        {
            process.StandardInput.Write(input);
            process.StandardInput.Close();
        }
        process.WaitForExit();
        if (process.ExitCode != 0)
            throw new InvalidOperationException($"git {string.Join(' ', args)} failed ({process.ExitCode}): {error.Result}");
        return output.Result;
    }

    public void Dispose() => TryDelete(Root);

    public static void TryDelete(string path)
    {
        for (var attempt = 0; attempt < 5 && Directory.Exists(path); attempt++)
        {
            try
            {
                foreach (var file in Directory.EnumerateFiles(path, "*", new EnumerationOptions
                         { RecurseSubdirectories = true, AttributesToSkip = FileAttributes.ReparsePoint }))
                    File.SetAttributes(file, FileAttributes.Normal);
                Directory.Delete(path, recursive: true);
            }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
            {
                Thread.Sleep(200);
            }
        }
    }
}
