using System.Diagnostics;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Controls.Documents;
using Avalonia.Headless;
using Avalonia.Layout;
using Avalonia.Markup.Xaml;
using Avalonia.Markup.Xaml.MarkupExtensions;
using Avalonia.Media;
using Avalonia.Media.Imaging;
using Avalonia.Styling;
using Avalonia.Threading;
using SimpleGit.Workspace.Comparison;
using SimpleGit.Workspace.Dialogs;
using SimpleGit.Workspace.Operations;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Selectors;
using SimpleGit.Workspace.Settings;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// <c>--shots &lt;dir&gt; [--repo &lt;path&gt;]</c>: renders the real main window with real repository data through
/// Avalonia.Headless (Skia) for design review, in light and dark:
/// <list type="bullet">
/// <item>Changes and History at 1040×608 (the minimum window) and 1270×810, scale 1.0, 1.5 and 2.0;</item>
/// <item>at 1270×810 and at the minimum size, scale 1.0 and 1.5: each selector flyout open, the sync menu, the status
/// row busy and with an error, a confirmation dialog, the form dialog base, a message with details, and the welcome
/// state;</item>
/// <item>an icon contact sheet;</item>
/// <item>the stash states (<see cref="StashShots"/>) on a disposable fixture.</item>
/// <item>the sync button's commits card and the Commit button's label on their own fixture (<see cref="SyncShots"/>).</item>
/// </list>
/// Settings go to a throwaway file, so the user's settings are never read or written.
/// </summary>
internal static class ShotRunner
{
    private static readonly (int Width, int Height)[] Sizes = [(1040, 608), (1270, 810)];
    private static readonly double[] Scales = [1.0, 1.5, 2.0];
    private static readonly double[] StateScales = [1.0, 1.5];

