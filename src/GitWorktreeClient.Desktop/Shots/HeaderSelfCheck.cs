using System.Diagnostics;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Headless;
using Avalonia.Input;
using Avalonia.Styling;
using Avalonia.Threading;
using Avalonia.VisualTree;
using GitWorktreeClient.Desktop.Controls;
using GitWorktreeClient.Workspace.Commands;
using GitWorktreeClient.Workspace.Header;
using GitWorktreeClient.Workspace.Operations;
using GitWorktreeClient.Workspace.Platform;
using GitWorktreeClient.Workspace.Selectors;
using GitWorktreeClient.Workspace.Settings;

namespace GitWorktreeClient.Desktop.Shots;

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

        // Sync verb for main (1 ahead): Push ↑1.
        Check("main shows Push ↑1", title.Sync.Verb == SyncVerb.Push && title.Sync.Counts == "↑1");
        Check("Rewrite is disabled with a reason on main", !shell.Commands[RepositoryCommands.RewriteRemote].IsEnabled &&
            shell.Commands[RepositoryCommands.RewriteRemote].Tooltip.Contains("push instead", StringComparison.Ordinal));

        // Repository flyout: Ctrl+Shift+R, rows, Missing entry disabled, Escape returns focus.
        Press(window, Key.R, RawInputModifiers.Control | RawInputModifiers.Shift);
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
        Press(window, Key.T, RawInputModifiers.Control | RawInputModifiers.Shift);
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
        Press(window, Key.Y, RawInputModifiers.Control | RawInputModifiers.Shift);
        Pump(() => window.TitleBar.SyncMenu.IsOpen, 2_000);
        Check("Ctrl+Shift+Y opens the sync menu", window.TitleBar.SyncMenu.IsOpen);
        Press(window, Key.Escape);
        Pump(() => !window.TitleBar.SyncMenu.IsOpen, 2_000);

        // Branch routing: hotfix/redirects is checked out in orchard-hotfix.
        Press(window, Key.B, RawInputModifiers.Control | RawInputModifiers.Shift);
        Pump(() => title.Branches.IsOpen && title.Branches.Items.Count > 3, 10_000);
        var hotfix = title.Branches.Items.FirstOrDefault(item => item.Branch.Name == "hotfix/redirects");
        Check("a branch checked out elsewhere says where", hotfix?.Subtitle == "Checked out in orchard-hotfix" && hotfix.Actions.All(action =>
            action.Command.Id != RepositoryCommands.DeleteBranch));
        var redirects = title.Branches.Items.FirstOrDefault(item => item.IsCurrent);
        Check("the current branch shows its upstream and counts", redirects?.Detail == "origin ↑1 ↓2");
        window.KeyTextInput("hotfix/redirects");
        Pump(() => title.Branches.Highlighted?.Key == "hotfix/redirects", 2_000);
        Press(window, Key.Enter);
        Wait(window, fixture.Hotfix);
        Check("choosing it opens that worktree with a notice", PathKeys.Same(window.Controller.Session?.CheckoutPath, fixture.Hotfix) &&
            shell.Operations.Notice?.Contains("already checked out", StringComparison.Ordinal) == true);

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

        Measure(window, fixture);

        // Close while a write that must finish runs: refused now, closes itself afterwards (inconsistency 20).
        var guard = title.Actions!.CloseGuard;
        var push = shell.Operations.Start("Pushing main…", OperationOptions.UncancellableWrite);
        var closed = false;
        Check("closing waits for a write that must finish", !guard.RequestClose(() => closed = true) && guard.IsClosePending &&
            push.Text.EndsWith(CloseGuard.ClosingSuffix, StringComparison.Ordinal));
        push.Complete();
        Pump(() => closed, 2_000);
        Check("the window closes once it finished", closed);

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

    private static double Median(List<double> values)
    {
        var sorted = values.OrderBy(value => value).ToArray();
        return sorted.Length % 2 == 1 ? sorted[sorted.Length / 2] : (sorted[sorted.Length / 2 - 1] + sorted[sorted.Length / 2]) / 2;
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
