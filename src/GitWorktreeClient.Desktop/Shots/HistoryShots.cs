using System.Diagnostics;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Headless;
using Avalonia.Styling;
using Avalonia.Threading;
using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Commands;
using GitWorktreeClient.Workspace.Comparison;
using GitWorktreeClient.Workspace.Dialogs;
using GitWorktreeClient.Workspace.Platform;
using GitWorktreeClient.Workspace.Settings;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Desktop.Shots;

/// <summary>
/// History and comparison renders (<c>--history-shots &lt;dir&gt; [--large &lt;checkout&gt;]</c>) and interaction checks
/// (<c>--history-selfcheck [--large &lt;checkout&gt;]</c>), headless, on a disposable <see cref="HistoryFixture"/>; the large
/// fixture (read-only) is used only for a search that runs long enough to show its progress. Settings go to throwaway
/// files. Owner: history feature.
/// </summary>
internal static class HistoryShots
{
    private static readonly (int Width, int Height)[] Sizes = [(1040, 608), (1270, 810)];
    private static readonly double[] Scales = [1.0, 1.5];

    /// <summary>Handles the history options; false when none is present.</summary>
    public static bool TryRun(string[] args, out int exitCode)
    {
        string? shots = null, large = null;
        var check = false;
        for (var index = 0; index < args.Length; index++)
            switch (args[index])
            {
                case "--history-shots" when index + 1 < args.Length: shots = args[++index]; break;
                case "--history-selfcheck": check = true; break;
                case "--large" when index + 1 < args.Length: large = args[++index]; break;
            }
        exitCode = 0;
        if (shots == null && !check)
            return false;
        AppBuilder.Configure<App>()
            .UseSkia()
            .UseHarfBuzz()
            .UseHeadless(new AvaloniaHeadlessPlatformOptions { UseHeadlessDrawing = false })
            .WithInterFont()
            .SetupWithoutStarting();
        exitCode = shots != null ? Render(shots, large) : HistoryCheck.Run(large);
        return true;
    }

    private static int Render(string directory, string? large)
    {
        Directory.CreateDirectory(directory);
        var clock = Stopwatch.StartNew();
        var git = GitRepository.FindGit() ?? throw new InvalidOperationException("Git is required.");
        using var fixture = HistoryFixture.Create(git);
        var settingsDirectory = Path.Combine(Path.GetTempPath(), $"gwc-history-shots-{Environment.ProcessId}");
        var written = 0;
        try
        {
            foreach (var (variant, theme, preference) in new[]
                     {
                         (ThemeVariant.Light, "light", ThemePreference.Light), (ThemeVariant.Dark, "dark", ThemePreference.Dark)
                     })
            {
                Application.Current!.RequestedThemeVariant = variant;
                foreach (var (width, height) in Sizes)
                {
                    var suffix = $"{theme}-{width}x{height}";
                    var window = Open(settingsDirectory, preference, width, height, fixture.Root);
                    written += Fixture(window, fixture, directory, suffix);
                    Close(window);
                    if (large != null && Directory.Exists(large))
                    {
                        var big = Open(settingsDirectory, preference, width, height, large);
                        written += LargeSearch(big, directory, suffix);
                        Close(big);
                    }
                }
            }
        }
        finally
        {
            try { Directory.Delete(settingsDirectory, recursive: true); }
            catch (IOException) { }
        }
        Console.WriteLine($"{written} screenshots in {clock.Elapsed.TotalSeconds:0.0} s");
        return 0;
    }

