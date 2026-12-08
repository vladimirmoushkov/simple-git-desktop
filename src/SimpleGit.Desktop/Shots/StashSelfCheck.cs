using Avalonia;
using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Headless;
using Avalonia.Input;
using Avalonia.Media;
using Avalonia.VisualTree;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Comparison;
using SimpleGit.Workspace.Dialogs;
using SimpleGit.Workspace.Header;
using SimpleGit.Workspace.Settings;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// The stash checks of the headless self-checks, driven with real key and pointer input on disposable
/// <see cref="StashFixture"/> repositories: <see cref="Changes"/> (the <c>changes</c> area: the row and its caption, the
/// list and a stash with the keyboard, a file's comparison, stash from the dialog, apply, apply and delete, delete with
/// its confirmation, a conflict that keeps the stash, a stash made in another worktree) and <see cref="Switching"/> (the
/// <c>header</c> area: switching branches with changes, both choices, and the reminder after switching back).
/// </summary>
internal static class StashSelfCheck
{
    // ------------------------------------------------------------------ changes area

    public static void Changes(MainWindow window, Action<string, bool> check)
    {
        using var fixture = StashFixture.Create(processConfig: false);
        var shell = window.Shell;
        var stashes = shell.Stashes;
        var sidebar = window.Sidebar;
        var view = sidebar.Stashes;
        window.Controller.Open(fixture.Main);
        Pump(() => window.Controller.Session is { } session && PathKeys.Same(session.CheckoutPath, fixture.Main) &&
                   stashes.Count == 3 && !shell.Operations.IsBusy, 30_000);
        window.SelectView(WorkspaceView.Changes);
        Pump(() => sidebar.StashRow.IsEffectivelyVisible, 5_000);
        Pump(() => false, 150);

        // ---- the row under the lists
        var row = sidebar.StashRow;
        var caption = sidebar.FindControl<TextBlock>("StashCaption");
        check("the stash row shows the count and “2 from this branch” in the accent", row.IsEffectivelyVisible && stashes.Count == 3 &&
            caption is { IsEffectivelyVisible: true, Text: "2 from this branch" } && SameColor(window, caption.Foreground, "SgAccent"));
        check("the stash row's accessible name is “Stashes, 3, 2 from this branch”", AccessibilityProbe.NameOf(row) == "Stashes, 3, 2 from this branch");
        var composer = sidebar.Composer;
        var rowTop = row.TranslatePoint(default, sidebar)?.Y ?? -1;
        var composerTop = composer.TranslatePoint(default, sidebar)?.Y ?? -1;
        check("the stash row is a 32 px full-width row right above the composer", Math.Abs(row.Bounds.Height - 32) < 0.5 &&
            Math.Abs(row.Bounds.Width - sidebar.Bounds.Width) < 0.5 && Math.Abs(rowTop + 32 - composerTop) < 0.5);
        check("the stash row has a tooltip", ToolTip.GetTip(row) as string == "Show the 3 stashes of this repository");

        // ---- in the tab order; Enter opens the list with focus on the first stash
        sidebar.Changes.UnstagedList.ContainerFromIndex(0)?.Focus(NavigationMethod.Tab);
        for (var step = 0; step < 12 && !row.IsFocused; step++)
            Press(window, Key.Tab);
        check("Tab reaches the stash row", row.IsFocused);
        Press(window, Key.Enter);
        Pump(() => stashes.IsListShown && Focused(window) is ListBoxItem, 3_000);
        check("Enter on the stash row opens the list in the Changes tab", stashes.IsListShown && view.IsEffectivelyVisible &&
            !sidebar.ChangesPane.IsVisible && window.Tabs.SelectedIndex == 0 && window.StashComparison.IsEffectivelyVisible);
        check("focus is on the first stash", Focused(window) is ListBoxItem { DataContext: StashItem first } && ReferenceEquals(first, stashes.Items[0]));
        check("the list's back button and Stash changes… have names and tooltips",
            AccessibilityProbe.NameOf(view.ListBackButton) == "Back to Changes" && ToolTip.GetTip(view.ListBackButton) as string == "Back to Changes" &&
            AccessibilityProbe.NameOf(view.StashChangesButton) == "Stash changes…" && view.StashChangesButton.IsEffectivelyEnabled);
        check("rows read “Work in progress” for Git's automatic message, newest first", stashes.Items.Select(item => item.Title).SequenceEqual(
            ["Fix the login form validation", StashItem.WorkInProgress, "Try a faster parser for the settings file"]));
        var listRow = view.StashList.ContainerFromIndex(0) as ListBoxItem;
        var historyRowHeight = HistoryRowHeight(window);
        check($"stash rows have the commit-row height ({listRow?.Bounds.Height:0.#} px, History {historyRowHeight:0.#} px)",
            listRow != null && historyRowHeight > 0 && Math.Abs(listRow.Bounds.Height - historyRowHeight) < 0.5);
        check("a stash from this branch shows its branch in the accent", BranchText(view.StashList, 1) is { } current &&
            current.Classes.Contains("current") && BranchText(view.StashList, 0) is { } other && !other.Classes.Contains("current"));
        check("stash rows are named by their text", AccessibilityProbe.NameOf(view.StashList.ContainerFromIndex(1)!)?.StartsWith(
            "Work in progress, main, this branch, ", StringComparison.Ordinal) == true);
        // The whole row (padding included) carries the tooltip; screen readers get the absolute date as help text.
        var absolute = listRow?.DataContext is StashItem newest
            ? Workspace.Formatting.RelativeTimeFormatter.Absolute(newest.When, System.Globalization.CultureInfo.CurrentCulture)
            : null;
        check("a stash row's tooltip and help text give the absolute local date", listRow != null && absolute != null &&
            ToolTip.GetTip(listRow) as string == $"Fix the login form validation\n{absolute}\nOn feature/login · stash@{{0}}" &&
            AccessibilityProbe.HelpTextOf(listRow) == absolute);
        Press(window, Key.Down);
        check("Down moves to the next stash without opening it", ReferenceEquals(stashes.ListSelection, stashes.Items[1]) && stashes.IsListShown);
        Press(window, Key.Escape);
        Pump(() => !stashes.IsOpen && row.IsFocused, 2_000);
        check("Esc goes back to Changes and focus returns to the stash row", !stashes.IsOpen && sidebar.ChangesPane.IsVisible && row.IsFocused &&
            window.ChangesComparison.IsEffectivelyVisible);

        // ---- a stash: Enter opens it, the first file's comparison shows; Down shows the next file
        Press(window, Key.Space);
        Pump(() => stashes.IsListShown && Focused(window) is ListBoxItem, 2_000);
        check("Space on the stash row opens the list too", stashes.IsListShown);
        Press(window, Key.Up);
        Press(window, Key.Enter);
        Pump(() => stashes.IsDetailShown && stashes.Files.Count == 2 && stashes.Comparison.Document is { IsComplete: true } &&
                   Focused(window) is ListBoxItem { DataContext: FileItem }, 10_000);
        check("Enter opens the stash with its files, the first one selected and compared", stashes.IsDetailShown &&
            stashes.Shown?.Title == "Fix the login form validation" && ReferenceEquals(stashes.SelectedFile, stashes.Files.FirstOrDefault()) &&
            stashes.Comparison.Request is { Kind: Core.DiffKind.Commit, Path: "src/app/Login.cs" } && window.StashComparison.IsEffectivelyVisible);
        check("the untracked file is listed as Added", stashes.Files.Select(file => (file.Path, file.Letter))
            .SequenceEqual([("src/app/Login.cs", "M"), ("src/app/LoginRules.md", "A")]));
        check("file rows are 26 px like the Changes rows", view.StashFiles.ContainerFromIndex(0) is { } fileRow && Math.Abs(fileRow.Bounds.Height - 26) < 0.5);
        check("the detail names its stash: back button, title, branch · time · stash@{0}",
            AccessibilityProbe.NameOf(view.DetailBackButton) == "Back to stashes" && view.DetailTitle.Text == "Fix the login form validation" &&
            stashes.Shown?.Name == "stash@{0}");
        check("the comparison shows the stash's change", stashes.Comparison.Document is { Additions: 2, Removals: 1 });
        Press(window, Key.Down);
        Pump(() => stashes.Comparison.Request?.Path == "src/app/LoginRules.md" && stashes.Comparison.Document is { IsComplete: true }, 5_000);
        check("selecting another file shows its comparison", stashes.Comparison.Document is { Additions: 1, Removals: 0 } &&
            stashes.Comparison.Request?.Parent == null);
        Press(window, Key.Back);
        Pump(() => stashes.IsListShown && Focused(window) is ListBoxItem, 2_000);
        check("Backspace goes back to the list, on that stash's row", stashes.IsListShown &&
            Focused(window) is ListBoxItem { DataContext: StashItem back } && back.Title == "Fix the login form validation");
        Press(window, Key.Left, RawInputModifiers.Alt);
        Pump(() => !stashes.IsOpen, 2_000);
        check("Alt+Left goes back to Changes", !stashes.IsOpen && row.IsFocused);

        // ---- Stash changes… (Ctrl+Shift+S) from the dialog
        check("the Unstaged menu offers Stash changes… and is named More", ToolTip.GetTip(sidebar.Changes.UnstagedMenuButton) as string == "More" &&
            sidebar.Changes.UnstagedMenuButton.Flyout is MenuFlyout menu && menu.Items.OfType<MenuItem>()
                .Any(item => Input.CommandBinder.GetCommand(item) == StashCommands.Stash));
        Press(window, Key.S, RawInputModifiers.Control | RawInputModifiers.Shift);
        Pump(() => shell.Dialogs.Current is StashDialog && Focused(window) is TextBox, 2_000);
        var stashDialog = shell.Dialogs.Current as StashDialog;
        check("Ctrl+Shift+S opens “Stash changes” with the message field focused", stashDialog is { Title: "Stash changes", Subtitle: "2 changed files on main" } &&
            Focused(window) is TextBox);
        window.KeyTextInput("Rename the readme");
        Press(window, Key.Enter);
        WaitIdle(shell);
        check("Enter stashes and names the stash", shell.Operations.Notice == "Stashed “Rename the readme”" && stashes.Count == 4 &&
            stashes.Items[0].Title == "Rename the readme" && fixture.Git(fixture.Main, null, "status", "--porcelain") == "");
        check("the row stays under “No changes” with “3 from this branch”", row.IsEffectivelyVisible &&
            shell.Changes.ListState.IsVisible && stashes.RowCaption == "3 from this branch");

        // ---- Apply (the button): back to Changes with the files
        stashes.OpenList();
        Pump(() => stashes.IsListShown, 1_000);
        stashes.OpenStash(stashes.Items[0]);
        Pump(() => stashes.Files.Count == 2 && !shell.Operations.IsBusy, 5_000);
        check("Apply is the primary button, Delete is quiet with its icon", view.ApplyButton.Classes.Contains("primary") &&
            view.ApplyButton.IsEffectivelyEnabled && view.DeleteButton.Classes.Contains("quiet") &&
            AccessibilityProbe.NameOf(view.StashMenuButton) == "More stash actions");
        Click(window, view.ApplyButton);
        WaitIdle(shell);
        check("Apply returns to Changes with the applied files and keeps the stash", !stashes.IsOpen && shell.Operations.Notice == "Applied “Rename the readme”" &&
            shell.Changes.Unstaged.Any(file => file.Path == "notes.txt") && stashes.Count == 4);

        // ---- Apply and delete (the … menu)
        stashes.OpenList();
        stashes.OpenStash(stashes.Items.First(item => item.Title == "Fix the login form validation"));
        Pump(() => stashes.Files.Count == 2 && !shell.Operations.IsBusy, 5_000);
        view.StashMenuButton.Flyout!.ShowAt(view.StashMenuButton);
        Pump(() => view.StashMenuButton.Flyout is MenuFlyout { IsOpen: true }, 1_000);
        var applyAndDelete = (view.StashMenuButton.Flyout as MenuFlyout)?.Items.OfType<MenuItem>().FirstOrDefault();
        check("the … menu holds Apply and delete", applyAndDelete?.Header as string == "Apply and delete" && applyAndDelete.IsEnabled);
        view.StashMenuButton.Flyout.Hide();
        _ = shell.Commands[StashCommands.ApplyAndDelete].ExecuteAsync();
        WaitIdle(shell);
        check("Apply and delete applies and deletes the stash", shell.Operations.Notice == "Applied and deleted “Fix the login form validation”" &&
            stashes.Count == 3 && File.Exists(Path.Combine(fixture.Main, "src", "app", "LoginRules.md")));

        // ---- Delete asks first (Cancel is the default)
        stashes.OpenList();
        stashes.OpenStash(stashes.Items.First(item => item.Title == StashItem.WorkInProgress));
        Pump(() => stashes.Files.Count > 0 && !shell.Operations.IsBusy, 5_000);
        Click(window, view.DeleteButton);
        Pump(() => shell.Dialogs.Current is ConfirmationDialog && Focused(window) is Button { Name: "CancelButton" }, 2_000);
        var confirm = shell.Dialogs.Current as ConfirmationDialog;
        check("Delete asks “Delete this stash?” naming it, with Cancel focused", confirm is { Title: "Delete this stash?", IsDestructive: true } &&
            confirm.Message == "“Work in progress” on main.\nThis can't be undone." && Focused(window) is Button { Name: "CancelButton" });
        Press(window, Key.Enter);
        Pump(() => shell.Dialogs.Current == null, 1_000);
        check("Enter cancels and keeps the stash", stashes.Count == 3 && stashes.IsDetailShown);
        Click(window, view.DeleteButton);
        Pump(() => shell.Dialogs.Current is ConfirmationDialog, 2_000);
        (shell.Dialogs.Current as ConfirmationDialog)?.Accept();
        WaitIdle(shell);
        check("confirmed, the stash is deleted and the list shows", shell.Operations.Notice == "Stash deleted" && stashes.Count == 2 && stashes.IsListShown);
        Press(window, Key.Escape);
        Pump(() => !stashes.IsOpen, 1_000);

        // ---- a conflict keeps the stash
        AppIdle.Wait(window, fixture.Main);   // the app's delete may still be finishing under load
        fixture.Git(fixture.Main, null, "add", "-A");
        fixture.Git(fixture.Main, null, "commit", "--quiet", "-m", "Keep the applied work");
        fixture.Write("src/settings/Parser.cs", "namespace Orchard.Settings;\n\npublic static class Parser\n{\n    public static string[] Lines(string text) =>\n        text.Split(\"\\r\\n\");\n}\n");
        fixture.Git(fixture.Main, null, "commit", "--quiet", "-am", "Split on CRLF");
        window.Controller.Refresh();
        WaitIdle(shell);
        stashes.OpenList();
        stashes.OpenStash(stashes.Items.First(item => item.Title == "Try a faster parser for the settings file"));
        Pump(() => stashes.Files.Count > 0 && !shell.Operations.IsBusy, 5_000);
        _ = shell.Commands[StashCommands.Apply].ExecuteAsync();
        WaitIdle(shell);
        check("a conflict is reported, the stash is kept and the conflicted file selected",
            shell.Operations.Notice == "Applied with conflicts in 1 file · the stash is kept (staged state not restored)" &&
            stashes.Items.Any(item => item.Title == "Try a faster parser for the settings file") &&
            shell.Changes.Selected is { IsConflict: true, Path: "src/settings/Parser.cs" });
        check("with conflicts, Stash changes says why it is disabled",
            shell.Commands[StashCommands.Stash].Tooltip == "Resolve the conflicts first");
        AppIdle.Wait(window, fixture.Main);
        fixture.Git(fixture.Main, null, "reset", "--quiet", "--hard");
        window.Controller.Refresh();
        WaitIdle(shell);

        // ---- a stash made in another worktree appears after a refresh
        fixture.Write("docs/guide.md", "# Guide\n\nReview the watering plan.\n", fixture.Review);
        fixture.Git(fixture.Review, null, "stash", "push", "--quiet", "-m", "Review notes");
        Press(window, Key.F5);
        WaitIdle(shell);
        check("a stash made in another worktree appears after F5, naming its branch", stashes.Count == 3 &&
            stashes.Items[0] is { Title: "Review notes", BranchText: "review", IsCurrentBranch: false });

        window.Controller.Close();
        Pump(() => window.Controller.Session == null, 5_000);
    }

