using Avalonia;
using Avalonia.Controls;
using Avalonia.Headless;
using Avalonia.Input;
using Avalonia.Styling;
using SimpleGit.Core;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Dialogs;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Workflow;
using static SimpleGit.Desktop.Shots.CherryPickShots;
using static SimpleGit.Desktop.Shots.HistoryShots;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// Cherry-pick checks in the real window, headless, on a disposable <see cref="CherryPickFixture"/>: History of another
/// branch and its marks, the menu and Ctrl+Shift+C, the dialog, a conflict with the banner and the conflict tools,
/// Continue and its notice's Show button, and the banner after a restart with Abort. Part of <c>--selfcheck --area history</c>; alone with
/// <c>--selfcheck --area cherrypick</c>. Owner: cherry-pick feature.
/// </summary>
internal static class CherryPickCheck
{
    private static int _failures;

    public static int Run()
    {
        _failures = 0;
        Application.Current!.RequestedThemeVariant = ThemeVariant.Light;
        var git = GitRepository.FindGit() ?? throw new InvalidOperationException("Git is required.");
        var settings = Path.Combine(Path.GetTempPath(), $"simplegit-cherrypick-check-{Environment.ProcessId}");
        try
        {
            using var fixture = CherryPickFixture.Create(git);
            MainFlow(fixture, settings);
            AfterRestart(fixture, settings);
        }
        finally
        {
            try { Directory.Delete(settings, recursive: true); }
            catch (IOException) { }
        }
        Console.WriteLine(_failures == 0 ? "All cherry-pick checks passed." : $"{_failures} cherry-pick check(s) failed.");
        return _failures == 0 ? 0 : 1;
    }

