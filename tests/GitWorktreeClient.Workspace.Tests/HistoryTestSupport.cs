using System.Collections.Concurrent;
using System.Diagnostics;
using System.Text;
using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Operations;
using GitWorktreeClient.Workspace.Platform;
using GitWorktreeClient.Workspace.Settings;
using GitWorktreeClient.Workspace.Threading;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Workspace.Tests;

/// <summary>A UI thread for tests: posted actions run only when the test thread pumps (like a dispatcher).</summary>
internal sealed class PumpedDispatcher : IUiDispatcher
{
    private readonly Thread _thread = Thread.CurrentThread;
    private readonly ConcurrentQueue<Action> _queue = new();

    public bool CheckAccess() => Thread.CurrentThread == _thread;
    public void Post(Action action) => _queue.Enqueue(action);

    /// <summary>Runs posted actions until <paramref name="done"/> holds; false on timeout.</summary>
    public bool Pump(Func<bool> done, int timeoutMs = 30_000)
    {
        var clock = Stopwatch.StartNew();
        while (clock.ElapsedMilliseconds < timeoutMs)
        {
            while (_queue.TryDequeue(out var action))
                action();
            if (done())
                return true;
            Thread.Sleep(5);
        }
        while (_queue.TryDequeue(out var action))
            action();
        return done();
    }

    public void Drain(int milliseconds) => Pump(() => false, milliseconds);
}

internal sealed class FixedGitDiscovery : IGitDiscovery
{
    public string? FindGit() => GitRepository.FindGit();
    public IReadOnlyList<string> Candidates() => GitRepository.FindGitExecutables();
}

/// <summary>
/// A disposable repository under %TEMP%. Git runs with a throwaway global configuration and no system configuration
/// (also for the code under test, through the process environment), so the user's configuration is never read or changed.
/// </summary>
internal sealed class GitSandbox : IDisposable
{
    private static readonly string GlobalConfig = CreateGlobalConfig();
    private DateTimeOffset _clock = new(2026, 1, 5, 9, 0, 0, TimeSpan.Zero);

    public GitSandbox()
    {
        Executable = GitRepository.FindGit() ?? throw new InvalidOperationException("Git is required for this test.");
        Root = Path.Combine(Path.GetTempPath(), "gwc-hist-" + Guid.NewGuid().ToString("N")[..12]);
        Directory.CreateDirectory(Root);
        Run("init", "--quiet", "--initial-branch=main");
        Run("config", "user.name", "Test Author");
        Run("config", "user.email", "test@example.invalid");
        Run("config", "core.autocrlf", "false");
        Run("config", "commit.gpgsign", "false");
    }

    private static string CreateGlobalConfig()
    {
        var file = Path.Combine(Path.GetTempPath(), $"gwc-hist-global-{Environment.ProcessId}.gitconfig");
        File.WriteAllText(file, "");
        Environment.SetEnvironmentVariable("GIT_CONFIG_GLOBAL", file);
        Environment.SetEnvironmentVariable("GIT_CONFIG_NOSYSTEM", "1");
        return file;
    }

    public string Executable { get; }
    public string Root { get; }

    public void Write(string path, string text) => WriteBytes(path, new UTF8Encoding(false).GetBytes(text));

    public void WriteBytes(string path, byte[] bytes)
    {
        var full = Path.Combine(Root, path.Replace('/', Path.DirectorySeparatorChar));
        Directory.CreateDirectory(Path.GetDirectoryName(full)!);
        File.WriteAllBytes(full, bytes);
    }

    public string Commit(string message, bool all = true)
    {
        if (all)
            Run("add", "-A");
        _clock = _clock.AddMinutes(5);
        Run("commit", "--quiet", "--allow-empty", "-m", message);
        return Head();
    }

    public string Head() => Run("rev-parse", "HEAD").Trim();