    /// <summary>The height of a History commit row in this window (switches to History and back).</summary>
    private static double HistoryRowHeight(MainWindow window)
    {
        var stashes = window.Shell.Stashes;
        var page = stashes.Page;
        window.SelectView(WorkspaceView.History);
        Pump(() => window.Sidebar.History.CommitList.ContainerFromIndex(0) != null, 10_000);
        Pump(() => false, 50);
        var height = window.Sidebar.History.CommitList.ContainerFromIndex(0)?.Bounds.Height ?? 0;
        window.SelectView(WorkspaceView.Changes);
        Pump(() => window.Sidebar.Stashes.IsEffectivelyVisible == (page != StashPage.None), 2_000);
        Pump(() => false, 50);
        // Back in Changes the stash list keeps its place; focus goes back to it for the keyboard checks.
        if (page == StashPage.List)
            window.Sidebar.Stashes.FocusList(NavigationMethod.Directional);
        Pump(() => false, 50);
        return height;
    }

    private static bool SameColor(MainWindow window, IBrush? brush, string key) =>
        brush is ISolidColorBrush solid && window.TryFindResource(key, window.ActualThemeVariant, out var value) &&
        value is ISolidColorBrush expected && solid.Color == expected.Color;

    private static TextBlock? BranchText(ListBox list, int index) =>
        list.ContainerFromIndex(index)?.GetVisualDescendants().OfType<TextBlock>().FirstOrDefault(text => text.Classes.Contains("branch"));