    private static void MainFlow(CherryPickFixture fixture, string settingsDirectory)
    {
        var window = Open(settingsDirectory, ThemePreference.Light, 1270, 810, fixture.Root);
        var shell = window.Shell;
        var history = window.Controller.History;
        var view = window.Sidebar.History;
        try
        {
            window.SelectView(WorkspaceView.History);
            WaitHistory(window);
            Pump(() => history.Branches.Count > 0, 10_000);
            Check("the branch selector starts on the checked-out branch", history.ShownBranch is { Name: "feature/heat-wave", IsCurrent: true } &&
                history.Branches.Select(branch => branch.Name).SequenceEqual(["feature/heat-wave", "main"]),
                string.Join(", ", history.Branches.Select(branch => branch.Name)));
            Check("this checkout's history has no marks and no legend", !view.MarksLegend.IsEffectivelyVisible &&
                history.Commits.All(row => !row.IsMissing && !row.IsPresent));

            var ownMenu = (MenuFlyout)view.CommitList.ContextFlyout!;
            ownMenu.ShowAt(view.CommitList.ContainerFromItem(history.Commits[0]) ?? view.CommitList);
            Pump(() => false, 100);
            var visible = ownMenu.Items.OfType<Control>().Where(item => item.IsVisible).ToArray();
            Check("this checkout's own history has no cherry-pick in its menu", (visible.FirstOrDefault() as MenuItem)?.Header?.ToString()?
                .Replace("_", "", StringComparison.Ordinal) == "Copy commit ID" && visible[^1] is MenuItem, string.Join(" | ", visible.Select(item => (item as MenuItem)?.Header ?? "—")));
            ownMenu.Hide();
            Pump(() => false, 60);

            ShowMain(window);
            var lacking = history.Commits.Where(row => row.IsMissing).Select(row => row.Subject).ToArray();
            Check("History of main marks what feature/heat-wave lacks", lacking.SequenceEqual(["Release 1.4.1",
                    "Retry sensor reads after a timeout", "Log the sensor that timed out", "Merge branch 'zones'", "Release 1.4.0",
                    "Log each zone's run time"]), string.Join(" | ", lacking));
            Check("the earlier copy of the schedule bump counts as present",
                history.Commits.Single(row => row.Subject == "Bump the schedule format to v2").IsPresent);
            Check("the legend and the note say what the marks mean", view.MarksLegend.IsEffectivelyVisible &&
                history.MarksNote == "marks commits that feature/heat-wave does not have" &&
                view.FindControl<TextBlock>("OtherBranchNote")!.Text == "not checked out here");

            SelectSubjects(window, "Retry sensor reads after a timeout", "Log the sensor that timed out");
            var list = view.CommitList;
            var menu = (MenuFlyout)list.ContextFlyout!;
            menu.ShowAt(list.ContainerFromItem(history.SelectedCommit!) ?? list);
            Pump(() => false, 100);
            var first = menu.Items.OfType<MenuItem>().First();
            Check("the menu offers the cherry-pick first, counted and with the target",
                first.Header as string == "_Cherry-pick 2 commits to feature/heat-wave…" && first.IsEffectivelyEnabled, first.Header?.ToString());
            var shown = menu.Items.OfType<Control>().Where(item => item.IsVisible).ToArray();
            Check("the menu leaves out undo and squash on another branch", shown[^1] is MenuItem && !shown.OfType<MenuItem>().Any(item =>
                item.Header?.ToString()?.Contains("quash", StringComparison.Ordinal) == true),
                string.Join(" | ", shown.Select(item => (item as MenuItem)?.Header ?? "—")));
            menu.Hide();
            Pump(() => false, 60);
            Check("the selection bar offers the cherry-pick instead of a squash",
                view.FindControl<Button>("CherryPickButton")!.IsEffectivelyVisible && !view.FindControl<Button>("SquashButton")!.IsEffectivelyVisible);

            Press(window, Key.C, RawInputModifiers.Control | RawInputModifiers.Shift);
            Pump(() => shell.Dialogs.Current is CherryPickDialog, 10_000);
            var dialog = shell.Dialogs.Current as CherryPickDialog;
            Check("Ctrl+Shift+C opens the dialog in the window", dialog != null && window.DialogLayer.IsVisible);
            if (dialog == null)
                return;
            Check("the dialog applies the oldest first and records the source",
                dialog.Commits.Select(commit => commit.Subject).SequenceEqual(["Log the sensor that timed out", "Retry sensor reads after a timeout"]) &&
                dialog.RecordOrigin && !dialog.OptionsExpanded && dialog.CommandLine.StartsWith("git cherry-pick -x ", StringComparison.Ordinal));
            dialog.Accept();
            var banner = shell.CherryPick;
            Pump(() => banner.IsVisible && banner.Conflicts.Count == 1 && !shell.Operations.IsBusy, 30_000);
            Check("a conflict stops the run with the amber banner", window.CherryPickBanner.IsEffectivelyVisible &&
                banner.Headline == "Cherry-picking 2 of 2 stopped: 1 file has conflicts", banner.Headline);
            Check("Changes shows the conflict", window.Controller.View == WorkspaceView.Changes);
            SelectConflict(window);
            var tools = window.Sidebar.FindControl<Border>("ConflictTools")!;
            var ours = window.Sidebar.FindControl<Button>("UseOursButton")!;
            var theirs = window.Sidebar.FindControl<Button>("UseTheirsButton")!;
            var retry = fixture.Commits["retry"][..8];
            Check("the conflict tools name the two sides", tools.IsEffectivelyVisible &&
                (ours.Content as TextBlock)?.Text == "Use feature/heat-wave's version" && (theirs.Content as TextBlock)?.Text == $"Use {retry}'s version");
            Check("the note says what Continue commits", window.Sidebar.FindControl<Border>("CherryPickNote")!.IsEffectivelyVisible);
            var continueButton = window.CherryPickBanner.FindControl<Button>("ContinueButton")!;
            Check("Continue waits for the conflict to be resolved", !continueButton.IsEffectivelyEnabled &&
                shell.Commands[CherryPickCommands.Continue].Tooltip == "Resolve and stage SensorClient.cs first",
                $"enabled {continueButton.IsEffectivelyEnabled}, command {shell.Commands[CherryPickCommands.Continue].IsEnabled}, " +
                $"tooltip {shell.Commands[CherryPickCommands.Continue].Tooltip}");

            theirs.Command!.Execute(null);
            Pump(() => banner.CanContinue && !shell.Operations.IsBusy, 30_000);
            Pump(() => false, 60);
            Check("taking the picked side resolves it and enables Continue", continueButton.IsEffectivelyEnabled && !tools.IsEffectivelyVisible);
            continueButton.Command!.Execute(null);
            Pump(() => !banner.IsVisible && !shell.Operations.IsBusy, 30_000);
            Check("Continue finishes and says so", !window.CherryPickBanner.IsEffectivelyVisible &&
                shell.Operations.Notice == "Cherry-picked 2 commits to feature/heat-wave", shell.Operations.Notice);
            Check("the copy ends with where it came from", fixture.Git("log", "-1", "--format=%B").TrimEnd()
                .EndsWith($"(cherry picked from commit {fixture.Commits["retry"]})", StringComparison.Ordinal));

            // The notice's quiet Show button: this branch's History with the new commits selected.
            Pump(() => SpeedUpCheck.NoticeButtons(window).Count == 1, 5_000);
            var show = SpeedUpCheck.NoticeButtons(window).FirstOrDefault();
            Check("the notice offers Show, named, with its tooltip", show != null &&
                Avalonia.Automation.AutomationProperties.GetName(show) == "Show" &&
                ToolTip.GetTip(show) as string == "Select the 2 new commits in History", show == null ? "no button" : ToolTip.GetTip(show) as string);
            show?.Command?.Execute(show.CommandParameter);
            var shownHistory = window.Controller.History;
            Pump(() => !shownHistory.IsOtherBranch && !shownHistory.IsLoadingCommits && shownHistory.SelectionCount == 2, 30_000);
            var created = fixture.Git("rev-list", "-2", "HEAD").Split('\n', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries);
            Check("Show opens this branch's History with the two new commits selected", window.Controller.View == WorkspaceView.History &&
                !shownHistory.IsOtherBranch && shownHistory.SelectedInListOrder.Select(row => row.Commit.Id).Order().SequenceEqual(created.Order()) &&
                shell.Operations.Notice == null, $"{shownHistory.SelectionCount} selected, other branch {shownHistory.IsOtherBranch}");
        }
        finally
        {
            Close(window);
        }
    }