    private static int Fixture(MainWindow window, HistoryFixture fixture, string directory, string suffix)
    {
        var count = 0;
        var history = window.Controller.History;
        var shell = window.Shell;
        int Shot(string name)
        {
            var written = 0;
            foreach (var scale in Scales)
                written += Capture(window, directory, $"{name}-{suffix}", scale);
            return written;
        }

        window.SelectView(WorkspaceView.History);
        WaitHistory(window);
        count += Shot("history");

        // Comparison layouts on a C# rewrite with syntax colors from full-file context.
        SelectCommit(window, fixture.Commits["rewrite"]);
        SelectFile(window, "src/Orchard/Service.cs");
        foreach (var layout in new[] { "Unified", "Split", "Stacked" })
        {
            window.HistoryComparison.FindControl<RadioButton>($"{layout}Layout")!.IsChecked = true;
            Pump(() => false, 120);
            count += Shot($"comparison-{layout.ToLowerInvariant()}");
        }
        window.HistoryComparison.FindControl<RadioButton>("SplitLayout")!.IsChecked = true;

        // Text selection (Select all of one side) and the overflow menu.
        window.HistoryComparison.Diff.SelectAll();
        Pump(() => false, 60);
        count += Shot("comparison-selection");
        var more = window.HistoryComparison.FindControl<Button>("MoreButton")!;
        more.Flyout!.ShowAt(more);
        Pump(() => false, 150);
        count += Shot("comparison-overflow");
        more.Flyout.Hide();
        Pump(() => false, 60);

        // Special files of the rewrite commit.
        foreach (var (path, name, scrollRight) in new[]
                 {
                     ("notes/crlf.txt", "comparison-crlf", false), ("notes/ünïcödé 文件.txt", "comparison-unicode", false),
                     ("web/minified.js", "comparison-long-lines", true), ("assets/logo.png", "state-binary", false)
                 })
        {
            SelectFile(window, path);
            if (scrollRight)
                window.HistoryComparison.Diff.ScrollTo(0, 6_000);
            Pump(() => false, 80);
            count += Shot(name);
        }
        var limit = ComparisonDocument.SourceRowLimit;
        ComparisonDocument.SourceRowLimit = 1_000;
        try
        {
            SelectFile(window, "data/big.csv");
            count += Shot("state-too-large");
        }
        finally { ComparisonDocument.SourceRowLimit = limit; }

        // No file selected.
        history.SelectFile(null);
        Pump(() => false, 80);
        count += Shot("state-no-selection");

        // Rename without changes, mode only, submodule, root commit (added files).
        foreach (var (commit, path, name) in new[]
                 {
                     ("rename", "docs/new name.md", "state-rename"), ("mode", "tools/build.sh", "state-mode"),
                     ("submodule", "vendor/lib", "state-submodule"), ("root", "src/Orchard/Service.cs", "state-added-root")
                 })
        {
            SelectCommit(window, fixture.Commits[commit]);
            SelectFile(window, path);
            count += Shot(name);
        }

        // Merge commits: the parent picker (second parent chosen), and the octopus merge's three parents open.
        SelectCommit(window, fixture.Commits["merge"]);
        history.SelectedParent = history.ParentChoices[1];
        Pump(() => !history.IsLoadingFiles, 10_000);
        WaitComparison(window);
        count += Shot("history-merge-parent");
        SelectCommit(window, fixture.Commits["octopus"]);
        var picker = window.Sidebar.History.FindControl<ComboBox>("ParentPicker")!;
        picker.IsDropDownOpen = true;
        Pump(() => false, 150);
        count += Shot("history-octopus-parents");
        picker.IsDropDownOpen = false;
        Pump(() => false, 60);

        // Multi-selection: the squash bar (three tip commits), an ineligible selection, the squash and undo dialogs.
        var tip = Item(window, fixture.Commits["tip"]);
        var three = new[] { tip, Item(window, fixture.Commits["wording"]), Item(window, fixture.Commits["tidy"]) };
        history.SetSelection(three, tip);
        Pump(() => false, 120);
        count += Shot("history-squash-bar");
        _ = shell.Commands[HistoryCommands.SquashCommits].ExecuteAsync();
        Pump(() => shell.Dialogs.Current is SquashDialog, 10_000);
        Pump(() => false, 150);
        count += Shot("dialog-squash");
        shell.Dialogs.Current?.Cancel();
        Pump(() => false, 80);
        var gap = new[] { tip, Item(window, fixture.Commits["tidy"]) };
        history.SetSelection(gap, tip);
        Pump(() => false, 100);
        count += Shot("history-squash-ineligible");
        history.SetSelection([tip], tip);
        Pump(() => false, 60);
        _ = shell.Commands[HistoryCommands.UndoCommit].ExecuteAsync();
        Pump(() => shell.Dialogs.Current is UndoCommitDialog, 5_000);
        Pump(() => false, 150);
        count += Shot("dialog-undo");
        shell.Dialogs.Current?.Cancel();
        Pump(() => false, 80);

        // The commit context menu with a two-commit selection.
        history.SetSelection(gap, tip);
        var list = window.Sidebar.History.CommitList;
        list.ContextFlyout!.ShowAt(list.ContainerFromItem(tip) ?? list);
        Pump(() => false, 150);
        count += Shot("history-context-menu");
        list.ContextFlyout.Hide();
        Pump(() => false, 60);

        // Search results on the fixture.
        history.SearchText = "README";
        history.Search();
        Pump(() => !history.IsLoadingCommits, 10_000);
        WaitComparison(window);
        count += Shot("history-search-results");
        history.ClearSearch();
        WaitHistory(window);
        return count;
    }