    // ------------------------------------------------------------------ header area

    public static void Switching(MainWindow window, Action<string, bool> check)
    {
        using var fixture = StashFixture.Create(processConfig: false, stashes: false);
        var shell = window.Shell;
        var stashes = shell.Stashes;
        // A failing check prints the checkout's state (branch, status, stashes, notice, error).
        void Verify(string name, bool passed)
        {
            if (!passed)
                Describe(fixture, shell);
            check(name, passed);
        }
        window.Controller.Open(fixture.Main);
        Pump(() => window.Controller.Session is { } session && PathKeys.Same(session.CheckoutPath, fixture.Main) &&
                   shell.Title.Remotes != null && !shell.Operations.IsBusy, 30_000);
        window.SelectView(WorkspaceView.Changes);
        Pump(() => window.Sidebar.ChangesPane.IsEffectivelyVisible, 5_000);
        Verify("a repository without stashes has no stash row", !stashes.HasStashes && !window.Sidebar.StashRow.IsVisible);

        // ---- Stash and switch (Enter: the default)
        SwitchTo(window, "topic");
        var dialog = shell.Dialogs.Current as SwitchWithChangesDialog;
        Verify("switching with changes asks first", dialog is { Title: "Switch to topic with uncommitted changes?" } &&
            dialog.Message == "2 changed files on main. Stash them so topic starts clean, or bring them along if they don't conflict.");
        var buttons = window.DialogLayer.GetVisualDescendants().OfType<Button>().Where(button => button.IsEffectivelyVisible)
            .Select(button => button.Content as string).Where(text => text != null).ToArray();
        Verify("its buttons read Cancel, Bring changes, Stash and switch, left to right", buttons.SequenceEqual(["Cancel", "Bring changes", "Stash and switch"]));
        Verify("Stash and switch is the default and has focus", dialog?.Default == DialogDefault.Primary &&
            Focused(window) is Button { Name: "PrimaryButton" });
        Press(window, Key.Enter);
        WaitIdle(shell);
        Verify("Stash and switch stashes everything and switches", fixture.Git(fixture.Main, null, "branch", "--show-current") == "topic" &&
            fixture.Git(fixture.Main, null, "status", "--porcelain") == "" &&
            fixture.Git(fixture.Main, null, "stash", "list") == "stash@{0}: On main: Before switching to topic" &&
            shell.Operations.Notice == "Switched to topic · changes stashed");
        Verify("on topic the row counts the stash without a caption", stashes.Count == 1 && !stashes.HasRowCaption &&
            window.Sidebar.StashRow.IsEffectivelyVisible);

        // ---- switching back: no prompt (clean), the reminder shows, nothing is applied
        SwitchTo(window, "main", expectDialog: false);
        WaitIdle(shell);
        Verify("switching back shows “1 from this branch” and applies nothing", shell.Dialogs.Current == null &&
            fixture.Git(fixture.Main, null, "branch", "--show-current") == "main" && stashes.RowCaption == "1 from this branch" &&
            fixture.Git(fixture.Main, null, "status", "--porcelain") == "");

        // ---- Bring changes: a change that does not conflict goes along
        fixture.Write("notes.txt", "Bring me along.\n");
        window.Controller.Refresh();
        WaitIdle(shell);
        SwitchTo(window, "topic");
        Click(window, window.DialogLayer.GetVisualDescendants().OfType<Button>().First(button => button.Name == "SecondaryButton"));
        WaitIdle(shell);
        Verify("Bring changes switches with the change", fixture.Git(fixture.Main, null, "branch", "--show-current") == "topic" &&
            fixture.Git(fixture.Main, null, "status", "--porcelain") == "?? notes.txt" && stashes.Count == 1 &&
            shell.Operations.Notice == "Switched to topic");

        // ---- Bring changes Git refuses: its files, and the offer to stash
        AppIdle.Wait(window, fixture.Main);
        fixture.Git(fixture.Main, null, "switch", "--quiet", "main");
        fixture.Write("docs/guide.md", "# Guide\n\nWater the trees at noon.\n");
        window.Controller.Refresh();
        WaitIdle(shell);
        SwitchTo(window, "topic");
        (shell.Dialogs.Current as SwitchWithChangesDialog)?.AcceptSecondary();
        Pump(() => shell.Dialogs.Current is ConfirmationDialog { Title: "Git did not switch to topic" }, 15_000);
        var offer = shell.Dialogs.Current as ConfirmationDialog;
        Verify("a refused switch names the files and offers Stash and switch", offer is { Target: "docs/guide.md", PrimaryText: "Stash and switch" } &&
            fixture.Git(fixture.Main, null, "branch", "--show-current") == "main");
        Press(window, Key.Escape);
        Pump(() => shell.Dialogs.Current == null, 1_000);
        Verify("Esc keeps the checkout as it was", fixture.Git(fixture.Main, null, "branch", "--show-current") == "main" &&
            fixture.Git(fixture.Main, null, "status", "--porcelain").Contains("docs/guide.md", StringComparison.Ordinal));

        // ---- Cancel
        SwitchTo(window, "topic");
        Press(window, Key.Escape);
        Pump(() => shell.Dialogs.Current == null, 1_000);
        WaitIdle(shell);
        Verify("Cancel switches nothing and stashes nothing", fixture.Git(fixture.Main, null, "branch", "--show-current") == "main" &&
            stashes.Count == 1);

        window.Controller.Close();
        Pump(() => window.Controller.Session == null, 5_000);
    }