    private static void AfterRestart(CherryPickFixture fixture, string settingsDirectory)
    {
        fixture.Reset();
        fixture.StopOnConflict();
        var window = Open(settingsDirectory, ThemePreference.Light, 1040, 608, fixture.Root);
        var shell = window.Shell;
        var banner = shell.CherryPick;
        try
        {
            Pump(() => banner.IsVisible, 10_000);
            Pump(() => false, 60);
            Check("a cherry-pick stopped before the app started shows its banner", window.CherryPickBanner.IsEffectivelyVisible &&
                banner.Headline == "Cherry-picking 2 of 2 stopped: 1 file has conflicts" && banner.Steps.Count == 2, banner.Headline);
            Check("the status row leaves the cherry-pick to the banner", shell.Status.IdleText == window.Controller.Session!.CheckoutPath,
                shell.Status.IdleText);
            window.CherryPickBanner.FindControl<Button>("AbortButton")!.Command!.Execute(null);
            Pump(() => shell.Dialogs.Current is ConfirmationDialog, 5_000);
            var confirm = shell.Dialogs.Current as ConfirmationDialog;
            Check("Abort asks first, and Cancel is the default", confirm is { IsDestructive: true, Default: DialogDefault.Cancel } &&
                confirm.Message.StartsWith("This returns feature/heat-wave to where it was", StringComparison.Ordinal));
            confirm?.Accept();
            Pump(() => !banner.IsVisible && !shell.Operations.IsBusy, 30_000);
            Check("Abort returns the branch to where it was", !window.CherryPickBanner.IsEffectivelyVisible &&
                fixture.Head() == fixture.FeatureTip && fixture.Git("status", "--porcelain").Length == 0);
        }
        finally
        {
            Close(window);
        }
    }

    private static void Press(Window window, Key key, RawInputModifiers modifiers)
    {
        window.KeyPress(key, modifiers, PhysicalKey.None, null);
        window.KeyRelease(key, modifiers, PhysicalKey.None, null);
        Pump(() => false, 60);
    }

    private static void Check(string name, bool passed, string? detail = null)
    {
        Console.WriteLine($"{(passed ? "PASS" : "FAIL")}  {name}{(passed || detail == null ? "" : $"  ({detail})")}");
        if (!passed)
            _failures++;
    }
}
