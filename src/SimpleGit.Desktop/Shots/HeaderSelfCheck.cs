using System.Diagnostics;
using Avalonia;
using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Controls.Primitives;
using Avalonia.Headless;
using Avalonia.Input;
using Avalonia.Styling;
using Avalonia.Threading;
using Avalonia.VisualTree;
using SimpleGit.Desktop.Controls;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Dialogs;
using SimpleGit.Workspace.Header;
using SimpleGit.Workspace.Operations;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Selectors;
using SimpleGit.Workspace.Settings;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// <c>--selfcheck --area header</c>: drives the real window headlessly with key input on a disposable fixture
/// (<see cref="HeaderFixture"/>) and checks the title bar's interaction contract: flyout shortcuts and rows (Missing
/// rows cannot be chosen, row actions follow R32's rules and have names and tooltips), branch routing to the worktree
/// that has it checked out, the sync verb per checkout without a provisional verb when switching worktrees, the sync
/// menu from the keyboard, writes disabling the chips and actions, and lock/unlock through the dialog with real Git.
/// Exit code 0 when every check passes.
/// </summary>
internal static class HeaderSelfCheck
{
    private static int _failures;

    public static int Run()
    {
        AppBuilder.Configure<App>()
            .UseSkia()
            .UseHarfBuzz()
            .UseHeadless(new AvaloniaHeadlessPlatformOptions { UseHeadlessDrawing = false })
            .WithInterFont()
            .SetupWithoutStarting();
        Application.Current!.RequestedThemeVariant = ThemeVariant.Light;
        using var fixture = HeaderFixture.Create();
        var window = new MainWindow(fixture.Settings(ThemePreference.Light), Task.CompletedTask, null, ThemePreference.Light)
            { Width = 1270, Height = 810 };
        window.Show();
        window.Shell.Start(fixture.Main);
        Wait(window, fixture.Main);
        var shell = window.Shell;
        var title = shell.Title;
        Check("workspace opens on the fixture", window.Controller.Session != null);
        if (window.Controller.Session == null)
            return 1;
        StartupFocus(fixture, window);

        // The tabs name themselves and their shortcut once a repository is open (QA D8).
        Check("the tabs' tooltips name the tab and its shortcut", ToolTip.GetTip(window.ChangesTab) as string == $"Show changes ({SelfCheckKeys.Text("Primary+1")})" &&
            ToolTip.GetTip(window.HistoryTab) as string == $"Show history ({SelfCheckKeys.Text("Primary+2")})" && window.ChangesTab.IsEnabled && window.HistoryTab.IsEnabled);

        // Fetch runs one fetch from the branch's remote and says which (QA D13).
        Check("Fetch names the remote it contacts", shell.Commands[RepositoryCommands.Fetch].Description == "Fetch from origin" &&
            shell.Commands[RepositoryCommands.Fetch].Tooltip.StartsWith("Fetch from origin (", StringComparison.Ordinal));

        // Sync verb for main (1 ahead): Push ↑1.
        Check("main shows Push ↑1", title.Sync.Verb == SyncVerb.Push && title.Sync.Counts == "↑1");
        Check("Rewrite is disabled with a reason on main", !shell.Commands[RepositoryCommands.RewriteRemote].IsEnabled &&
            shell.Commands[RepositoryCommands.RewriteRemote].Tooltip.Contains("push instead", StringComparison.Ordinal));

        // Repository flyout: Ctrl+Shift+R, rows, Missing entry disabled, Escape returns focus.
        Press(window, Key.R, SelfCheckKeys.Primary | RawInputModifiers.Shift);
        Pump(() => title.Repositories.IsOpen && title.Repositories.Items.Any(item => item.IsMissing), 10_000);
        Check("Ctrl+Shift+R opens the repository flyout", window.TitleBar.RepositoryFlyout!.IsOpen);
        var legacy = title.Repositories.Items.FirstOrDefault(item => item.Title == "legacy-site");
        Check("a registry entry whose folders are gone is Missing and cannot be chosen", legacy is { IsMissing: true, IsEnabled: false });
        Check("the alias is the row title", title.Repositories.Items.Any(item => item.Title == "atlas (docs site)"));
        Check("Missing rows offer only Remove", legacy != null && legacy.Actions.Select(action => action.Command.Id).SequenceEqual([RepositoryCommands.RemoveRepository]));
        Press(window, Key.Escape);
        Check("Escape closes the repository flyout and focus returns", !window.TitleBar.RepositoryFlyout.IsOpen &&
            Focused(window) is Button { Name: "RepositoryChip" });

        // Worktree flyout rows and their actions (R32 rules per row).
        Press(window, Key.T, SelfCheckKeys.Primary | RawInputModifiers.Shift);
        Pump(() => title.Worktrees.IsOpen && title.Worktrees.Items.Count >= 5, 10_000);
        var rows = title.Worktrees.Items;
        WorktreeItem Row(string path) => rows.First(item => PathKeys.Same(item.Tree.Path, path));
        Check("five worktree rows with Main, Locked and Missing tags", rows.Count == 5 && Row(fixture.Main).Tags.Contains("Main") &&
            Row(fixture.Hotfix).Tags.Contains("Locked") && Row(fixture.Old).Tags.Contains("Missing"));
        Check("a missing worktree cannot be chosen and has no actions", !Row(fixture.Old).IsEnabled && !Row(fixture.Old).HasActions);
        Check("the main checkout has no actions", !Row(fixture.Main).HasActions);
        Check("a locked worktree offers only Unlock", Row(fixture.Hotfix).Actions.Select(action => action.Command.Id)
            .SequenceEqual([RepositoryCommands.UnlockWorktree]));
        Check("an unlocked linked worktree offers Lock, Move and Delete", Row(fixture.Redirects).Actions.Select(action => action.Command.Id)
            .SequenceEqual([RepositoryCommands.LockWorktree, RepositoryCommands.MoveWorktree, RepositoryCommands.DeleteWorktree]));
        Check("the detached worktree shows its commit", Row(fixture.Review).Detail?.EndsWith("(detached)", StringComparison.Ordinal) == true);
        Pump(() => false, 200);

        var popupButtons = PopupButtons(window);
        Check("row action buttons have accessible names and tooltips", popupButtons.Count > 0 && popupButtons.All(button =>
            !string.IsNullOrEmpty(Avalonia.Automation.AutomationProperties.GetName(button)) && ToolTip.GetTip(button) != null));
        var flyoutRows = AccessibilityProbe.RowNames(window.TitleBar.WorktreeFlyout!.Panel, Pump);
        Check("worktree rows are named by their text, not their type (QA D2)", flyoutRows.Count == 5 &&
            flyoutRows.Select(row => row.Name).SequenceEqual(title.Worktrees.VisibleItems.Select(item => item.AccessibleName)));
        Press(window, Key.Escape);

        // Switching worktrees within the repository never shows a provisional verb (inconsistency 11).
        var verbs = new List<SyncVerb>();
        title.Sync.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(title.Sync.Verb))
                verbs.Add(title.Sync.Verb);
        };
        window.Controller.Open(fixture.Redirects);
        Wait(window, fixture.Redirects);
        Check("the diverged worktree shows Resolve ↑1 ↓2", title.Sync.Verb == SyncVerb.Resolve && title.Sync.Counts == "↑1 ↓2");
        FlyoutsOpenOnTheCurrentItem(window);
        Pump(() => false, 100);
        Check("longer names after a worktree switch show in full when the title has room", ChipsShowFullNames(window));
        ChipPanelFollowsNames();
        Check("no Pending or Add remote… while switching worktrees", !verbs.Contains(SyncVerb.Pending) && !verbs.Contains(SyncVerb.Configure));
        Check("Rewrite is offered for a diverged branch within 5 commits (inconsistency 1)",
            shell.Commands[RepositoryCommands.RewriteRemote].IsEnabled);

        // Sync menu from the keyboard: Down on the primary segment, and Ctrl+Shift+Y.
        window.TitleBar.FindControl<Button>("SyncButton")!.Focus(NavigationMethod.Tab);
        Press(window, Key.Down);
        Pump(() => window.TitleBar.SyncMenu!.IsOpen, 2_000);
        Check("Down on the sync button opens the menu", window.TitleBar.SyncMenu!.IsOpen);
        Pump(() => false, 100);
        Check("the first enabled menu item has focus", Focused(window) is MenuItem);
        Press(window, Key.Escape);
        Pump(() => !window.TitleBar.SyncMenu.IsOpen, 2_000);
        Press(window, Key.Y, SelfCheckKeys.Primary | RawInputModifiers.Shift);
        Pump(() => window.TitleBar.SyncMenu.IsOpen, 2_000);
        Check("Ctrl+Shift+Y opens the sync menu", window.TitleBar.SyncMenu.IsOpen);
        Press(window, Key.Escape);
        Pump(() => !window.TitleBar.SyncMenu.IsOpen, 2_000);

        // Branch routing: hotfix/redirects is checked out in orchard-hotfix.
        Press(window, Key.B, SelfCheckKeys.Primary | RawInputModifiers.Shift);
        Pump(() => title.Branches.IsOpen && title.Branches.Items.Count > 3, 10_000);
        var hotfix = title.Branches.Items.FirstOrDefault(item => item.Branch.Name == "hotfix/redirects");
        Check("a branch checked out elsewhere says where", hotfix?.Subtitle == "Checked out in orchard-hotfix" && hotfix.Actions.All(action =>
            action.Command.Id != RepositoryCommands.DeleteBranch));
        var redirects = title.Branches.Items.FirstOrDefault(item => item.IsCurrent);
        Check("the current branch shows its upstream and counts", redirects?.Detail == "origin ↑1 ↓2");
        var branchRows = AccessibilityProbe.RowNames(window.TitleBar.BranchFlyout!.Panel, Pump);
        Check("the current branch row says current once (QA D11)", branchRows.Count > 0 &&
            branchRows.Count(row => row.Name?.Contains("current", StringComparison.OrdinalIgnoreCase) == true) == 1 &&
            branchRows.All(row => System.Text.RegularExpressions.Regex.Matches(row.Name ?? "", "current", System.Text.RegularExpressions.RegexOptions.IgnoreCase).Count <= 1));
        window.KeyTextInput("hotfix/redirects");
        Pump(() => title.Branches.Highlighted?.Key == "hotfix/redirects", 2_000);
        Press(window, Key.Enter);
        Wait(window, fixture.Hotfix);
        Check("choosing it opens that worktree with a notice", PathKeys.Same(window.Controller.Session?.CheckoutPath, fixture.Hotfix) &&
            shell.Operations.Notice?.Contains("already checked out", StringComparison.Ordinal) == true);
        Pump(() => false, 100);
        Check("the chips show the routed worktree's names in full", ChipsShowFullNames(window));

        // Writes disable the chips and the worktree actions (inconsistency 9).
        var write = shell.Operations.Start("Fetching…", OperationOptions.Write);
        Check("a write disables switching and worktree actions", !title.CanSwitch && !title.CanSwitchBranch &&
            !shell.Commands[RepositoryCommands.LockWorktree].CanExecute(Row(fixture.Redirects)) &&
            !shell.Commands[RepositoryCommands.RemoveRepository].CanExecute(legacy));
        write.Complete();

        // Lock with a reason through the dialog (Enter accepts), then unlock: real Git.
        window.Controller.Open(fixture.Main);
        Wait(window, fixture.Main);
        var lockRun = shell.Commands[RepositoryCommands.LockWorktree].ExecuteAsync(Row(fixture.Redirects));
        Pump(() => shell.Dialogs.Current is LockWorktreeDialog, 5_000);
        Pump(() => false, 100);
        Check("the lock dialog focuses its reason field", Focused(window) is TextBox);
        window.KeyTextInput("On a removable drive");
        Press(window, Key.Enter);
        Pump(() => lockRun.IsCompleted && !shell.Operations.IsBusy, 15_000);
        var list = fixture.Git(fixture.Main, "worktree", "list", "--porcelain");
        Check("Git reports the worktree locked with the reason", list.Contains("locked On a removable drive", StringComparison.Ordinal));
        var unlockRun = shell.Commands[RepositoryCommands.UnlockWorktree].ExecuteAsync(new WorktreeItem(
            Row(fixture.Redirects).Tree with { IsLocked = true, LockReason = "On a removable drive" }, false));
        Pump(() => unlockRun.IsCompleted && !shell.Operations.IsBusy, 15_000);
        list = fixture.Git(fixture.Main, "worktree", "list", "--porcelain");
        Check("Unlock removes the lock", !list.Contains("locked On a removable drive", StringComparison.Ordinal));

        // A bare repository opens on History; Changes is disabled and says why, Ctrl+1 does nothing (QA D9).
        window.Controller.Open(fixture.Origin);
        Pump(() => window.Controller.Session is { Location.IsBare: true } && !shell.Operations.IsBusy, 30_000);
        Pump(() => false, 100);
        Check("a bare repository opens on History", window.Controller.Session is { Location.IsBare: true } &&
            window.Controller.View == Workspace.Workflow.WorkspaceView.History && window.Sidebar.History.IsVisible);
        Check("its Changes tab is disabled and says a bare repository has no working files", !window.ChangesTab.IsEnabled &&
            ToolTip.GetTip(window.ChangesTab) as string == Workspace.Shell.ShellViewModel.BareHasNoChanges &&
            window.HistoryTab.IsEnabled);
        Press(window, Key.D1, SelfCheckKeys.Primary);
        Check("Ctrl+1 does nothing there", window.Controller.View == Workspace.Workflow.WorkspaceView.History &&
            window.Sidebar.History.IsVisible && !window.Sidebar.ChangesPane.IsVisible);
        Click(window, window.ChangesTab);
        Check("a click on the Changes tab does nothing there", window.Controller.View == Workspace.Workflow.WorkspaceView.History &&
            window.Sidebar.Tabs.SelectedIndex == 1);
        window.Controller.Open(fixture.Main);
        Wait(window, fixture.Main);
        Check("back in a checkout the Changes tab is enabled again", window.ChangesTab.IsEnabled &&
            ToolTip.GetTip(window.ChangesTab) as string == $"Show changes ({SelfCheckKeys.Text("Primary+1")})");

        LongNamesTrimBeforeRowActions(fixture, window);

        SmallScreen(window);

        Measure(window, fixture);

        DialogsOpenAtOnce(window, fixture);

        // Switching branches with uncommitted changes: stash and switch, bring changes, Git's refusal, the reminder.
        StashSelfCheck.Switching(window, Check);
        // The sync button's commits card, on its own fixture with a bare remote (Shots/SyncCardCheck.cs).
        _failures += SyncCardCheck.Run(window, fixture.Main);

        // Speed up Git: the Clone checkbox, notice buttons in the status row, the one-time offer (Shots/SpeedUpCheck.cs).
        SpeedUpCheck.Header(window, fixture, Check);

        // Close while a write that must finish runs: refused now, closes itself afterwards (inconsistency 20).
        var guard = title.Actions!.CloseGuard;
        var push = shell.Operations.Start("Pushing main…", OperationOptions.UncancellableWrite);
        var closed = false;
        Check("closing waits for a write that must finish", !guard.RequestClose(() => closed = true) && guard.IsClosePending &&
            push.Text.EndsWith(CloseGuard.ClosingSuffix, StringComparison.Ordinal));
        push.Complete();
        Pump(() => closed, 2_000);
        Check("the window closes once it finished", closed);

        // The same through the title-bar Close button, clicked with the pointer (QA D1: the caption button closed at once
        // and the write went on detached).
        var windowClosed = false;
        window.Closed += (_, _) => windowClosed = true;
        var commit = shell.Operations.Start("Committing…", OperationOptions.UncancellableWrite);
        // Where the system draws the frame (Linux by default) the app's own button is hidden, so the close request
        // comes from the window itself, as the frame's button sends it.
        var ownButton = window.TitleBar.CloseButton.IsEffectivelyVisible;
        if (ownButton)
            Click(window, window.TitleBar.CloseButton);
        else
            window.Close();
        Pump(() => windowClosed || guard.IsClosePending, 2_000);
        Check($"{(ownButton ? "the caption Close button" : "a close request from the system frame")} waits for a write that must finish", !windowClosed && window.IsVisible &&
            guard.IsClosePending && commit.Text == "Committing…" + CloseGuard.ClosingSuffix);
        commit.Complete();
        Pump(() => windowClosed, 5_000);
        Check("the window closes by itself once the write finished", windowClosed);

        if (!windowClosed)
            window.Close();
        Pump(() => false, 50);
        Console.WriteLine(_failures == 0 ? "All header checks passed." : $"{_failures} header check(s) failed.");
        return _failures == 0 ? 0 : 1;
    }

    /// <summary>
    /// Timings on the loaded machine (headless, pump granularity about 5 ms): flyout rows after a repository change
    /// (uncached) and on reopening (cached, best of 5), and the sync verb after opening another worktree.
    /// </summary>
    private static void Measure(MainWindow window, HeaderFixture fixture)
    {
        var title = window.Shell.Title;
        foreach (var (name, flyout, selector) in new (string, SelectorFlyout, Workspace.Selectors.ISelector)[]
                 {
                     ("worktrees", window.TitleBar.WorktreeFlyout!, title.Worktrees), ("branches", window.TitleBar.BranchFlyout!, title.Branches)
                 })
        {
            var cold = new List<double>();
            var warm = new List<double>();
            for (var round = 0; round < 5; round++)
            {
                // A refresh bumps the generation, so the next open re-reads (uncached); the open after it is cached.
                window.Controller.Refresh();
                Pump(() => !window.Shell.Operations.IsBusy, 10_000);
                foreach (var list in new[] { cold, warm })
                {
                    var clock = Stopwatch.StartNew();
                    flyout.Show();
                    Pump(() => selector.IsOpen && selector.VisibleItems.Count > 0 && !selector.IsLoading, 10_000);
                    list.Add(clock.Elapsed.TotalMilliseconds);
                    flyout.Hide();
                    Pump(() => false, 30);
                }
            }
            Console.WriteLine($"MEASURE {name} flyout rows: re-read best {cold.Min():0} ms / median {Median(cold):0} ms; " +
                              $"cached best {warm.Min():0} ms / median {Median(warm):0} ms (n=5)");
        }
        var switches = new List<double>();
        for (var round = 0; round < 3; round++)
            foreach (var path in new[] { fixture.Redirects, fixture.Main })
            {
                var clock = Stopwatch.StartNew();
                window.Controller.Open(path);
                Pump(() => window.Controller.Session is { } session && PathKeys.Same(session.CheckoutPath, path) &&
                           title.Sync.Verb is not (SyncVerb.Pending or SyncVerb.None), 30_000);
                switches.Add(clock.Elapsed.TotalMilliseconds);
                Pump(() => !window.Shell.Operations.IsBusy, 10_000);
            }
        Console.WriteLine($"MEASURE worktree switch to final sync verb: best {switches.Min():0} ms / median {Median(switches):0} ms (n=6)");
    }

    /// <summary>Each Git command of the slowed phase waits this long before it starts.</summary>
    private const int SlowGitDelayMs = 600;

    /// <summary>
    /// With Git slowed down (every Git command waits <see cref="SlowGitDelayMs"/>; Shots/SlowGit.cs), the New branch,
    /// New worktree and Delete worktree dialogs are visible within 150 ms of their command and before the read behind
    /// them finishes; the muted loading line appears only after 150 ms; the duplicate-name validation and the delete
    /// check follow once the fresh data arrives. An include in the repository's configuration keeps Core's in-process
    /// inventory read off, so the branch list behind the dialogs comes from the slowed Git as well. Each dialog is opened
    /// once first with Git at full speed (its first open builds its templates; printed as a measurement).
    /// </summary>
    private static void DialogsOpenAtOnce(MainWindow window, HeaderFixture fixture)
    {
        var shell = window.Shell;
        var git = Core.GitRepository.FindGit();
        var self = Environment.ProcessPath;
        var runnable = git != null && self != null && !Path.GetFileNameWithoutExtension(self).Equals("dotnet", StringComparison.OrdinalIgnoreCase);
        Check("the slowed Git can run (the self-check runs from the built executable)", runnable);
        if (!runnable)
            return;
        var review = shell.Title.Worktrees.Items.FirstOrDefault(item => PathKeys.Same(item.Tree.Path, fixture.Review));
        Check("the review worktree's row is cached", review != null);

        // The first open of each dialog builds its templates (JIT in this build), which has nothing to do with Git: it is
        // measured here with Git at full speed, and the timed checks below open them again.
        var firstOpen = new List<string>();
        foreach (var (name, command, parameter) in new (string, string, object?)[]
                 {
                     ("New branch", RepositoryCommands.NewBranch, null), ("New worktree", RepositoryCommands.NewWorktree, null),
                     ("Delete worktree", RepositoryCommands.DeleteWorktree, review)
                 })
        {
            var started = Stopwatch.StartNew();
            var run = shell.Commands[command].ExecuteAsync(parameter);
            var dialog = shell.Dialogs.Current;
            Pump(() => dialog == null || Shown(window, dialog.Title), 5_000);
            firstOpen.Add($"{name} {started.Elapsed.TotalMilliseconds:0} ms");
            Pump(() => dialog is not { IsLoading: true }, 30_000);
            dialog?.Cancel();
            Pump(() => run.IsCompleted, 10_000);
        }
        Console.WriteLine($"MEASURE first open of each dialog, Git at full speed: {string.Join(", ", firstOpen)}");

        fixture.Git(fixture.Main, "config", "include.path", "slowed-check-missing.inc");
        var slow = SlowGit.Executable(self!, git!, SlowGitDelayMs);
        Environment.SetEnvironmentVariable(SlowGit.Variable, $"{SlowGitDelayMs}|{git}");
        try
        {
            window.Controller.UseGit(slow);
            Pump(() => window.Controller.Session is { } open && open.Git.ExecutablePath == slow && !window.Controller.IsOpening &&
                       window.Shell.Title.Remotes != null && !shell.Operations.IsBusy, 120_000);
            Pump(() => false, 100);
            var session = window.Controller.Session!;
            var clock = Stopwatch.StartNew();
            Task.Run(() => session.Git.ListBranchesAsync(session.Location)).GetAwaiter().GetResult();
            var slowRead = clock.Elapsed.TotalMilliseconds;
            Check($"Git is slowed down: listing branches takes {slowRead:0} ms", session.Git.ExecutablePath == slow && slowRead >= SlowGitDelayMs);

            // New branch: a branch made outside the app after the cached list was read.
            fixture.Git(fixture.Main, "branch", "late/outside");
            var (branchDialog, branchRun, _) = Opened<NewBranchDialog>(window, "New branch", () => shell.Commands[RepositoryCommands.NewBranch].ExecuteAsync());
            if (branchDialog != null)
            {
                branchDialog.Name.Text = "late/outside";
                Check("while the branches load, validation uses the cached ones", branchDialog.IsLoading && branchDialog.CanAccept);
                Pump(() => !branchDialog.IsLoading, 60_000);
                Check("once they arrive, the name is refused as a duplicate", !branchDialog.CanAccept &&
                    branchDialog.Name.ShownError == "A branch named late/outside already exists." &&
                    Shown(window, "A branch named late/outside already exists."));
                branchDialog.Cancel();
            }
            Pump(() => branchRun.IsCompleted, 10_000);

            // New worktree: another branch made outside, and the remote start points, arrive behind the dialog.
            fixture.Git(fixture.Main, "branch", "late/worktree");
            var (treeDialog, treeRun, _) = Opened<NewWorktreeDialog>(window, "New worktree", () => shell.Commands[RepositoryCommands.NewWorktree].ExecuteAsync());
            if (treeDialog != null)
            {
                treeDialog.Branch.Text = "late/worktree";
                var before = treeDialog.Existing == null;
                Pump(() => !treeDialog.IsLoading, 60_000);
                Check("once the branches arrive, the typed branch is the existing one and remote start points are offered",
                    before && treeDialog.Existing?.Name == "late/worktree" && treeDialog.StartPoint.Items.Contains("origin/main"));
                treeDialog.Cancel();
            }
            Pump(() => treeRun.IsCompleted, 10_000);

            // Delete worktree: the review worktree has an untracked file; the check refuses it inside the dialog.
            var (deleteDialog, deleteRun, sinceCommand) = Opened<DeleteWorktreeDialog>(window, "Delete worktree",
                () => shell.Commands[RepositoryCommands.DeleteWorktree].ExecuteAsync(review));
            if (deleteDialog != null)
            {
                var noLineAtOnce = deleteDialog.LoadingText == null;
                Pump(() => deleteDialog.HasLoadingText || deleteDialog.IsChecked, 10_000);
                var lineAfter = sinceCommand.Elapsed.TotalMilliseconds;
                Pump(() => false, 60);
                var mutedLine = Shown(window, $"Checking {Path.GetFileName(fixture.Review)}…");
                Check($"the muted loading line shows only after 150 ms (at {lineAfter:0} ms)",
                    noLineAtOnce && deleteDialog.HasLoadingText && mutedLine && lineAfter >= 150);
                Pump(() => deleteDialog.IsChecked, 60_000);
                Pump(() => false, 60);
                Check("the delete check refuses a worktree with changes inside the dialog and disables Delete",
                    deleteDialog.Refusal?.Contains("uncommitted changes", StringComparison.Ordinal) == true && !deleteDialog.CanAccept &&
                    Shown(window, deleteDialog.Refusal) && !deleteDialog.HasLoadingText);
                deleteDialog.Cancel();
            }
            Pump(() => deleteRun.IsCompleted, 10_000);
            Check("the review worktree is still there", Directory.Exists(fixture.Review));
        }
        finally
        {
            Environment.SetEnvironmentVariable(SlowGit.Variable, null);
            foreach (var cleanup in new[] { new[] { "config", "--unset", "include.path" }, ["branch", "-D", "late/outside"], ["branch", "-D", "late/worktree"] })
            {
                try { fixture.Git(fixture.Main, cleanup); }
                catch (InvalidOperationException) { }
            }
            window.Controller.UseGit(null);
            Pump(() => window.Controller.Session is { } open && open.Git.ExecutablePath != slow && !window.Controller.IsOpening &&
                       window.Shell.Title.Remotes != null && !shell.Operations.IsBusy, 60_000);
            Pump(() => false, 100);
            SlowGit.Remove(slow);
        }
    }

    /// <summary>
    /// Runs a command and waits for its dialog to be drawn: checks it is visible within 150 ms (300 on macOS) and before the read behind
    /// it finished. Returns the dialog (null if none appeared), the command's task and the clock started with the command.
    /// </summary>
    private static (T? Dialog, Task Run, Stopwatch Clock) Opened<T>(MainWindow window, string name, Func<Task> command) where T : DialogViewModel
    {
        var clock = Stopwatch.StartNew();
        var run = command();
        var dialog = window.Shell.Dialogs.Current as T;
        var loadingWhenShown = false;
        Pump(() =>
        {
            if (dialog == null || !Shown(window, dialog.Title))
                return false;
            loadingWhenShown = dialog.IsLoading;
            return true;
        }, 5_000);
        var shownAfter = clock.Elapsed.TotalMilliseconds;
        // GitHub's 3-core macOS runner starts the slowed Git's processes much more slowly than the other runners (161 and
        // 211 ms there with the packaged app, under 50 ms on Windows and Linux). The dialog must still come before the read
        // behind it (at least 600 ms), which a blocking read would miss.
        var budget = OperatingSystem.IsMacOS() ? 300 : 150;
        Check($"{name}: the dialog is visible {shownAfter:0} ms after the command (at most {budget}), before the read behind it finished",
            dialog != null && shownAfter <= budget && loadingWhenShown);
        return (dialog, run, clock);
    }

    /// <summary>The dialog layer shows a text block with exactly this text, laid out.</summary>
    private static bool Shown(MainWindow window, string? text) =>
        text != null && window.DialogLayer.IsVisible && window.DialogLayer.GetVisualDescendants().OfType<TextBlock>()
            .Any(block => block.Text == text && block.IsEffectivelyVisible && block.Bounds.Width > 0);

    private static double Median(List<double> values)
    {
        var sorted = values.OrderBy(value => value).ToArray();
        return sorted.Length % 2 == 1 ? sorted[sorted.Length / 2] : (sorted[sorted.Length / 2 - 1] + sorted[sorted.Length / 2]) / 2;
    }

    /// <summary>
    /// A long worktree name trims before the row actions (QA Linux N7: the Lock, Move and Delete buttons that appear on
    /// hover were drawn over the branch label and the end of the path).
    /// </summary>
    private static void LongNamesTrimBeforeRowActions(HeaderFixture fixture, MainWindow window)
    {
        const string branch = "long/branch-name-for-the-row";
        var path = Path.Combine(Path.GetDirectoryName(fixture.Redirects)!, "orchard-worktree-with-a-rather-long-name");
        fixture.Git(fixture.Main, "worktree", "add", "--quiet", "-b", branch, path);
        var flyout = window.TitleBar.WorktreeFlyout!;
        var selector = window.Shell.Title.Worktrees;
        Press(window, Key.T, SelfCheckKeys.Primary | RawInputModifiers.Shift);
        Pump(() => flyout.IsOpen && selector.VisibleItems.Any(candidate => candidate.Title == Path.GetFileName(path)), 10_000);
        var item = selector.VisibleItems.FirstOrDefault(candidate => candidate.Title == Path.GetFileName(path));
        var rows = flyout.Panel.FindControl<ListBox>("Rows");
        if (item != null && rows != null)
        {
            // The highlighted row shows its actions, as a hovered one does.
            ((ISelector)selector).Highlighted = item;
            Pump(() => rows.ContainerFromItem(item) is ListBoxItem { IsSelected: true }, 2_000);
            Pump(() => false, 100);
        }
        var row = item == null ? null : rows?.ContainerFromItem(item);
        var actions = row?.GetVisualDescendants().OfType<Button>()
            .Where(button => button.Classes.Contains("row-actions") && button.IsEffectivelyVisible).ToList() ?? [];
        var texts = row?.GetVisualDescendants().OfType<TextBlock>()
            .Where(text => text.IsEffectivelyVisible && text.FindAncestorOfType<Button>() == null).ToList() ?? [];
        double Left(Visual visual) => visual.TranslatePoint(default, row!)?.X ?? 0;
        var actionsLeft = actions.Count > 0 ? actions.Min(Left) : 0;
        var textRight = texts.Count > 0 ? texts.Max(text => Left(text) + text.Bounds.Width) : double.MaxValue;
        var clear = actions.Count > 0 && textRight <= actionsLeft + 0.5;
        if (!clear)
            Console.WriteLine($"      {actions.Count} row actions from x {actionsLeft:0.#}; text reaches x {textRight:0.#}");
        Check("a long worktree name trims before the row actions", clear);
        Press(window, Key.Escape);
        Pump(() => !flyout.IsOpen, 2_000);
        fixture.Git(fixture.Main, "worktree", "remove", "--force", path);
        fixture.Git(fixture.Main, "branch", "-D", branch);
    }

    private static List<Button> PopupButtons(MainWindow window) =>
        window.TitleBar.WorktreeFlyout!.Panel.GetVisualDescendants().OfType<Button>()
            .Where(button => button.Classes.Contains("row-actions")).ToList();

    private static void Wait(MainWindow window, string path)
    {
        Pump(() => window.Controller.Session is { } session && PathKeys.Same(session.CheckoutPath, path) &&
                   window.Shell.Title.Remotes != null && !window.Shell.Operations.IsBusy, 30_000);
        Pump(() => false, 100);
    }

    private static object? Focused(TopLevel top) => top.FocusManager?.GetFocusedElement();

    /// <summary>
    /// The chip panel alone, where nothing else in the title changes size: a name that gets longer widens its chip (a
    /// chip kept at the width of its previous name read "w…e" beside empty title), and names too long for the row
    /// narrow the longer one first.
    /// </summary>
    private static void ChipPanelFollowsNames()
    {
        var first = new MiddleTrimmedText { Text = "main" };
        var second = new MiddleTrimmedText { Text = "dev" };
        var panel = new ShrinkPanel { Spacing = 8, HorizontalAlignment = Avalonia.Layout.HorizontalAlignment.Left };
        panel.Children.Add(first);
        panel.Children.Add(second);
        var host = new Window { Width = 400, Height = 80, Content = panel };
        host.Show();
        Pump(() => false, 50);
        var before = first.Bounds.Width;
        first.Text = "feature/redirect-cleanup";
        second.Text = "worktree-two";
        Pump(() => false, 50);
        Check("a chip widens when its name gets longer", first.Bounds.Width > before * 2 && !first.IsTrimmed && !second.IsTrimmed);
        first.Text = string.Concat(Enumerable.Repeat("feature/a-very-long-branch-name-", 4));
        Pump(() => false, 50);
        Check("the longer name narrows first when the row is too narrow", first.IsTrimmed && !second.IsTrimmed &&
            first.Bounds.Width + second.Bounds.Width + 8 <= 400);
        first.Text = "main";
        Pump(() => false, 50);
        Check("a chip returns to its short name's width", Math.Abs(first.Bounds.Width - before) < 1 && !second.IsTrimmed);
        host.Close();
    }

    /// <summary>Neither the worktree chip nor the branch chip trims its name (the window is wide enough for both).</summary>
    private static bool ChipsShowFullNames(MainWindow window) =>
        window.TitleBar.FindControl<ShrinkPanel>("Chips") is { } chips &&
        chips.GetVisualDescendants().OfType<MiddleTrimmedText>().ToList() is { Count: 2 } names &&
        names.All(name => !name.IsTrimmed && name.Bounds.Width > 0);

    /// <summary>
    /// The repository, worktree and branch flyouts open with the highlight on the current item (here a linked worktree
    /// that is not the first row), selected in the list and realized (scrolled into view); typing still moves it to the
    /// first match.
    /// </summary>
    private static void FlyoutsOpenOnTheCurrentItem(MainWindow window)
    {
        var title = window.Shell.Title;
        foreach (var (name, key, flyout, selector) in new (string, Key, SelectorFlyout, ISelector)[]
                 {
                     ("repository", Key.R, window.TitleBar.RepositoryFlyout!, title.Repositories),
                     ("worktree", Key.T, window.TitleBar.WorktreeFlyout!, title.Worktrees),
                     ("branch", Key.B, window.TitleBar.BranchFlyout!, title.Branches)
                 })
        {
            Press(window, key, SelfCheckKeys.Primary | RawInputModifiers.Shift);
            Pump(() => selector.IsOpen && selector.VisibleItems.Count > 1 && !selector.IsLoading, 10_000);
            Pump(() => false, 100);
            var rows = flyout.Panel.FindControl<ListBox>("Rows");
            var highlighted = selector.Highlighted;
            var firstIsCurrent = selector.VisibleItems.Count > 0 && selector.VisibleItems[0].IsCurrent;
            Check($"the {name} flyout opens on the current item{(firstIsCurrent ? " (the first row)" : "")}",
                highlighted is { IsCurrent: true } && rows != null && ReferenceEquals(rows.SelectedItem, highlighted) &&
                rows.ContainerFromItem(highlighted) is Control { IsEffectivelyVisible: true });

            // Rows keep their height while the highlight moves. The highlighted row shows its actions (22 px buttons),
            // which made a one-line row taller than at rest, so the rows below it jumped as the highlight passed.
            var heights = new Dictionary<object, SortedSet<double>>(ReferenceEqualityComparer.Instance);
            void Measure()
            {
                foreach (var container in rows?.GetRealizedContainers().OfType<ListBoxItem>() ?? [])
                {
                    if (container.DataContext is not { } item)
                        continue;
                    if (!heights.TryGetValue(item, out var seen))
                        heights[item] = seen = [];
                    seen.Add(Math.Round(container.Bounds.Height, 1));
                }
            }
            Measure();
            Console.WriteLine($"MEASURE {name} rows at rest: " + string.Join(", ", heights.Select(pair =>
                $"{(pair.Key as SelectorItem)?.Title}{((pair.Key as SelectorItem)?.HasTags == true ? " [" + string.Join("|", ((SelectorItem)pair.Key).Tags) + "]" : "")}{((pair.Key as SelectorItem)?.HasSubtitle == true ? " +line2" : "")} {pair.Value.Min}")));
            for (var step = 0; step < Math.Min(selector.VisibleItems.Count, 8); step++)
            {
                Press(window, Key.Down);
                Pump(() => false, 60);
                Measure();
            }
            var changed = heights.Where(pair => pair.Value.Count > 1)
                .Select(pair => $"{(pair.Key as SelectorItem)?.Title} {string.Join("/", pair.Value)} px").ToList();
            Check($"the {name} flyout's rows keep their height while the highlight moves ({heights.Count} rows" +
                  $"{(changed.Count > 0 ? "; changed: " + string.Join(", ", changed) : "")})", rows != null && heights.Count > 1 && changed.Count == 0);
            Press(window, Key.Escape);
            Pump(() => !selector.IsOpen, 2_000);
        }
    }

    /// <summary>
    /// Start-up focus (QA Linux D3): in the active view's list (Unstaged in Changes, the commits in History) or on the
    /// Welcome view's first action, never on the repository chip, and without the keyboard ring.
    /// </summary>
    private static void StartupFocus(HeaderFixture fixture, MainWindow window)
    {
        static bool NoRing(object? focused) => focused is Control control && !control.Classes.Contains(":focus-visible");
        // The active view's list: the commits in History; in Changes Unstaged rows, else Staged, else the view tabs.
        var changes = window.Shell.Changes;
        var history = window.Controller.View == Workspace.Workflow.WorkspaceView.History;
        var list = history ? window.Sidebar.History.CommitList
            : changes.Unstaged.Count > 0 ? window.Sidebar.Changes.UnstagedList
            : changes.Staged.Count > 0 ? window.Sidebar.Changes.StagedList : null;
        Pump(() => Focused(window) is ListBoxItem or TabStripItem && (list == null || list.ItemCount > 0) &&
                   !window.Shell.History.IsLoadingCommits, 5_000);
        var focused = Focused(window) as Control;
        var inPlace = list != null
            ? focused is ListBoxItem row && ReferenceEquals(row.FindAncestorOfType<ListBox>(), list)
            : ReferenceEquals(focused, window.ChangesTab);
        Check($"at start-up focus is in {(history ? "the commit list" : list?.Name ?? "the Changes tab")}, not on the repository chip, " +
              "without the keyboard ring", inPlace && NoRing(focused));

        var bare = new MainWindow(fixture.Settings(ThemePreference.Light), Task.CompletedTask, null, ThemePreference.Light)
            { Width = 1270, Height = 810 };
        bare.Show();
        bare.Shell.Start(fixture.Origin);
        Pump(() => bare.Controller.Session is { Location.IsBare: true } && !bare.Shell.History.IsLoadingCommits &&
                   Focused(bare) is ListBoxItem, 30_000);
        if (!(Focused(bare) is ListBoxItem probe && ReferenceEquals(probe.FindAncestorOfType<ListBox>(), bare.Sidebar.History.CommitList) && NoRing(probe)))
            Console.WriteLine($"      focus: {Focused(bare)?.GetType().Name ?? "none"} in {(Focused(bare) as Control)?.FindAncestorOfType<ListBox>()?.Name}; classes {string.Join(' ', (Focused(bare) as Control)?.Classes ?? [])}; view {bare.Controller.View}; rows {bare.Sidebar.History.CommitList.ItemCount}; " +
                              $"commits {bare.Shell.History.Commits.Count}; loading {bare.Shell.History.IsLoadingCommits}; page {bare.Shell.History.Page != null}; " +
                              $"session {bare.Controller.Session != null}; opening {bare.Controller.IsOpening}");
        Check("a bare repository starts with focus in the commit list", Focused(bare) is ListBoxItem inHistory &&
            ReferenceEquals(inHistory.FindAncestorOfType<ListBox>(), bare.Sidebar.History.CommitList) && NoRing(inHistory));
        bare.Close();

        var welcome = new MainWindow(fixture.Settings(ThemePreference.Light, withRegistry: false), Task.CompletedTask, null,
            ThemePreference.Light) { Width = 1270, Height = 810 };
        welcome.Show();
        welcome.Shell.Start(null);
        Pump(() => welcome.Shell.ShowWelcome && Focused(welcome) is Button, 10_000);
        Check("with nothing open focus starts on the Welcome view's first action", Focused(welcome) is Button { Name: "AddExistingButton" } button &&
            NoRing(button));
        Check("with Git found the Welcome view shows no Git notice", !welcome.Controller.GitMissing && !welcome.Welcome.GitMissingNotice.IsVisible);
        // The app icon opens the project's page; it sits left of the repository chip and the path (hidden on macOS,
        // where the traffic lights take that corner).
        var icon = welcome.AppIconButton;
        var iconRight = icon.TranslatePoint(new Point(icon.Bounds.Width, 0), welcome)?.X ?? double.MaxValue;
        var chipLeft = welcome.TitleBar.RepositoryChip.TranslatePoint(default, welcome)?.X ?? 0;
        var pathLeft = welcome.StatusBar.IdleText.TranslatePoint(default, welcome)?.X ?? 0;
        Check($"the app icon opens the project's page on GitHub, left of the repository chip and the path (icon ends at {iconRight:0}, chip {chipLeft:0}, path {pathLeft:0})",
            UpdateCheck.ProjectPage.AbsoluteUri == $"https://github.com/{UpdateCheck.ProjectSlug}" &&
            AutomationProperties.GetName(icon) == welcome.Shell.Commands[WorkspaceCommands.OpenProjectPage].Label && icon.Command != null &&
            (OperatingSystem.IsMacOS() ? !icon.IsVisible : icon.IsEffectivelyVisible && icon.IsEffectivelyEnabled && iconRight <= chipLeft && iconRight <= pathLeft));
        welcome.Close();
        Pump(() => false, 50);

        // A machine without Git (a Store reviewer's): the Welcome view says Git is required and where to get it, and
        // Check again finds a Git installed meanwhile, without a restart.
        var discovery = new SwitchableGitDiscovery();
        var noGit = new MainWindow(fixture.Settings(ThemePreference.Light, withRegistry: false), Task.CompletedTask, null,
            ThemePreference.Light, git: discovery) { Width = 1040, Height = 608 };
        noGit.Show();
        noGit.Shell.Start(null);
        Pump(() => noGit.Shell.ShowWelcome && noGit.Controller.GitMissing, 10_000);
        var view = noGit.Welcome;
        Check("with no Git the Welcome view says Git is required, with Get Git and Check again",
            noGit.Controller.GitMissing && view.GitMissingNotice.IsEffectivelyVisible && view.GetGitButton.IsEffectivelyEnabled &&
            view.CheckGitButton.IsEffectivelyEnabled && noGit.Shell.GitMissingNotice.Contains(GitRequirement.GitName(OsInfo.Current), StringComparison.Ordinal));
        Check("Get Git opens the git-scm.com download page", GitRequirement.DownloadPage(OsInfo.Current).Host == "git-scm.com" &&
            noGit.Shell.Commands[WorkspaceCommands.GetGit].Description.Contains("git-scm.com", StringComparison.Ordinal));
        discovery.Path = new Platform.SystemGitDiscovery().FindGit();
        view.CheckGitButton.Command?.Execute(null);
        Pump(() => !noGit.Controller.GitMissing && !view.GitMissingNotice.IsVisible, 10_000);
        Check("Check again finds a Git installed meanwhile and the notice goes", discovery.Path != null &&
            !noGit.Controller.GitMissing && !view.GitMissingNotice.IsVisible);
        noGit.Close();
        Pump(() => false, 50);
    }

    /// <summary>
    /// A working area smaller than the 1040×608 minimum (scale 2.0 on a 1920×1080 screen with a panel: 960×520 DIP;
    /// QA Linux D11): the window shrinks to it and the sync button, Settings, the window controls and Commit stay inside.
    /// </summary>
    private static void SmallScreen(MainWindow window)
    {
        window.FitToWorkArea(new Rect(0, 0, 960, 520));
        Pump(() => window.Bounds.Width == 960 && window.Bounds.Height == 520, 2_000);
        bool Inside(Control? control) => control is { IsEffectivelyVisible: true } &&
            control.TranslatePoint(new Point(control.Bounds.Width, control.Bounds.Height), window) is { } corner &&
            control.TranslatePoint(default, window) is { } origin && origin.X >= 0 && origin.Y >= 0 &&
            corner.X <= window.Bounds.Width + 0.5 && corner.Y <= window.Bounds.Height + 0.5 && control.Bounds.Width > 0;
        var title = window.TitleBar;
        Check("on a 960×520 working area the window fits it", window.MinWidth == 960 && window.MinHeight == 520 &&
            window.Bounds.Width == 960 && window.Bounds.Height == 520);
        var captionShown = title.CaptionButtons.IsVisible;
        Check("the sync button, Settings and the window controls stay inside the window",
            Inside(title.FindControl<Button>("SyncButton")) && Inside(title.FindControl<Button>("SettingsButton")) &&
            (!captionShown || Inside(title.CloseButton) && Inside(title.MinimizeButton)));
        Press(window, Key.D1, SelfCheckKeys.Primary);
        Pump(() => window.Sidebar.Changes.IsEffectivelyVisible, 2_000);
        Pump(() => Inside(window.Sidebar.Composer.FindControl<Button>("CommitButton")), 2_000);
        Check("Commit stays inside the window", Inside(window.Sidebar.Composer.FindControl<Button>("CommitButton")));
        window.FitToWorkArea(new Rect(0, 0, 1920, 1200));
        window.Width = 1270;
        window.Height = 810;
        Pump(() => window.Bounds.Width == 1270, 2_000);
    }

    /// <summary>A left click at the control's centre through the window's pointer input.</summary>
    private static void Click(Window window, Control control)
    {
        var centre = control.TranslatePoint(new Point(control.Bounds.Width / 2, control.Bounds.Height / 2), window);
        if (centre is not { } point)
            return;
        window.MouseMove(point);
        window.MouseDown(point, MouseButton.Left);
        window.MouseUp(point, MouseButton.Left);
        Pump(() => false, 40);
    }

    private static void Press(Window window, Key key, RawInputModifiers modifiers = RawInputModifiers.None)
    {
        window.KeyPress(key, modifiers, PhysicalKey.None, null);
        window.KeyRelease(key, modifiers, PhysicalKey.None, null);
        Pump(() => false, 40);
    }

    private static void Check(string name, bool passed)
    {
        Console.WriteLine($"{(passed ? "PASS" : "FAIL")}  {name}");
        if (!passed)
            _failures++;
    }

    private static void Pump(Func<bool> done, int timeoutMs) => HeaderShots.Pump(done, timeoutMs);
}