    public static int Run(string directory, string? repository)
    {
        repository ??= Environment.CurrentDirectory;
        Directory.CreateDirectory(directory);
        var clock = Stopwatch.StartNew();
        AppBuilder.Configure<App>()
            .UseSkia()
            .UseHarfBuzz()
            .UseHeadless(new AvaloniaHeadlessPlatformOptions { UseHeadlessDrawing = false })
            .WithInterFont()
            .SetupWithoutStarting();

        var settingsDirectory = Path.Combine(Path.GetTempPath(), $"simplegit-shots-{Environment.ProcessId}");
        // One comparison cache for every window: the second and later windows reuse completed comparisons.
        var comparisons = new ComparisonService();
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
                    var window = OpenWindow(settingsDirectory, preference, comparisons, width, height, repository);
                    if (window == null)
                        return 1;
                    // A typed message, so the Changes shots show Commit as it looks when it can commit.
                    window.Shell.Composer.Message = "Raise the moisture target on hot days";
                    foreach (var view in new[] { WorkspaceView.Changes, WorkspaceView.History })
                    {
                        if (view == WorkspaceView.History)
                            window.SelectView(WorkspaceView.History);
                        WaitForView(window, view);
                        foreach (var scale in Scales)
                            written += Capture(window, directory, $"{view.ToString().ToLowerInvariant()}-{theme}-{width}x{height}", scale);
                    }
                    window.SelectView(WorkspaceView.Changes);
                    WaitForView(window, WorkspaceView.Changes);
                    written += States(window, directory, theme, width, height);
                    Close(window);

                    var welcome = OpenWindow(settingsDirectory, preference, comparisons, width, height, null)!;
                    Pump(() => welcome.Shell.ShowWelcome, 5_000);
                    foreach (var scale in StateScales)
                        written += Capture(welcome, directory, $"welcome-{theme}-{width}x{height}", scale);
                    Close(welcome);
                }
                written += WriteIconSheet(directory, theme);
            }
            // The stash row, list, a stash, and the stash, switch and delete dialogs (their own disposable fixture).
            written += StashShots.Render(directory);
            // The sync button's commits card and the Commit button's label need branches ahead of and behind a remote:
            // they render on their own disposable fixture, never on --repo.
            written += SyncShots.Render(directory);
        }
        finally
        {
            try { Directory.Delete(settingsDirectory, recursive: true); }
            catch (IOException) { }
        }
        Console.WriteLine($"{written} screenshots in {clock.Elapsed.TotalSeconds:0.0} s");
        return 0;
    }

    private static MainWindow? OpenWindow(string settingsDirectory, ThemePreference theme, ComparisonService comparisons,
        int width, int height, string? repository)
    {
        // A fresh throwaway settings file per window: no recent entries, the theme forced for this render.
        var file = Path.Combine(settingsDirectory, $"{Guid.NewGuid():N}.json");
        var settings = new SettingsStore(new SettingsLocation(file));
        settings.Load();
        settings.Update(s => s.Theme = theme);
        var window = new MainWindow(settings, Task.CompletedTask, comparisons, theme) { Width = width, Height = height };
        window.Show();
        window.Shell.Start(repository);
        if (repository == null)
            return window;
        Pump(() => window.Controller.Session != null || window.Shell.Operations.Error != null, 30_000);
        if (window.Shell.Operations.Error is { } error && window.Controller.Session == null)
        {
            Console.Error.WriteLine($"Unable to open {repository}: {error.Summary}");
            return null;
        }
        return window;
    }

    private static void WaitForView(MainWindow window, WorkspaceView view)
    {
        var pane = view == WorkspaceView.History ? window.HistoryComparison : window.ChangesComparison;
        var workflow = view == WorkspaceView.History ? window.Controller.History.Comparison : window.Controller.Changes.Comparison;
        Pump(() => workflow.Document is { Status: not ComparisonStatus.Loading } || workflow.Request == null && !workflow.IsLoading
            && (view == WorkspaceView.Changes || !window.Controller.History.IsLoadingCommits && !window.Controller.History.IsLoadingFiles), 60_000);
        // Reads that finish after the comparison (the stash list, the remotes) change the sidebar and the status row.
        Pump(() => !window.Shell.Operations.IsBusy, 30_000);
        // Let syntax colors for the visible range land.
        WaitForTokens(pane.Diff.Document);
        Pump(() => false, 120);
    }

    /// <summary>The designed states on top of the Changes view.</summary>
    private static int States(MainWindow window, string directory, string theme, int width, int height)
    {
        var shell = window.Shell;
        var suffix = $"{theme}-{width}x{height}";
        var count = 0;

        // Selector flyouts: open each, wait for its rows.
        var title = window.TitleBar;
        foreach (var (name, flyout, selector) in new (string, Controls.SelectorFlyout?, ISelector)[]
                 {
                     ("repository", title.RepositoryFlyout, shell.Title.Repositories),
                     ("worktree", title.WorktreeFlyout, shell.Title.Worktrees),
                     ("branch", title.BranchFlyout, shell.Title.Branches)
                 })
        {
            flyout!.Show();
            Pump(() => selector.IsOpen && selector.VisibleItems.Count > 0, 15_000);
            Pump(() => false, 150);
            foreach (var scale in StateScales)
                count += Capture(window, directory, $"flyout-{name}-{suffix}", scale);
            flyout.Hide();
            Pump(() => false, 80);
        }

        // Sync menu.
        title.ShowSyncMenu();
        Pump(() => false, 200);
        foreach (var scale in StateScales)
            count += Capture(window, directory, $"sync-menu-{suffix}", scale);
        title.SyncMenu?.Hide();
        Pump(() => false, 80);

        // Status row busy (after the 150 ms delay), with determinate progress and Cancel.
        var operation = shell.Operations.Start("Fetching origin · receiving objects", OperationOptions.Write);
        operation.Report(progress: 0.42);
        Pump(() => shell.Operations.IsProgressVisible, 2_000);
        Pump(() => false, 120);
        foreach (var scale in StateScales)
            count += Capture(window, directory, $"status-busy-{suffix}", scale);
        operation.Complete();

        // Status row error with Details.
        shell.Operations.ReportError(OperationError.FromText(
            "Push was rejected because origin has commits you do not have.\n" +
            "To github.com:example/orchard.git\n ! [rejected]        feature/redirect-table -> feature/redirect-table (fetch first)\n" +
            "error: failed to push some refs to 'github.com:example/orchard.git'\n" +
            "hint: Updates were rejected because the remote contains work that you do not have locally.", "Push"));
        Pump(() => false, 120);
        foreach (var scale in StateScales)
            count += Capture(window, directory, $"status-error-{suffix}", scale);

        // Message dialog with its details expanded (the error's Details button).
        _ = shell.ShowErrorDetailsAsync();
        if (shell.Dialogs.Current is MessageDialog details)
            details.ShowDetails = true;
        Pump(() => false, 150);
        foreach (var scale in StateScales)
            count += Capture(window, directory, $"dialog-details-{suffix}", scale);
        shell.Dialogs.Current?.Cancel();
        shell.Operations.DismissError();

        // Destructive confirmation naming the exact target.
        var checkout = shell.Workspace.Session?.CheckoutPath ?? @"C:\dev\orchard";
        var worktree = Path.Combine(Path.GetDirectoryName(checkout) ?? checkout, "worktrees", "orchard-hotfix");
        _ = shell.Dialogs.ConfirmAsync("Delete worktree orchard-hotfix?",
            "The folder and every file in it are removed. Commits on its branch stay in the repository.",
            worktree, "Delete worktree", destructive: true);
        Pump(() => false, 150);
        foreach (var scale in StateScales)
            count += Capture(window, directory, $"dialog-confirm-{suffix}", scale);
        shell.Dialogs.Current?.Cancel();

        // The form dialog base, filled the way the New worktree dialog will be.
        var branch = shell.Workspace.Session?.BranchName ?? "main";
        _ = shell.Dialogs.ShowAsync(new SampleWorktreeDialog(shell.Workspace.Session?.RepositoryName ?? "orchard", branch,
            Path.Combine(Path.GetDirectoryName(checkout) ?? checkout, "worktrees", $"{shell.Workspace.Session?.RepositoryName ?? "orchard"}-redirect-cleanup")));
        Pump(() => false, 150);
        foreach (var scale in StateScales)
            count += Capture(window, directory, $"dialog-form-{suffix}", scale);
        shell.Dialogs.Current?.Cancel();
        Pump(() => false, 80);
        return count;
    }

    /// <summary>A form dialog built only from the generic fields (what a feature agent writes).</summary>
    private sealed class SampleWorktreeDialog : FormDialog
    {
        public SampleWorktreeDialog(string repository, string branch, string folder) : base("New worktree")
        {
            Subtitle = $"A second checkout of {repository} on its own branch.";
            PrimaryText = "Create worktree";
            Add(new TextField("Branch", "feature/redirect-cleanup", required: true));
            Add(new ChoiceField("Start from", [branch, "main"]));
            Add(new PathField("Folder", PathPickMode.Folder, folder, required: true) { Hint = "The folder is created. It must not exist yet." });
            Add(new CheckField("Lock the worktree after creating it"));
        }
    }

    private static int Capture(MainWindow window, string directory, string name, double scale)
    {
        // The compositor path a live window uses: scale the headless window and capture its frame.
        window.SetRenderScaling(scale);
        Pump(() => false, 60);
        using var bitmap = window.CaptureRenderedFrame() ?? throw new InvalidOperationException("No frame was rendered.");
        var file = Path.Combine(directory, $"{name}@{scale:0.0}x.png");
        bitmap.Save(file);
        Console.WriteLine(file);
        window.SetRenderScaling(1);
        return 1;
    }

    private static void Close(Window window)
    {
        window.SetRenderScaling(1);
        window.Close();
        Pump(() => false, 20);
    }

    /// <summary>
    /// Contact sheet of every icon in Theme/Icons.axaml at 16 px and 32 px with its key, drawn by the shared
    /// <see cref="Controls.Icon"/> control (stroked, 2 grid units, round caps), at scale 1.0 and 2.0.
    /// </summary>
    private static int WriteIconSheet(string directory, string theme)
    {
        var icons = (ResourceDictionary)AvaloniaXamlLoader.Load(new Uri("avares://SimpleGit.Desktop/Theme/Icons.axaml"));
        var names = icons.Keys.OfType<string>().Where(key => icons[key] is Geometry).OrderBy(key => key, StringComparer.Ordinal).ToArray();
        var panel = new WrapPanel { Margin = new Thickness(16) };
        foreach (var name in names)
        {
            var geometry = (Geometry)icons[name]!;
            var tile = new Border
            {
                Width = 148, Height = 76, Margin = new Thickness(0, 0, 8, 8), CornerRadius = new CornerRadius(6),
                BorderThickness = new Thickness(1), Padding = new Thickness(10, 8),
                [!Border.BorderBrushProperty] = new DynamicResourceExtension("SgLine"),
                [!Border.BackgroundProperty] = new DynamicResourceExtension("SgSurfaceBg"),
                Child = new StackPanel
                {
                    Spacing = 6,
                    Children =
                    {
                        new StackPanel
                        {
                            Orientation = Orientation.Horizontal, Spacing = 14,
                            Children =
                            {
                                new Controls.Icon { Data = geometry, Size = 16, VerticalAlignment = VerticalAlignment.Center },
                                new Controls.Icon { Data = geometry, Size = 32, VerticalAlignment = VerticalAlignment.Center }
                            }
                        },
                        new TextBlock { Text = name.StartsWith("Icon", StringComparison.Ordinal) ? name[4..] : name, FontSize = 11 }
                    }
                }
            };
            panel.Children.Add(tile);
        }
        var window = new Window
        {
            Width = 1300, Height = 16 + (names.Length + 7) / 8 * 84 + 24, Content = panel,
            [!Window.BackgroundProperty] = new DynamicResourceExtension("SgPanelBg"),
            [!TextElement.ForegroundProperty] = new DynamicResourceExtension("SgText"),
            [!TextElement.FontFamilyProperty] = new DynamicResourceExtension("SgUiFont")
        };
        window.Show();
        var count = 0;
        foreach (var scale in new[] { 1.0, 2.0 })
        {
            window.SetRenderScaling(scale);
            Pump(() => false, 80);
            using var bitmap = window.CaptureRenderedFrame() ?? throw new InvalidOperationException("No frame was rendered.");
            var file = Path.Combine(directory, $"icons-{theme}@{scale:0.0}x.png");
            bitmap.Save(file);
            Console.WriteLine($"{file} ({names.Length} icons)");
            count++;
        }
        window.Close();
        return count;
    }

    private static void WaitForTokens(ComparisonDocument? document)
    {
        if (document == null)
            return;
        var stable = 0;
        var version = document.Tokens.Version;
        Pump(() =>
        {
            if (document.Tokens.Supported == false)
                return true;
            var now = document.Tokens.Version;
            stable = now == version && now > 0 ? stable + 1 : 0;
            version = now;
            return stable > 20;
        }, 30_000); // the first grammar load can take several seconds on a busy machine; a shot without colors is wrong
    }

    private static void Pump(Func<bool> done, int timeoutMs)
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
