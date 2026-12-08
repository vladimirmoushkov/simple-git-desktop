using System.Diagnostics;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Headless;
using Avalonia.Styling;
using SimpleGit.Core;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Workflow;
using static SimpleGit.Desktop.Shots.HistoryShots;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// Cherry-pick renders (<c>--shots &lt;dir&gt; --area cherrypick</c>) on a disposable <see cref="CherryPickFixture"/>: History of
/// another branch with its marks, the branch list, the context menu, the dialog (collapsed, expanded, with -x off, with
/// a merge commit's parents, with uncommitted changes), the conflict banner with the conflict tools, an empty commit,
/// and the success notice. Light and dark, 1040×608 and 1270×810, at 1.0 and 1.5. The checks are in
/// <see cref="CherryPickCheck"/>. Owner: cherry-pick feature.
/// </summary>
internal static class CherryPickShots
{
    private static readonly (int Width, int Height)[] Sizes = [(1040, 608), (1270, 810)];
    private static readonly double[] Scales = [1.0, 1.5];

    /// <summary><c>--shots &lt;dir&gt; --area cherrypick</c> renders; <c>--selfcheck --area cherrypick</c> runs only the cherry-pick checks.</summary>
    public static int Run(string? shots)
    {
        AppBuilder.Configure<App>()
            .UseSkia()
            .UseHarfBuzz()
            .UseHeadless(new AvaloniaHeadlessPlatformOptions { UseHeadlessDrawing = false })
            .WithInterFont()
            .SetupWithoutStarting();
        return shots != null ? Render(shots) : CherryPickCheck.Run();
    }

