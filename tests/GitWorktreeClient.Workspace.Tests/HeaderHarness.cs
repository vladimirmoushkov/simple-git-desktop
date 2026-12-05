using System.Collections.Concurrent;
using System.Diagnostics;
using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Dialogs;
using GitWorktreeClient.Workspace.Platform;
using GitWorktreeClient.Workspace.Settings;
using GitWorktreeClient.Workspace.Shell;
using GitWorktreeClient.Workspace.Threading;

namespace GitWorktreeClient.Workspace.Tests;

/// <summary>
/// Disposable Git repositories for the header tests. Every Git process (the CLI here and Core's) runs with a private
/// global configuration (<c>GIT_CONFIG_GLOBAL</c>), no terminal prompts and no credential helper, so the user's
/// configuration and credential store are never read or changed.
/// </summary>
internal static class GitSandbox
{
    public static string Root { get; }
    public static string Git { get; }

    static GitSandbox()
    {
        // Long form of %TEMP% on Windows: Git reports long paths, and the registry compares paths as text.
        var temp = OperatingSystem.IsWindows()
            ? Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Temp")
            : Path.GetTempPath();
        Root = Path.Combine(temp, $"gwc-header-tests-{Environment.ProcessId}");
        Directory.CreateDirectory(Root);
        var global = Path.Combine(Root, "gitconfig");
        File.WriteAllText(global,
            "[user]\n\tname = Header Tests\n\temail = header-tests@example.invalid\n[init]\n\tdefaultBranch = main\n" +
            "[advice]\n\tdetachedHead = false\n[gc]\n\tauto = 0\n[maintenance]\n\tauto = false\n" +
            "[protocol \"file\"]\n\tallow = always\n[protocol \"ext\"]\n\tallow = always\n[credential]\n\thelper =\n" +
            "[core]\n\tautocrlf = false\n");
        Environment.SetEnvironmentVariable("GIT_CONFIG_GLOBAL", global);
        Environment.SetEnvironmentVariable("GIT_TERMINAL_PROMPT", "0");
        Environment.SetEnvironmentVariable("GCM_INTERACTIVE", "never");
        Git = Environment.GetEnvironmentVariable("GWC_TEST_GIT") is { Length: > 0 } chosen ? chosen
            : GitRepository.FindGit() ?? throw new InvalidOperationException("Git is required for these tests.");
        AppDomain.CurrentDomain.ProcessExit += (_, _) => DeleteDirectory(Root);
    }

    public static string NewDirectory(string name)
    {
        var path = Path.Combine(Root, $"{name}-{Guid.NewGuid():N}"[..Math.Min(name.Length + 9, 40)]);
        Directory.CreateDirectory(path);
        return path;
    }

    public static string Run(string directory, params string[] args)
    {
        var (code, output, error) = TryRun(directory, args);
        if (code != 0)
            throw new InvalidOperationException($"git {string.Join(' ', args)} failed in {directory}: {error}");
        return output;
    }

    public static (int Code, string Output, string Error) TryRun(string directory, params string[] args)
    {
        var info = new ProcessStartInfo(Git)
        {
            WorkingDirectory = directory,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            UseShellExecute = false,
            CreateNoWindow = true
        };
        foreach (var argument in args)
            info.ArgumentList.Add(argument);
        using var process = Process.Start(info)!;
        var output = process.StandardOutput.ReadToEndAsync();
        var error = process.StandardError.ReadToEnd();
        process.WaitForExit();
        return (process.ExitCode, output.Result.Trim(), error.Trim());
    }

    /// <summary>A repository with one commit on main.</summary>
    public static string Init(string name = "repo", bool commit = true)
    {
        var path = Path.Combine(NewDirectory(name), name);
        Directory.CreateDirectory(path);
        Run(path, "init", "--quiet", "--initial-branch=main");
        if (commit)
            Commit(path, "README.md", $"# {name}\n", "Initial commit");
        return path;
    }

