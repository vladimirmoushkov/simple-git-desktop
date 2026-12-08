using System.Diagnostics;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Headless;
using Avalonia.Styling;
using SimpleGit.Core;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Comparison;
using SimpleGit.Workspace.Dialogs;
using SimpleGit.Workspace.Header;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Selectors;
using SimpleGit.Workspace.Settings;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// <c>--shots &lt;dir&gt; --area stash</c> (also part of <c>--shots &lt;dir&gt;</c>): renders the stash surfaces on a
/// disposable <see cref="StashFixture"/>, light and dark, at 1270×810 and the minimum 1040×608, scale 1.0 and 1.5: the
/// stash row with "2 from this branch" and on a clean checkout of a branch without stashes, the list and a row's tooltip,
/// a stash with a file's comparison, the stash dialog, the switch dialog and the delete confirmation. Nothing is written
/// by the app.
/// </summary>
internal static class StashShots
{
    private static readonly (int Width, int Height)[] Sizes = [(1270, 810), (1040, 608)];
    private static readonly double[] Scales = [1.0, 1.5];

    public static int Run(string directory)
    {
        Directory.CreateDirectory(directory);
        var clock = Stopwatch.StartNew();
        AppBuilder.Configure<App>()
            .UseSkia()
            .UseHarfBuzz()
            .UseHeadless(new AvaloniaHeadlessPlatformOptions { UseHeadlessDrawing = false })
            .WithInterFont()
            .SetupWithoutStarting();
        var written = Render(directory);
        Console.WriteLine($"{written} stash screenshots in {clock.Elapsed.TotalSeconds:0.0} s");
        return written > 0 ? 0 : 1;
    }

