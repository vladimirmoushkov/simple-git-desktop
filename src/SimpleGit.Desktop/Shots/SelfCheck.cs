using System.Diagnostics;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Headless;
using Avalonia.Input;
using Avalonia.Styling;
using Avalonia.Threading;
using Avalonia.VisualTree;
using SimpleGit.Desktop.Controls;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Dialogs;
using SimpleGit.Workspace.Operations;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Settings;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// <c>--selfcheck [--area shell] [--repo &lt;checkout with linked worktrees&gt;]</c>: drives the real window headlessly with key input and
/// checks the shell's interaction contract: view shortcuts, F5, F6 pane focus, the worktree flyout's keyboard (focus
/// in the filter, typing filters, arrows, Enter switches, Escape returns focus), dialog focus (destructive → Cancel,
/// Tab stays inside, Esc cancels, Enter accepts, focus returns), Cancel acknowledged at once, and error persistence.
/// Reads the repository only; settings go to a throwaway file. Exit code 0 when every check passes.
/// </summary>
internal static class SelfCheck
{
    private static int _failures;

    public static int Run(string? repository)
    {
        if (repository == null)
        {
            Console.Error.WriteLine("--selfcheck needs --repo <checkout>");
            return 2;
        }
        AppBuilder.Configure<App>()
            .UseSkia()
            .UseHarfBuzz()
            .UseHeadless(new AvaloniaHeadlessPlatformOptions { UseHeadlessDrawing = false })
            .WithInterFont()
            .SetupWithoutStarting();
        Application.Current!.RequestedThemeVariant = ThemeVariant.Light;
        var directory = Path.Combine(Path.GetTempPath(), $"simplegit-selfcheck-{Environment.ProcessId}");
        try
        {
            var settings = new SettingsStore(new SettingsLocation(Path.Combine(directory, "settings.json")));
            settings.Load();
            var window = new MainWindow(settings, Task.CompletedTask, null, ThemePreference.Light) { Width = 1270, Height = 810 };
            window.Show();
            window.Shell.Start(repository);
            Pump(() => window.Controller.Session != null, 30_000);
            Check("workspace opens", window.Controller.Session != null);
            if (window.Controller.Session == null)
                return 1;
            Pump(() => false, 300);
            var shell = window.Shell;
            var main = window.Controller.Session.CheckoutPath;

            // Views
            Press(window, Key.D2, SelfCheckKeys.Primary);
            Check("Ctrl+2 shows History", window.Controller.View == WorkspaceView.History && window.Tabs.SelectedIndex == 1);
            Press(window, Key.D1, SelfCheckKeys.Primary);
            Check("Ctrl+1 shows Changes", window.Controller.View == WorkspaceView.Changes && window.Tabs.SelectedIndex == 0);

            // F5
            var generation = window.Controller.Generation;
            Press(window, Key.F5);
            Check("F5 refreshes", window.Controller.Generation > generation);
            Pump(() => !shell.Operations.IsBusy, 10_000);

            // F6 cycles title → sidebar → comparison; Shift+F6 goes back
            Press(window, Key.F6);
            Check("F6 focuses the title", window.TitleBar.IsKeyboardFocusWithin, FocusInfo(window));
            Press(window, Key.F6);
            Check("F6 focuses the sidebar", window.Sidebar.IsKeyboardFocusWithin, FocusInfo(window));
            Press(window, Key.F6);
            Check("F6 focuses the comparison", window.ChangesComparison.IsKeyboardFocusWithin, FocusInfo(window));
            Press(window, Key.F6, RawInputModifiers.Shift);
            Check("Shift+F6 goes back to the sidebar", window.Sidebar.IsKeyboardFocusWithin, FocusInfo(window));

            // Worktree flyout keyboard
            var worktrees = shell.Title.Worktrees;
            Press(window, Key.T, SelfCheckKeys.Primary | RawInputModifiers.Shift);
            Pump(() => worktrees.IsOpen && worktrees.Items.Count > 0, 10_000);
            Pump(() => false, 100);
            Check("Ctrl+Shift+T opens the worktree flyout", window.TitleBar.WorktreeFlyout!.IsOpen);
            Check("focus starts in the filter field", Focused(window) is TextBox box && box.FindAncestorOfType<SelectorPanel>() != null);
            var linked = worktrees.Items.FirstOrDefault(item => !item.IsCurrent && item.IsEnabled);
            Check("worktree rows load (needs a linked worktree)", linked != null);
            if (linked != null)
            {
                window.KeyTextInput(linked.Title);
                Pump(() => false, 50);
                Check("typing filters", worktrees.Filter == linked.Title && worktrees.Visible.Count >= 1 && worktrees.Highlighted?.Key == linked.Key);
                Press(window, Key.Escape);
                Pump(() => false, 50);
                Check("Escape closes the flyout", !window.TitleBar.WorktreeFlyout.IsOpen);
                Check("focus returns to the chip", Focused(window) is Button { Name: "WorktreeChip" });

                Press(window, Key.T, SelfCheckKeys.Primary | RawInputModifiers.Shift);
                Pump(() => worktrees.IsOpen, 5_000);
                Pump(() => false, 100);
                var before = worktrees.Highlighted;
                Press(window, Key.Down);
                Check("Down moves the highlight", !ReferenceEquals(before, worktrees.Highlighted) || worktrees.Visible.Count == 1);
                window.KeyTextInput(linked.Title);
                Pump(() => false, 50);
                Press(window, Key.Enter);
                Pump(() => window.Controller.Session is { } session && PathKeys.Same(session.CheckoutPath, linked.Tree.Path), 30_000);
                Check("Enter switches the worktree", PathKeys.Same(window.Controller.Session?.CheckoutPath, linked.Tree.Path));
                window.Controller.Open(main);
                Pump(() => PathKeys.Same(window.Controller.Session?.CheckoutPath, main), 30_000);
                Pump(() => false, 200);
            }

            // Dialog focus
            window.TitleBar.FocusTarget.Focus(NavigationMethod.Tab);
            var confirm = shell.Dialogs.ConfirmAsync("Delete worktree example?", "Files are removed.", @"C:\dev\example", "Delete worktree",
                destructive: true);
            Pump(() => false, 100);
            Check("destructive confirmation focuses Cancel", Focused(window) is Button { Name: "CancelButton" });
            Press(window, Key.Tab);
            Press(window, Key.Tab);
            Press(window, Key.Tab);
            Check("Tab stays inside the dialog", window.DialogLayer.IsKeyboardFocusWithin);
            // Deterministic: F5 behind the dialog must not start a refresh (the generation counts refreshes); a background
            // refresh that some other trigger started does not count.
            var generationBehind = window.Controller.Generation;
            Press(window, Key.F5);
            Pump(() => false, 50);
            Check("shortcuts are suspended behind a dialog", window.Controller.Generation == generationBehind);
            Press(window, Key.Escape);
            Pump(() => false, 100);
            Check("Esc cancels", confirm.IsCompleted && !confirm.Result);
            Check("focus returns to the invoking control", Focused(window) is Button { Name: "RepositoryChip" });

            var form = new CheckForm();
            var accepted = shell.Dialogs.ShowAsync(form);
            Pump(() => false, 100);
            Check("form focuses its first field", Focused(window) is TextBox);
            window.KeyTextInput("feature/x");
            Pump(() => false, 50);
            Press(window, Key.Enter);
            Pump(() => accepted.IsCompleted, 2_000);
            Check("Enter accepts a valid form", accepted.IsCompleted && accepted.Result && form.Name.Text == "feature/x");

            // Cancel is acknowledged at once
            var operation = shell.Operations.Start("Fetching origin…", OperationOptions.Write);
            Pump(() => shell.Operations.IsProgressVisible, 2_000);
            Check("progress shows after 150 ms", shell.Operations.IsProgressVisible && shell.Status.IsBusy);
            Check("writes disable conflicting commands", !shell.Commands[RepositoryCommands.NewWorktree].IsEnabled &&
                !shell.Title.CanSwitch);
            var shown = shell.Operations.Current;
            shell.Commands[WorkspaceCommands.CancelOperation].Execute(null);
            if (!operation.Token.IsCancellationRequested)
                Console.WriteLine($"      the status row showed “{shown?.Text}” (background {shown?.Options.Background}, write {shown?.Options.Exclusive}); " +
                                  $"running: {string.Join(" | ", shell.Operations.Running.Select(item => item.Text))}");
            Check("Cancel is acknowledged synchronously", operation.Token.IsCancellationRequested && operation.Text == "Cancelling…" &&
                !shell.Status.CanCancel);
            operation.Cancelled();
            Pump(() => false, 50);
            Check("the status row reads Cancelled", shell.Status.IdleText == "Cancelled");

            // Errors stay through automatic refreshes
            shell.Operations.ReportError(OperationError.FromText("Push was rejected.\nhint: fetch first"));
            window.Controller.Refresh(background: true);
            Pump(() => !shell.Operations.IsBusy, 10_000);
            Check("an error survives an automatic refresh", shell.Operations.Error != null && shell.Status.IsError);
            shell.Commands[WorkspaceCommands.DismissError].Execute(null);
            Check("Dismiss clears the error", shell.Operations.Error == null);

            window.Close();
            Pump(() => false, 50);
        }
        finally
        {
            try { Directory.Delete(directory, recursive: true); }
            catch (IOException) { }
        }
        Console.WriteLine(_failures == 0 ? "All shell checks passed." : $"{_failures} shell check(s) failed.");
        return _failures == 0 ? 0 : 1;
    }

