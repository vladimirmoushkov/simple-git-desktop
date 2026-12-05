using System.Collections.Concurrent;
using System.Diagnostics;
using System.Text;
using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Comparison;
using GitWorktreeClient.Workspace.Platform;
using GitWorktreeClient.Workspace.Settings;
using GitWorktreeClient.Workspace.Shell;
using GitWorktreeClient.Workspace.Threading;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Workspace.Tests;

/// <summary>
/// A UI thread for tests: one dedicated thread with a synchronization context, so workflow code and its
/// <c>ConfigureAwait(true)</c> continuations run there exactly as on the app's UI thread.
/// </summary>
internal sealed class TestUiThread : IUiDispatcher, IDisposable
{
    private readonly BlockingCollection<Action> _queue = new();
    private readonly Thread _thread;

    public TestUiThread()
    {
        _thread = new Thread(() =>
        {
            SynchronizationContext.SetSynchronizationContext(new Context(this));
            foreach (var action in _queue.GetConsumingEnumerable())
                action();
        }) { IsBackground = true, Name = "test-ui" };
        _thread.Start();
    }

    public bool CheckAccess() => Thread.CurrentThread == _thread;

    public void Post(Action action)
    {
        if (!_queue.IsAddingCompleted)
            _queue.Add(action);
    }

    public Task<T> Invoke<T>(Func<T> function)
    {
        var completion = new TaskCompletionSource<T>(TaskCreationOptions.RunContinuationsAsynchronously);
        Post(() =>
        {
            try { completion.SetResult(function()); }
            catch (Exception ex) { completion.SetException(ex); }
        });
        return completion.Task;
    }

    public Task Invoke(Action action) => Invoke(() => { action(); return true; });

    /// <summary>Runs an async function on the UI thread and waits for it (its awaits resume on the UI thread).</summary>
    public Task<T> InvokeAsync<T>(Func<Task<T>> function) => Invoke(function).Unwrap();

    public void Dispose() => _queue.CompleteAdding();

    private sealed class Context(TestUiThread owner) : SynchronizationContext
    {
        public override void Post(SendOrPostCallback d, object? state) => owner.Post(() => d(state));
        public override void Send(SendOrPostCallback d, object? state) => throw new NotSupportedException();
    }
}

/// <summary>Git on disposable repositories under %TEMP% with an isolated (empty) global configuration.</summary>
internal static class TestGit
{
    private static readonly Lazy<string> GlobalConfig = new(() =>
    {
        var file = Path.Combine(Path.GetTempPath(), $"gwc-changes-tests-gitconfig-{Environment.ProcessId}");
        File.WriteAllText(file, "[user]\n\tname = Test Author\n\temail = test@example.invalid\n[core]\n\tautocrlf = false\n[init]\n\tdefaultBranch = main\n");
        // Process-wide: the app's GitRepository inherits it. Never the user's global configuration.
        Environment.SetEnvironmentVariable("GIT_CONFIG_GLOBAL", file);
        Environment.SetEnvironmentVariable("GIT_CONFIG_NOSYSTEM", "1");
        return file;
    });

    public static string Executable { get; } = GitRepository.FindGit() ?? throw new InvalidOperationException("Git is required for these tests.");

    public static string NewRoot()
    {
        _ = GlobalConfig.Value;
        var root = Path.Combine(Path.GetTempPath(), "gwc-changes-tests", Guid.NewGuid().ToString("N")[..10]);
        Directory.CreateDirectory(root);
        return root;
    }

    public static string Run(string directory, params string[] args)
    {
        _ = GlobalConfig.Value;
        var info = new ProcessStartInfo(Executable)
        {
            WorkingDirectory = directory,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            UseShellExecute = false,
            StandardOutputEncoding = Encoding.UTF8,
            StandardErrorEncoding = Encoding.UTF8
        };
        info.ArgumentList.Add("-c");
        info.ArgumentList.Add("core.quotepath=false");
        foreach (var arg in args)
            info.ArgumentList.Add(arg);
        using var process = Process.Start(info)!;
        var output = process.StandardOutput.ReadToEndAsync();
        var error = process.StandardError.ReadToEnd();
        process.WaitForExit();
        if (process.ExitCode != 0)
            throw new InvalidOperationException($"git {string.Join(' ', args)} failed ({process.ExitCode}): {error}");
        return output.Result;
    }

    /// <summary>A repository with one commit of <paramref name="files"/>.</summary>
    public static string NewRepository(string root, string name, params (string Path, string Text)[] files)
    {
        var repo = Path.Combine(root, name);
        Directory.CreateDirectory(repo);
        Run(repo, "init", "-q");
        foreach (var (path, text) in files)
            Write(repo, path, text);
        if (files.Length > 0)
        {
            Run(repo, "add", "-A");
            Run(repo, "commit", "-q", "-m", "Initial import");
        }
        return repo;
    }

    public static void Write(string repo, string path, string text)
    {
        var full = Path.Combine(repo, path);
        Directory.CreateDirectory(Path.GetDirectoryName(full)!);
        File.WriteAllText(full, text);
    }