    /// <summary>Renders every stash state (the headless platform must be set up).</summary>
    public static int Render(string directory)
    {
        using var fixture = StashFixture.Create(processConfig: true);
        // Beside the fixture, not in it: drafts are written when a window closes, after the fixture may be gone.
        var settingsDirectory = fixture.Root + "-settings";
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
                    var suffix = $"{theme}-{width}x{height}";
                    var window = Open(settingsDirectory, preference, comparisons, width, height, fixture.Main);
                    if (window == null)
                        return written;
                    written += States(window, directory, suffix);
                    window.Close();
                    Pump(() => false, 30);

                    // A clean checkout of a branch without stashes: the row stays under "No changes", without the caption.
                    var review = Open(settingsDirectory, preference, comparisons, width, height, fixture.Review);
                    if (review == null)
                        return written;
                    review.SelectView(WorkspaceView.Changes);
                    Pump(() => review.Controller.View == WorkspaceView.Changes && review.Sidebar.StashRow.IsEffectivelyVisible, 10_000);
                    Pump(() => false, 150);
                    written += Capture(review, directory, $"stash-row-other-branch-{suffix}");
                    review.Close();
                    Pump(() => false, 30);
                }
            }
        }
        finally
        {
            // The closed windows' Git helpers and draft writes finish before the folders are deleted.
            Pump(() => false, 1_000);
            HeaderFixture.DeleteDirectory(settingsDirectory);
        }
        return written;
    }

    private static MainWindow? Open(string settingsDirectory, ThemePreference theme, ComparisonService comparisons, int width, int height,
        string checkout)
    {
        var settings = new SettingsStore(new SettingsLocation(Path.Combine(settingsDirectory, $"{Guid.NewGuid():N}.json")));
        settings.Load();
        settings.Update(s =>
        {
            s.Theme = theme;
            s.DefaultAuthorName = "Alex Morgan";
            s.DefaultAuthorEmail = "alex@example.com";
        });
        var window = new MainWindow(settings, Task.CompletedTask, comparisons, theme) { Width = width, Height = height };
        window.Show();
        window.Shell.Start(checkout);
        Pump(() => window.Controller.Session != null && window.Shell.Stashes.HasStashes && !window.Shell.Operations.IsBusy ||
                   window.Shell.Operations.Error != null, 30_000);
        if (window.Controller.Session == null || !window.Shell.Stashes.HasStashes)
        {
            Console.Error.WriteLine($"Unable to open {checkout} with its stashes: {window.Shell.Operations.Error?.Summary}");
            window.Close();
            return null;
        }
        Pump(() => (window.Controller.Changes.Comparison.Document is { Status: not ComparisonStatus.Loading } ||
                    window.Controller.View == WorkspaceView.History) && window.Shell.Composer.HasIdentity, 20_000);
        Pump(() => false, 200);
        return window;
    }

    private static int States(MainWindow window, string directory, string suffix)
    {
        var shell = window.Shell;
        var stashes = shell.Stashes;
        var count = 0;

        // The row under the Changes lists: "Stashes 3 · 2 from this branch".
        count += Capture(window, directory, $"stash-row-this-branch-{suffix}");

        // The list.
        stashes.OpenList();
        Pump(() => window.Sidebar.Stashes.StashList.ItemCount == stashes.Count, 5_000);
        Pump(() => false, 150);
        count += Capture(window, directory, $"stash-list-{suffix}");

        // The newest row's tooltip: the message, the absolute local date, "On feature/login · stash@{0}". The headless
        // pointer never moved (it is at 0,0), so the tip is placed under the row instead of at the pointer, and no
        // pointer move leaves a hover state in the later renders.
        if (window.Sidebar.Stashes.StashList.ContainerFromIndex(0) is { } newest)
        {
            ToolTip.SetPlacement(newest, PlacementMode.BottomEdgeAlignedLeft);
            ToolTip.SetIsOpen(newest, true);
            Pump(() => false, 150);
            count += Capture(window, directory, $"stash-list-tooltip-{suffix}");
            ToolTip.SetIsOpen(newest, false);
            newest.ClearValue(ToolTip.PlacementProperty);
            Pump(() => false, 80);
        }

        // One stash with its first file's comparison (a tracked change and an untracked file).
        stashes.OpenStash(stashes.Items[0]);
        Pump(() => stashes.Files.Count > 0 && stashes.Comparison.Document is { Status: not ComparisonStatus.Loading }, 20_000);
        Pump(() => false, 300);
        count += Capture(window, directory, $"stash-detail-{suffix}");

        // The delete confirmation.
        _ = shell.Commands[StashCommands.Delete].ExecuteAsync();
        Pump(() => shell.Dialogs.Current is ConfirmationDialog, 2_000);
        Pump(() => false, 150);
        count += Capture(window, directory, $"stash-delete-confirm-{suffix}");
        shell.Dialogs.Current?.Cancel();
        Pump(() => false, 80);

        // The stash dialog (from the list header's button).
        stashes.Back();
        Pump(() => false, 80);
        _ = shell.Commands[StashCommands.Stash].ExecuteAsync();
        Pump(() => shell.Dialogs.Current is StashDialog, 2_000);
        Pump(() => false, 150);
        count += Capture(window, directory, $"stash-dialog-{suffix}");
        shell.Dialogs.Current?.Cancel();
        Pump(() => false, 80);
        stashes.Back();
        Pump(() => false, 80);

        // Switching to another branch with uncommitted changes.
        var target = new BranchItem(new BranchReference("feature/login", null), false, null);
        _ = shell.Commands[RepositoryCommands.SwitchBranch].ExecuteAsync(target);
        Pump(() => shell.Dialogs.Current is SwitchWithChangesDialog, 2_000);
        Pump(() => false, 150);
        count += Capture(window, directory, $"stash-switch-dialog-{suffix}");
        shell.Dialogs.Current?.Cancel();
        Pump(() => false, 80);
        return count;
    }

    internal static int Capture(MainWindow window, string directory, string name)
    {
        var count = 0;
        foreach (var scale in Scales)
        {
            window.SetRenderScaling(scale);
            Pump(() => false, 60);
            using var bitmap = window.CaptureRenderedFrame() ?? throw new InvalidOperationException("No frame was rendered.");
            var file = Path.Combine(directory, $"{name}@{scale:0.0}x.png");
            bitmap.Save(file);
            Console.WriteLine(file);
            count++;
        }
        window.SetRenderScaling(1);
        return count;
    }

    private static void Pump(Func<bool> done, int timeoutMs) => ChangesShots.Pump(done, timeoutMs);
}