    /// <summary>A message search over a million commits: progress while it runs, then the cancelled state.</summary>
    private static int LargeSearch(MainWindow window, string directory, string suffix)
    {
        var history = window.Controller.History;
        var shell = window.Shell;
        window.SelectView(WorkspaceView.History);
        WaitHistory(window);
        history.SearchText = "checkpoint";
        history.Search();
        Pump(() => shell.Operations.IsProgressVisible && history.Commits.Count > 0, 30_000);
        Pump(() => false, 100);
        var count = 0;
        foreach (var scale in Scales)
            count += Capture(window, directory, $"history-search-progress-{suffix}", scale);
        shell.Commands[WorkspaceCommands.CancelOperation].Execute(null);
        Pump(() => !history.IsSearching, 5_000);
        Pump(() => false, 100);
        foreach (var scale in Scales)
            count += Capture(window, directory, $"history-search-cancelled-{suffix}", scale);
        history.ClearSearch();
        return count;
    }

    // ------------------------------------------------------------------ helpers (shared with HistoryCheck)

    internal static MainWindow Open(string settingsDirectory, ThemePreference theme, int width, int height, string repository)
    {
        var settings = new SettingsStore(new SettingsLocation(Path.Combine(settingsDirectory, $"{Guid.NewGuid():N}.json")));
        settings.Load();
        settings.Update(s => s.Theme = theme);
        var window = new MainWindow(settings, Task.CompletedTask, null, theme) { Width = width, Height = height };
        window.Show();
        window.Shell.Start(repository);
        Pump(() => window.Controller.Session != null || window.Shell.Operations.Error != null, 60_000);
        if (window.Controller.Session == null)
            throw new InvalidOperationException($"Unable to open {repository}: {window.Shell.Operations.Error?.Summary}");
        Pump(() => false, 200);
        return window;
    }

    internal static void WaitHistory(MainWindow window)
    {
        var history = window.Controller.History;
        Pump(() => !history.IsLoadingCommits && history.Commits.Count > 0 && !history.IsLoadingFiles, 60_000);
        WaitComparison(window);
    }

    internal static CommitItem Item(MainWindow window, string id) =>
        window.Controller.History.Commits.First(item => item.Commit.Id == id);

    internal static void SelectCommit(MainWindow window, string id)
    {
        var history = window.Controller.History;
        var item = Item(window, id);
        history.SetSelection([item], item);
        Pump(() => !history.IsLoadingFiles, 10_000);
        WaitComparison(window);
    }

    internal static void SelectFile(MainWindow window, string path)
    {
        var history = window.Controller.History;
        history.FileFilter = "";
        history.SelectFile(history.Files.First(file => file.Path == path));
        WaitComparison(window);
    }

    internal static void WaitComparison(MainWindow window)
    {
        var comparison = window.Controller.History.Comparison;
        Pump(() => comparison.Document is { Status: not ComparisonStatus.Loading } || comparison.Request == null, 60_000);
        if (comparison.Document is { } document)
        {
            var stable = 0;
            var version = document.Tokens.Version;
            Pump(() =>
            {
                if (document.Tokens.Supported == false)
                    return true;
                var now = document.Tokens.Version;
                stable = now == version && now > 0 ? stable + 1 : 0;
                version = now;
                return stable > 25;
            }, 6_000);
        }
        Pump(() => false, 100);
    }

    internal static int Capture(MainWindow window, string directory, string name, double scale)
    {
        window.SetRenderScaling(scale);
        Pump(() => false, 60);
        using var bitmap = window.CaptureRenderedFrame() ?? throw new InvalidOperationException("No frame was rendered.");
        var file = Path.Combine(directory, $"{name}@{scale:0.0}x.png");
        bitmap.Save(file);
        Console.WriteLine(file);
        window.SetRenderScaling(1);
        return 1;
    }

    internal static void Close(Window window)
    {
        window.SetRenderScaling(1);
        window.Close();
        Pump(() => false, 20);
    }

    internal static void Pump(Func<bool> done, int timeoutMs)
    {
        var clock = Stopwatch.StartNew();
        while (clock.ElapsedMilliseconds < timeoutMs)
        {
            Dispatcher.UIThread.RunJobs();
            AvaloniaHeadlessPlatform.ForceRenderTimerTick();
            Dispatcher.UIThread.RunJobs();
            if (done())
                return;
            Thread.Sleep(5);
        }
    }
}