    /// <summary>A bare origin with main, and a clone of it tracking origin/main.</summary>
    public static (string Origin, string Clone) Published(string name = "repo")
    {
        var source = Init(name);
        var origin = Path.Combine(Path.GetDirectoryName(source)!, $"{name}-origin.git");
        Run(Path.GetDirectoryName(source)!, "init", "--bare", "--quiet", "--initial-branch=main", origin);
        Run(source, "remote", "add", "origin", origin);
        Run(source, "push", "--quiet", "-u", "origin", "main");
        return (origin, source);
    }

    public static string CloneOf(string origin, string name)
    {
        var path = Path.Combine(NewDirectory(name), name);
        Run(Path.GetDirectoryName(path)!, "clone", "--quiet", origin, path);
        return path;
    }

    public static string Commit(string directory, string file, string content, string message)
    {
        var path = Path.Combine(directory, file);
        Directory.CreateDirectory(Path.GetDirectoryName(path)!);
        File.WriteAllText(path, content);
        Run(directory, "add", "--", file);
        Run(directory, "commit", "--quiet", "-m", message);
        return Run(directory, "rev-parse", "HEAD");
    }

    public static void DeleteDirectory(string path)
    {
        for (var attempt = 0; attempt < 5 && Directory.Exists(path); attempt++)
        {
            try
            {
                foreach (var file in Directory.EnumerateFiles(path, "*", SearchOption.AllDirectories))
                    File.SetAttributes(file, FileAttributes.Normal);
                Directory.Delete(path, recursive: true);
            }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
            {
                Thread.Sleep(100);
            }
        }
    }
}

/// <summary>
/// A single-threaded UI: posted actions and <c>await</c> continuations run on the test thread when it pumps, as on a
/// real UI thread. Tests are synchronous and pump until a condition holds.
/// </summary>
internal sealed class PumpDispatcher : SynchronizationContext, IUiDispatcher
{
    private readonly ConcurrentQueue<Action> _queue = new();
    private readonly Thread _thread = Thread.CurrentThread;

    public bool CheckAccess() => Thread.CurrentThread == _thread;

    void IUiDispatcher.Post(Action action) => _queue.Enqueue(action);

    public override void Post(SendOrPostCallback callback, object? state) => _queue.Enqueue(() => callback(state));

    public override void Send(SendOrPostCallback callback, object? state)
    {
        if (CheckAccess())
            callback(state);
        else
            throw new NotSupportedException();
    }

    public override SynchronizationContext CreateCopy() => this;

    /// <summary>Runs posted work until <paramref name="done"/> holds; false on timeout.</summary>
    public bool RunUntil(Func<bool> done, int timeoutMs = 30_000)
    {
        var clock = Stopwatch.StartNew();
        while (true)
        {
            while (_queue.TryDequeue(out var action))
                action();
            if (done())
                return true;
            if (clock.ElapsedMilliseconds > timeoutMs)
                return false;
            Thread.Sleep(2);
        }
    }

    public void Drain(int milliseconds = 50) => RunUntil(() => false, milliseconds);
}

internal sealed class TestFiles : IFilePicker
{
    public Queue<string?> Folders { get; } = new();
    public Task<string?> PickFolderAsync(string title, string? startDirectory = null) =>
        Task.FromResult(Folders.Count > 0 ? Folders.Dequeue() : null);
    public Task<string?> PickFileAsync(string title, string? startDirectory = null, IReadOnlyList<FileFilter>? filters = null) =>
        Task.FromResult<string?>(null);
    public Task<string?> PickSaveFileAsync(string title, string? suggestedName = null, string? startDirectory = null,
        IReadOnlyList<FileFilter>? filters = null) => Task.FromResult<string?>(null);
}

internal sealed class TestPlatform : IGitDiscovery, IShellLauncher, IClipboardService, IThemeService, IWindowChrome
{
    public List<string> Terminals { get; } = [];
    public string? FindGit() => GitSandbox.Git;
    public IReadOnlyList<string> Candidates() => [GitSandbox.Git];
    public Task OpenFolderAsync(string path) => Task.CompletedTask;
    public Task RevealFileAsync(string path) => Task.CompletedTask;
    public Task OpenTerminalAsync(string directory) { Terminals.Add(directory); return Task.CompletedTask; }
    public Task OpenFileAsync(string path) => Task.CompletedTask;
    public Task OpenUriAsync(Uri uri) => Task.CompletedTask;
    public Task SetTextAsync(string text) => Task.CompletedTask;
    public bool IsDark => false;
    public event Action? Changed { add { } remove { } }
    public ThemePreference Preference { get; set; }
    public ChromeKind Kind => ChromeKind.CustomRight;
    public double LeadingInset => 0;
}