    /// <summary>Imports <paramref name="count"/> linear commits (one file changing) through fast-import, quickly.</summary>
    public string Import(int count, string subject = "Commit")
    {
        var stream = new StringBuilder();
        for (var index = 1; index <= count; index++)
        {
            var message = $"{subject} {index}\n";
            var content = $"line {index}\n";
            stream.Append("commit refs/heads/main\n");
            stream.Append($"committer Test Author <test@example.invalid> {1_700_000_000 + index * 60} +0000\n");
            stream.Append($"data {Encoding.UTF8.GetByteCount(message)}\n{message}");
            stream.Append($"M 100644 inline counter.txt\ndata {Encoding.UTF8.GetByteCount(content)}\n{content}\n");
        }
        RunWithInput(stream.ToString(), "fast-import", "--quiet");
        Run("reset", "--quiet", "--hard", "main");
        return Head();
    }

    public string Run(params string[] args) => RunWithInput(null, args);

    public string RunWithInput(string? input, params string[] args)
    {
        var info = new ProcessStartInfo(Executable)
        {
            WorkingDirectory = Root, UseShellExecute = false, RedirectStandardOutput = true, RedirectStandardError = true,
            RedirectStandardInput = input != null, CreateNoWindow = true, StandardOutputEncoding = Encoding.UTF8
        };
        foreach (var arg in args)
            info.ArgumentList.Add(arg);
        var date = _clock.ToString("yyyy-MM-ddTHH:mm:sszzz");
        info.Environment["GIT_AUTHOR_DATE"] = date;
        info.Environment["GIT_COMMITTER_DATE"] = date;
        using var process = Process.Start(info)!;
        if (input != null)
        {
            process.StandardInput.Write(input);
            process.StandardInput.Close();
        }
        var output = process.StandardOutput.ReadToEndAsync();
        var error = process.StandardError.ReadToEnd();
        process.WaitForExit();
        if (process.ExitCode != 0)
            throw new InvalidOperationException($"git {string.Join(' ', args)} failed ({process.ExitCode}): {error}");
        return output.Result;
    }

    public void Dispose()
    {
        try
        {
            foreach (var file in Directory.EnumerateFiles(Root, "*", SearchOption.AllDirectories))
                File.SetAttributes(file, FileAttributes.Normal);
            Directory.Delete(Root, recursive: true);
        }
        catch (IOException) { }
        catch (UnauthorizedAccessException) { }
    }
}

/// <summary>A workspace controller over a sandbox, driven on the test thread.</summary>
internal sealed class WorkspaceHarness : IDisposable
{
    private readonly string _settings = Path.Combine(Path.GetTempPath(), "gwc-hist-settings-" + Guid.NewGuid().ToString("N")[..12] + ".json");

    public WorkspaceHarness(string checkout)
    {
        Ui = new PumpedDispatcher();
        Operations = new OperationTracker(Ui);
        var settings = new SettingsStore(new SettingsLocation(_settings));
        settings.Load();
        Controller = new WorkspaceController(Ui, new FixedGitDiscovery(), Operations, settings);
        Controller.Open(checkout);
        if (!Ui.Pump(() => Controller.Session != null || Operations.Error != null))
            throw new TimeoutException("The checkout did not open.");
        if (Controller.Session == null)
            throw new InvalidOperationException(Operations.Error?.Details);
    }

    public PumpedDispatcher Ui { get; }
    public OperationTracker Operations { get; }
    public WorkspaceController Controller { get; }
    public HistoryWorkflow History => Controller.History;

    public void EnterHistory()
    {
        Controller.SetView(WorkspaceView.History);
        WaitCommits();
    }

    public void WaitCommits() =>
        Assert.True(Ui.Pump(() => !History.IsLoadingCommits && History.Page != null && !History.IsLoadingFiles), "History did not load.");

    public void Refresh()
    {
        var generation = Controller.Generation;
        Controller.Refresh();
        Assert.True(Ui.Pump(() => !Operations.IsBusy && Controller.Generation > generation));
        WaitCommits();
    }

    public void Dispose()
    {
        try { File.Delete(_settings); }
        catch (IOException) { }
    }
}