    private sealed class CheckForm : FormDialog
    {
        public CheckForm() : base("New branch")
        {
            Name = Add(new TextField("Branch name", required: true));
            PrimaryText = "Create branch";
        }

        public new TextField Name { get; }
    }

    private static object? Focused(TopLevel top) => top.FocusManager?.GetFocusedElement();

    private static void Press(Window window, Key key, RawInputModifiers modifiers = RawInputModifiers.None)
    {
        window.KeyPress(key, modifiers, PhysicalKey.None, null);
        window.KeyRelease(key, modifiers, PhysicalKey.None, null);
        Pump(() => false, 30);
    }

    private static void Check(string name, bool passed, string detail)
    {
        Check(name, passed);
        if (!passed)
            Console.WriteLine("      " + detail);
    }

    /// <summary>Where keyboard focus is, and whether the title bar's target can take it (for the F6 checks on macOS).</summary>
    private static string FocusInfo(MainWindow window)
    {
        var focused = Focused(window);
        var target = window.TitleBar.FocusTarget;
        return $"focus={focused?.GetType().Name}#{(focused as Control)?.Name} title target={target.GetType().Name}#{target.Name} " +
               $"focusable={target.Focusable} visible={target.IsEffectivelyVisible} enabled={target.IsEffectivelyEnabled} tabstop={KeyboardNavigation.GetIsTabStop(target)}";
    }

    private static void Check(string name, bool passed)
    {
        Console.WriteLine($"{(passed ? "PASS" : "FAIL")}  {name}");
        if (!passed)
            _failures++;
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