    /// <summary>`git status --porcelain=v1 -z` entries as (XY, path).</summary>
    public static IReadOnlyList<(string Code, string Path)> Status(string repo)
    {
        var fields = Run(repo, "status", "--porcelain=v1", "-z", "--untracked-files=all").Split('\0', StringSplitOptions.RemoveEmptyEntries);
        var entries = new List<(string, string)>();
        for (var index = 0; index < fields.Length; index++)
        {
            var code = fields[index][..2];
            entries.Add((code, fields[index][3..]));
            if (code[0] is 'R' or 'C')
                index++;
        }
        return entries;
    }

    public static void Delete(string root)
    {
        try
        {
            foreach (var file in Directory.EnumerateFiles(root, "*", SearchOption.AllDirectories))
                File.SetAttributes(file, FileAttributes.Normal);
            Directory.Delete(root, recursive: true);
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { }
    }
}

/// <summary>The real shell view-model over a real checkout, driven on a test UI thread.</summary>
internal sealed class ChangesHarness : IAsyncDisposable
{
    private ChangesHarness(TestUiThread ui, ShellViewModel shell, SettingsStore settings)
    {
        Ui = ui;
        Shell = shell;
        Settings = settings;
    }

    public TestUiThread Ui { get; }
    public ShellViewModel Shell { get; }
    public SettingsStore Settings { get; }
    public ChangesWorkflow Changes => Shell.Changes;
    public ComposerViewModel Composer => Shell.Composer;

    public static async Task<ChangesHarness> OpenAsync(string checkout, string settingsFile, Action<AppSettings>? configure = null)
    {
        var ui = new TestUiThread();
        var settings = new SettingsStore(new SettingsLocation(settingsFile));
        settings.Load();
        var shell = await ui.Invoke(() =>
        {
            if (configure != null)
                settings.Update(configure);
            var platform = new PlatformServices(new Discovery(), new NoShell(), new NoClipboard(), new NoFiles(), new NoTheme(), new NoChrome());
            var created = new ShellViewModel(ui, platform, settings, Task.CompletedTask, new ComparisonService());
            created.Start(checkout);
            return created;
        });
        var harness = new ChangesHarness(ui, shell, settings);
        await harness.WaitAsync(() => shell.Workspace.Session != null && !shell.Workspace.IsOpening);
        await harness.WhenIdleAsync();
        return harness;
    }

    public Task<T> Get<T>(Func<T> read) => Ui.Invoke(read);

    public Task Do(Action action) => Ui.Invoke(action);

    public Task<T> DoAsync<T>(Func<Task<T>> action) => Ui.InvokeAsync(action);

    /// <summary>Waits until <paramref name="condition"/> holds on the UI thread.</summary>
    public async Task WaitAsync(Func<bool> condition, int timeoutMs = 30_000)
    {
        var clock = Stopwatch.StartNew();
        while (!await Ui.Invoke(condition))
        {
            if (clock.ElapsedMilliseconds > timeoutMs)
                throw new TimeoutException("The condition was not met in time.");
            await Task.Delay(10);
        }
    }

    /// <summary>No operation runs, the identity and the pending-commit read have settled.</summary>
    public async Task WhenIdleAsync()
    {
        await Task.Delay(30);
        await WaitAsync(() => !Shell.Operations.IsBusy && !Shell.Workspace.IsOpening && Composer.Identity.Source != "Reading the commit identity…");
        await Task.Delay(150);
        await WaitAsync(() => !Shell.Operations.IsBusy);
    }

    public async Task RefreshAsync()
    {
        await Do(() => Shell.Workspace.Refresh());
        await WhenIdleAsync();
    }

    public async ValueTask DisposeAsync()
    {
        await Ui.Invoke(() => Composer.Drafts.Flush());
        await Settings.FlushAsync();
        Ui.Dispose();
    }

    public FileItem Unstaged(string path) => Changes.Unstaged.Single(item => item.Path == path);
    public FileItem Staged(string path) => Changes.Staged.Single(item => item.Path == path);

    private sealed class Discovery : IGitDiscovery
    {
        public string? FindGit() => TestGit.Executable;
        public IReadOnlyList<string> Candidates() => [TestGit.Executable];
    }

    private sealed class NoShell : IShellLauncher
    {
        public Task OpenFolderAsync(string path) => Task.CompletedTask;
        public Task RevealFileAsync(string path) => Task.CompletedTask;
        public Task OpenTerminalAsync(string directory) => Task.CompletedTask;
        public Task OpenFileAsync(string path) => Task.CompletedTask;
        public Task OpenUriAsync(Uri uri) => Task.CompletedTask;
    }

    private sealed class NoClipboard : IClipboardService
    {
        public Task SetTextAsync(string text) => Task.CompletedTask;
    }

    private sealed class NoFiles : IFilePicker
    {
        public Task<string?> PickFolderAsync(string title, string? startDirectory = null) => Task.FromResult<string?>(null);
        public Task<string?> PickFileAsync(string title, string? startDirectory = null, IReadOnlyList<FileFilter>? filters = null) => Task.FromResult<string?>(null);
        public Task<string?> PickSaveFileAsync(string title, string? suggestedName = null, string? startDirectory = null,
            IReadOnlyList<FileFilter>? filters = null) => Task.FromResult<string?>(null);
    }

    private sealed class NoTheme : IThemeService
    {
        public bool IsDark => false;
        public ThemePreference Preference { get; set; }
        public event Action? Changed { add { } remove { } }
    }

    private sealed class NoChrome : IWindowChrome
    {
        public ChromeKind Kind => ChromeKind.CustomRight;
        public double LeadingInset => 0;
    }
}