    private static int Render(string directory)
    {
        Directory.CreateDirectory(directory);
        var clock = Stopwatch.StartNew();
        var git = GitRepository.FindGit() ?? throw new InvalidOperationException("Git is required.");
        var settingsDirectory = Path.Combine(Path.GetTempPath(), $"simplegit-cherrypick-shots-{Environment.ProcessId}");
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
                    using var fixture = CherryPickFixture.Create(git);
                    var window = Open(settingsDirectory, preference, width, height, fixture.Root);
                    written += States(window, fixture, directory, $"{theme}-{width}x{height}");
                    Close(window);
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

    private static int States(MainWindow window, CherryPickFixture fixture, string directory, string suffix)
    {
        var count = 0;
        var shell = window.Shell;
        var history = window.Controller.History;
        int Shot(string name)
        {
            var written = 0;
            foreach (var scale in Scales)
                written += Capture(window, directory, $"{name}-{suffix}", scale);
            return written;
        }

        // History of main: ● on what feature/heat-wave lacks, the earlier copy muted, two commits selected.
        ShowMain(window);
        SelectSubjects(window, "Retry sensor reads after a timeout", "Log the sensor that timed out");
        count += Shot("cherrypick-history");

        var picker = window.Sidebar.History.FindControl<ComboBox>("BranchPicker")!;
        picker.IsDropDownOpen = true;
        Pump(() => false, 150);
        count += Shot("cherrypick-branches");
        picker.IsDropDownOpen = false;
        Pump(() => false, 60);

        var list = window.Sidebar.History.CommitList;
        var retry = history.Commits.First(row => row.Commit.Id == fixture.Commits["retry"]);
        list.ContextFlyout!.ShowAt(list.ContainerFromItem(retry) ?? list);
        Pump(() => false, 150);
        count += Shot("cherrypick-menu");
        list.ContextFlyout.Hide();
        Pump(() => false, 60);

        // The dialog: collapsed, expanded, -x off (expanded, then collapsed).
        var dialog = OpenDialog(window);
        count += Shot("cherrypick-dialog");
        dialog.OptionsExpanded = true;
        Pump(() => false, 100);
        count += Shot("cherrypick-dialog-options");
        dialog.RecordOrigin = false;
        Pump(() => false, 100);
        count += Shot("cherrypick-dialog-no-x");
        dialog.OptionsExpanded = false;
        Pump(() => false, 100);
        count += Shot("cherrypick-dialog-no-x-collapsed");
        dialog.Cancel();
        Pump(() => false, 80);

        // A merge commit: its parents named, the first chosen.
        SelectSubjects(window, "Merge branch 'zones'");
        dialog = OpenDialog(window);
        Pump(() => dialog.ParentChoices.Count == 2 && dialog.ParentChoices[0].Label.Contains("Release", StringComparison.Ordinal), 10_000);
        dialog.OptionsExpanded = true;
        Pump(() => false, 120);
        count += Shot("cherrypick-dialog-merge");
        dialog.Cancel();
        Pump(() => false, 80);

        // Uncommitted changes: the stash is offered.
        File.AppendAllText(Path.Combine(fixture.Root, "README.md"), "Work in progress.\n");
        Refresh(window);
        ShowMain(window);
        SelectSubjects(window, "Log the sensor that timed out");
        dialog = OpenDialog(window);
        count += Shot("cherrypick-dialog-changes");
        dialog.Cancel();
        Pump(() => false, 80);
        fixture.Reset();
        Refresh(window);

        // Stopped on a conflict: the banner, Changes with the conflict selected, its tools and the message note.
        ShowMain(window);
        SelectSubjects(window, "Retry sensor reads after a timeout", "Log the sensor that timed out");
        dialog = OpenDialog(window);
        dialog.Accept();
        var banner = shell.CherryPick;
        Pump(() => banner.IsVisible && banner.Conflicts.Count == 1 && !shell.Operations.IsBusy, 30_000);
        SelectConflict(window);
        count += Shot("cherrypick-banner-conflict");

        // Stopped on an empty commit (started in a terminal): Skip is the default.
        fixture.Reset();
        fixture.TryGit("cherry-pick", fixture.Commits["schedule"]);
        Refresh(window);
        Pump(() => banner.IsVisible && banner.IsEmpty, 10_000);
        Pump(() => false, 120);
        count += Shot("cherrypick-banner-empty");

        // Done: the notice in the status row.
        fixture.Reset();
        Refresh(window);
        Pump(() => !banner.IsVisible, 10_000);
        ShowMain(window);
        SelectSubjects(window, "Log the sensor that timed out");
        dialog = OpenDialog(window);
        dialog.Accept();
        Pump(() => shell.Operations.Notice?.StartsWith("Cherry-picked", StringComparison.Ordinal) == true && !shell.Operations.IsBusy, 30_000);
        Pump(() => false, 150);
        count += Shot("cherrypick-notice");
        return count;
    }

    // ------------------------------------------------------------------ helpers (shared with CherryPickCheck)

    internal static void ShowMain(MainWindow window)
    {
        var history = window.Controller.History;
        window.SelectView(WorkspaceView.History);
        WaitHistory(window);
        Pump(() => history.Branches.Any(branch => branch.Name == "main"), 10_000);
        if (history.ShownBranch?.Name != "main")
            history.ShownBranch = history.Branches.First(branch => branch.Name == "main");
        Pump(() => !history.IsLoadingCommits && history.IsOtherBranch && history.Commits.Count > 0 &&
                   history.Commits.All(row => row.IsMissing || row.IsPresent), 30_000);
        WaitComparison(window);
    }

    /// <summary>Selects rows by subject, in the order given (the last one is shown).</summary>
    internal static void SelectSubjects(MainWindow window, params string[] subjects)
    {
        var history = window.Controller.History;
        var rows = subjects.Select(subject => history.Commits.First(row => row.Subject == subject)).ToArray();
        history.SetSelection(rows, rows[^1]);
        Pump(() => !history.IsLoadingFiles, 10_000);
        WaitComparison(window);
    }

    internal static CherryPickDialog OpenDialog(MainWindow window)
    {
        var shell = window.Shell;
        _ = shell.Commands[CherryPickCommands.Start].ExecuteAsync();
        Pump(() => shell.Dialogs.Current is CherryPickDialog, 10_000);
        Pump(() => false, 150);
        return shell.Dialogs.Current as CherryPickDialog ?? throw new InvalidOperationException(
            $"The cherry-pick dialog did not open: {shell.History.CherryPick.Reason}");
    }

    internal static void SelectConflict(MainWindow window)
    {
        var changes = window.Controller.Changes;
        Pump(() => changes.Unstaged.Any(file => file.IsConflict), 10_000);
        changes.Select(changes.Unstaged.First(file => file.IsConflict));
        var comparison = changes.Comparison;
        Pump(() => comparison.Document is { Status: not Workspace.Comparison.ComparisonStatus.Loading }, 30_000);
        Pump(() => false, 150);
    }

    internal static void Refresh(MainWindow window)
    {
        var generation = window.Controller.Generation;
        window.Controller.Refresh();
        Pump(() => window.Controller.Generation > generation && !window.Shell.Operations.IsBusy, 30_000);
        Pump(() => false, 100);
    }
}