/// <summary>The real shell view-model over real Git, with a pumped UI thread, a test file picker and throwaway settings.</summary>
internal sealed class HeaderHarness : IDisposable
{
    private readonly SynchronizationContext? _previous;

    public HeaderHarness(Action<AppSettings>? configure = null)
    {
        _ = GitSandbox.Root;
        _previous = SynchronizationContext.Current;
        Ui = new PumpDispatcher();
        SynchronizationContext.SetSynchronizationContext(Ui);
        var directory = GitSandbox.NewDirectory("settings");
        Settings = new SettingsStore(new SettingsLocation(Path.Combine(directory, "settings.json")));
        Settings.Load();
        if (configure != null)
            Settings.Update(configure);
        Platform = new TestPlatform();
        Files = new TestFiles();
        Shell = new ShellViewModel(Ui, new PlatformServices(Platform, Platform, Platform, Files, Platform, Platform), Settings,
            Task.CompletedTask);
        // As the window does at startup (no path; the registry is empty unless configured, so nothing opens).
        Shell.Start(null);
        Ui.RunUntil(() => !Shell.Operations.IsBusy && (Shell.ShowWelcome || Shell.Workspace.HasSession || Shell.Workspace.IsOpening), 5_000);
    }

    public PumpDispatcher Ui { get; }
    public SettingsStore Settings { get; }
    public TestPlatform Platform { get; }
    public TestFiles Files { get; }
    public ShellViewModel Shell { get; }
    public TitleBarViewModel Title => Shell.Title;

    /// <summary>Opens a checkout and waits until its status and remotes are read.</summary>
    public void Open(string path)
    {
        Shell.Workspace.Open(path);
        WaitForCheckout(path);
    }

    public void WaitForCheckout(string path)
    {
        Assert.True(Ui.RunUntil(() => Shell.Workspace.Session is { } session && PathKeys.Same(session.CheckoutPath, Path.GetFullPath(path)) &&
            Title.Remotes != null && !Shell.Operations.IsBusy), $"{path} did not open: {Shell.Operations.Error?.Details}");
    }

    /// <summary>Waits for the background work started by a write (refresh, list reads) to finish.</summary>
    public void Settle() => Assert.True(Ui.RunUntil(() => !Shell.Operations.IsBusy && (Title.Remotes != null || Shell.Workspace.Session == null)),
        "work did not settle");

    public Task<bool> Execute(string command, object? parameter = null) => Shell.Commands[command].ExecuteAsync(parameter);

    public T Dialog<T>() where T : DialogViewModel
    {
        Assert.True(Ui.RunUntil(() => Shell.Dialogs.Current is T, 15_000),
            $"expected {typeof(T).Name}, got {Shell.Dialogs.Current?.GetType().Name ?? "none"}; error: {Shell.Operations.Error?.Details}");
        return (T)Shell.Dialogs.Current!;
    }

    public void Accept(DialogViewModel dialog)
    {
        Assert.True(dialog.CanAccept, $"{dialog.Title} cannot be accepted: {dialog.Error}");
        dialog.Accept();
        Ui.RunUntil(() => dialog.IsClosed || dialog.HasError && !dialog.IsBusy, 60_000);
    }

    public void Finish(Task task, int timeoutMs = 60_000)
    {
        Assert.True(Ui.RunUntil(() => task.IsCompleted, timeoutMs), "the command did not finish");
        Settle();
    }

    public IReadOnlyList<T> Rows<T>(Selectors.SelectorViewModel<T> selector) where T : Selectors.SelectorItem
    {
        selector.Opened();
        Assert.True(Ui.RunUntil(() => !selector.IsLoading && selector.Items.Count > 0, 15_000), $"{selector.Name} did not load: {selector.Message}");
        selector.Closed();
        return selector.Items;
    }

    public void Dispose()
    {
        Ui.Drain(20);
        SynchronizationContext.SetSynchronizationContext(_previous);
    }
}