    /// <summary>The checkout's state, for a failing check's output.</summary>
    internal static void Describe(StashFixture fixture, Workspace.Shell.ShellViewModel shell) =>
        Console.WriteLine($"      branch {fixture.Git(fixture.Main, null, "branch", "--show-current")}; status [{fixture.Git(fixture.Main, null, "status", "--porcelain")}]; " +
                          $"stashes [{fixture.Git(fixture.Main, null, "stash", "list")}]; notice {shell.Operations.Notice}; error {shell.Operations.Error?.Details}; " +
                          $"dialog {shell.Dialogs.Current?.Title}");

    /// <summary>Ctrl+Shift+B, type the branch, Enter; waits for the switch dialog (or the switch).</summary>
    private static void SwitchTo(MainWindow window, string branch, bool expectDialog = true)
    {
        var branches = window.Shell.Title.Branches;
        Press(window, Key.B, RawInputModifiers.Control | RawInputModifiers.Shift);
        Pump(() => branches.IsOpen && branches.Items.Count > 1 && !branches.IsLoading, 10_000);
        window.KeyTextInput(branch);
        Pump(() => branches.Highlighted?.Key == branch, 2_000);
        Press(window, Key.Enter);
        if (expectDialog)
            Pump(() => window.Shell.Dialogs.Current is SwitchWithChangesDialog && Focused(window) is Button, 5_000);
        Pump(() => false, 100);
    }

    // ------------------------------------------------------------------ input

    private static object? Focused(TopLevel top) => top.FocusManager?.GetFocusedElement();

    private static void WaitIdle(Workspace.Shell.ShellViewModel shell)
    {
        Pump(() => false, 50);
        Pump(() => !shell.Operations.IsBusy, 30_000);
        Pump(() => false, 150);
    }

    private static void Click(Window window, Control target)
    {
        var point = target.TranslatePoint(new Point(target.Bounds.Width / 2, target.Bounds.Height / 2), window) ?? default;
        window.MouseMove(point);
        window.MouseDown(point, MouseButton.Left);
        window.MouseUp(point, MouseButton.Left);
        Pump(() => false, 60);
    }

    private static void Press(Window window, Key key, RawInputModifiers modifiers = RawInputModifiers.None)
    {
        window.KeyPress(key, modifiers, PhysicalKey.None, null);
        window.KeyRelease(key, modifiers, PhysicalKey.None, null);
        Pump(() => false, 40);
    }

    private static void Pump(Func<bool> done, int timeoutMs) => ChangesShots.Pump(done, timeoutMs);
}
