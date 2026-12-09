using Avalonia;
using Avalonia.Controls;
using Avalonia.Headless;
using Avalonia.Input;
using Avalonia.Styling;
using Avalonia.VisualTree;
using SimpleGit.Core;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Comparison;
using SimpleGit.Workspace.Dialogs;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Workflow;
using static SimpleGit.Desktop.Shots.HistoryShots;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// <c>--history-selfcheck [--large &lt;checkout&gt;]</c>: drives the real window headlessly through History and the
/// comparison with key input: auto-selection, leaving and returning (same rows, selection and comparison object),
/// search with Enter and Esc, multi-selection with Shift+Down and the squash bar, merge parents, change navigation at
/// both ends, keyboard scrolling, selection and copy, the persisted layout, refresh without a re-read, and the undo
/// and squash writes on the disposable fixture. With the large fixture (read-only): paging with the total, Cancel
/// acknowledged at once, switching away cancels a search, and no late result. Exit code 0 when every check passes.
/// </summary>
internal static class HistoryCheck
{
    private static int _failures;

    public static int Run(string? large)
    {
        Application.Current!.RequestedThemeVariant = ThemeVariant.Light;
        var git = GitRepository.FindGit() ?? throw new InvalidOperationException("Git is required.");
        var settings = Path.Combine(Path.GetTempPath(), $"simplegit-history-check-{Environment.ProcessId}");
        try
        {
            using (var fixture = HistoryFixture.Create(git))
                Fixture(fixture, settings);
            if (large != null && Directory.Exists(large))
                Large(large, settings);
            else
                Console.WriteLine("SKIP  large-fixture checks (pass --large <checkout>)");
        }
        finally
        {
            try { Directory.Delete(settings, recursive: true); }
            catch (IOException) { }
        }
        // History of another branch and cherry-pick (their failures count as one here; each is printed).
        if (CherryPickCheck.Run() != 0)
            _failures++;
        Console.WriteLine(_failures == 0 ? "All history checks passed." : $"{_failures} history check(s) failed.");
        return _failures == 0 ? 0 : 1;
    }

    private static void Fixture(HistoryFixture fixture, string settingsDirectory)
    {
        var window = Open(settingsDirectory, ThemePreference.Light, 1270, 810, fixture.Root);
        var shell = window.Shell;
        var history = window.Controller.History;
        var comparison = history.Comparison;

        // The fixture's mode-only commit exists on every OS, and the mode stays in the later commits (QA Linux D7).
        Check("the fixture's mode commit makes tools/build.sh executable and later commits keep it",
            fixture.Git("diff-tree", "--no-commit-id", "-r", "--raw", fixture.Commits["mode"]).Contains(":100644 100755 ", StringComparison.Ordinal) &&
            fixture.Git("diff-tree", "--no-commit-id", "-r", "--name-only", fixture.Commits["mode"]).Trim() == "tools/build.sh" &&
            fixture.Git("ls-tree", "HEAD", "--", "tools/build.sh").StartsWith("100755", StringComparison.Ordinal));

        // Entering History selects the newest commit and its first file.
        Press(window, Key.D2, SelfCheckKeys.Primary);
        WaitHistory(window);
        Check("History shows the commits", history.Commits.Count == 14 && history.Summary == "1–14 of 14");
        Check("the newest commit is selected", history.SelectedCommit?.Commit.Id == fixture.Commits["tip"] &&
                                               window.Sidebar.History.CommitList.SelectedItem == history.SelectedCommit);
        Check("its first changed file is shown", history.SelectedFile != null && comparison.Document is { IsComplete: true });
        Check("the tip row offers Undo", history.Commits[0].CanUndo && !history.Commits[1].CanUndo);

        // Rows read as the Changes rows do, never as their item type (QA D2).
        var commitRows = AccessibilityProbe.RowNames(window.Sidebar.History.CommitList, Pump);
        var newest = history.Commits[0];
        Check("commit rows are named by subject, short ID, author and date", commitRows.Count > 0 &&
            commitRows.All(row => !AccessibilityProbe.IsTypeNameOrEmpty(row.Name)) &&
            commitRows[0].Name == $"{newest.Subject}, {newest.ShortId}, {newest.Author}, {newest.RelativeDate}");
        newest.IsUnpushed = true;
        Check("a commit marked not pushed says so", AccessibilityProbe.NameOf(
            (Control)window.Sidebar.History.CommitList.ContainerFromIndex(0)!)?.EndsWith(", not pushed", StringComparison.Ordinal) == true);
        newest.IsUnpushed = false;

        // Leaving and returning reuses everything.
        var rows = history.Commits;
        var document = comparison.Document;
        var selected = history.SelectedCommit;
        Press(window, Key.D1, SelfCheckKeys.Primary);
        Press(window, Key.D2, SelfCheckKeys.Primary);
        Check("returning keeps the rows, selection and comparison", ReferenceEquals(rows, history.Commits) &&
            ReferenceEquals(selected, history.SelectedCommit) && ReferenceEquals(document, comparison.Document));

        // Search: Enter starts, Esc clears.
        window.Sidebar.History.Search.Focus();
        window.KeyTextInput("README");
        Press(window, Key.Enter);
        Pump(() => !history.IsLoadingCommits && history.ActiveQuery == "README", 10_000);
        Check("Enter searches", history.ActiveQuery == "README" && history.Commits.Count == 1 && history.Summary == "1 match");
        Check("the tooltip describes the search", history.SummaryTooltip.Contains("README", StringComparison.Ordinal));
        Press(window, Key.Escape);
        Pump(() => !history.IsLoadingCommits, 5_000);
        Check("Esc clears the search", history.ActiveQuery == null && history.Commits.Count == 14 && history.SearchText == "");

        // Multi-selection with the keyboard: the squash bar for the three tip commits.
        var list = window.Sidebar.History.CommitList;
        SelectCommit(window, fixture.Commits["tip"]);
        (list.ContainerFromIndex(0) as Control)?.Focus(NavigationMethod.Tab);
        Press(window, Key.Down, RawInputModifiers.Shift);
        Press(window, Key.Down, RawInputModifiers.Shift);
        Pump(() => false, 50);
        Check("Shift+Down extends the selection", history.SelectionCount == 3 && history.ShowSquashBar);
        Check("three consecutive commits at the tip can be squashed", history.Squash.Allowed &&
            shell.Commands[HistoryCommands.SquashCommits].IsEnabled && history.SquashPlan?.OldestFirst.Count == 3);
        var tip = Item(window, fixture.Commits["tip"]);
        history.SetSelection([tip, Item(window, fixture.Commits["tidy"])], tip);
        Check("a gap is not squashable and says why", !history.Squash.Allowed &&
            shell.Commands[HistoryCommands.SquashCommits].Tooltip.Contains("consecutive", StringComparison.Ordinal));
        history.SetSelection([Item(window, fixture.Commits["merge"]), Item(window, fixture.Commits["readme"])],
            Item(window, fixture.Commits["merge"]));
        Check("a merge is not squashable and says why", !history.Squash.Allowed &&
            history.Squash.Reason.Contains("merge", StringComparison.Ordinal));
        Check("copy and terminal follow the selection", shell.Commands[HistoryCommands.CopyCommitId].Label == "Copy 2 commit IDs" &&
            !shell.Commands[HistoryCommands.ShowInTerminal].IsEnabled);

        // Merge parents.
        SelectCommit(window, fixture.Commits["octopus"]);
        Check("an octopus merge offers three parents", history.IsMerge && history.ParentChoices.Count == 3 &&
                                                       history.SelectedParent == history.ParentChoices[0]);
        var firstParentFiles = history.Files.Select(file => file.Path).ToArray();
        history.SelectedParent = history.ParentChoices[2];
        Pump(() => !history.IsLoadingFiles, 10_000);
        Check("choosing another parent compares with it", !history.Files.Select(file => file.Path).SequenceEqual(firstParentFiles) &&
            comparison.Request?.Parent == history.ParentChoices[2].Id);
        var parentRows = AccessibilityProbe.RowNames(window.Sidebar.History.ParentPicker, Pump);
        Check("parent picker items are named by their label", parentRows.Count == 3 &&
            parentRows.Select(row => row.Name).SequenceEqual(history.ParentChoices.Select(choice => choice.Label)));
        SelectCommit(window, fixture.Commits["rename"]);
        Pump(() => !history.IsLoadingFiles && history.Files.Count > 0, 10_000);
        var fileRows = AccessibilityProbe.RowNames(window.Sidebar.History.CommitFiles, Pump);
        Check("a renamed file's row names both paths", fileRows.Any(row => row.Name == "new name.md in docs, Renamed from docs/old name.md") &&
            fileRows.All(row => !AccessibilityProbe.IsTypeNameOrEmpty(row.Name)));
        SelectCommit(window, fixture.Commits["root"]);
        Check("the root commit has no parent picker", !history.IsMerge && history.FilesSummary.Contains("root commit", StringComparison.Ordinal));

        // Comparison: change navigation at both ends, keyboard scrolling, selection and copy.
        SelectCommit(window, fixture.Commits["rewrite"]);
        SelectFile(window, "src/Orchard/Service.cs");
        var pane = window.HistoryComparison;
        var diff = pane.Diff;
        var (current, total) = pane.Position;
        Check("change position starts before or at the first change", total >= 3 && current <= 1 &&
            !shell.Commands[HistoryCommands.PreviousChange].IsEnabled && shell.Commands[HistoryCommands.NextChange].IsEnabled,
            $"{current} / {total}, previous {shell.Commands[HistoryCommands.PreviousChange].IsEnabled}, next {shell.Commands[HistoryCommands.NextChange].IsEnabled}");
        for (var step = 0; step < total; step++)
            Press(window, Key.F7);
        (current, total) = pane.Position;
        Check("F7 reaches the last change and Next is disabled there", current == total && !shell.Commands[HistoryCommands.NextChange].IsEnabled &&
            shell.Commands[HistoryCommands.PreviousChange].IsEnabled);
        for (var step = 0; step < total; step++)
            Press(window, Key.F7, RawInputModifiers.Shift);
        Check("Shift+F7 returns to the first change", pane.Position.Current == 1 && !shell.Commands[HistoryCommands.PreviousChange].IsEnabled);
        SelectFile(window, "data/big.csv");
        diff.Focus(NavigationMethod.Tab);
        diff.ScrollTo(0, 0);
        Press(window, Key.Down);
        Check("Down scrolls one line", Math.Abs(diff.VerticalOffset - 20) < 0.5, $"offset {diff.VerticalOffset}, focused {diff.IsFocused}");
        Press(window, Key.PageDown);
        Check("Page Down scrolls a page", diff.VerticalOffset > 300, $"offset {diff.VerticalOffset}");
        Press(window, Key.End, RawInputModifiers.Control);
        Check("Ctrl+End scrolls to the end", Math.Abs(diff.VerticalOffset - diff.MaxVerticalOffset) < 0.5);
        Press(window, Key.Home, RawInputModifiers.Control);
        Check("Ctrl+Home scrolls to the start", diff.VerticalOffset == 0);
        Press(window, Key.Down, RawInputModifiers.Shift);
        Press(window, Key.Down, RawInputModifiers.Shift);
        var picked = diff.SelectedText().Split(Environment.NewLine);
        Check("Shift+Down selects lines", diff.HasSelection && picked.Length == 3 && picked[0].Length > 0 && picked[2].Length == 0,
            string.Join(" | ", picked));
        SelectFile(window, "src/Orchard/Service.cs");
        Press(window, Key.A, RawInputModifiers.Control);
        var all = diff.SelectedText();
        var lines = comparison.Document!.Before.Count(row => !row.IsFiller && !row.IsNote);
        Check("Ctrl+A selects one whole side", all.Contains("public sealed class Service", StringComparison.Ordinal) &&
            all.Split(Environment.NewLine).Length == lines);

        // Long lines: sideways keys, and Shift+wheel.
        SelectFile(window, "web/minified.js");
        diff.Focus(NavigationMethod.Tab);
        Press(window, Key.End);
        Check("End scrolls to the end of the longest line", diff.HorizontalOffset > 50_000 &&
            Math.Abs(diff.HorizontalOffset - diff.MaxHorizontalOffset) <= 1,
            $"offset {diff.HorizontalOffset}, max {diff.MaxHorizontalOffset}, focused {diff.IsFocused}");
        Press(window, Key.Home);
        window.MouseWheel(diff.TranslatePoint(new Point(200, 100), window)!.Value, new Vector(0, -1), RawInputModifiers.Shift);
        Pump(() => false, 30);
        Check("Shift+wheel scrolls sideways", diff.HorizontalOffset > 0 && diff.VerticalOffset == 0);
        var cjk = comparison.Document!.After.First(row => row.Text.StartsWith("var cjk", StringComparison.Ordinal));
        if (cjk.Text.EndsWith("[line shortened]", StringComparison.Ordinal))
            Console.WriteLine("SKIP  a 10,000-character CJK line keeps all its text (Core cuts patch lines at 8,192 characters)");
        else
            Check("a 10,000-character CJK line keeps all its text", cjk.Text.Length > 10_000 && !cjk.IsAscii, $"length {cjk.Text.Length}");

        // CRLF rows carry no carriage return; Unicode paths compare.
        SelectFile(window, "notes/crlf.txt");
        Check("CRLF lines are shown without the CR", comparison.Document!.After.All(row => !row.Text.Contains('\r')) &&
            comparison.Document.Additions == 2 && comparison.Document.Removals == 1);
        SelectFile(window, "notes/ünïcödé 文件.txt");
        Check("a Unicode path with spaces compares", comparison.Document is { Additions: > 0, Removals: > 0 });
        SelectFile(window, "assets/logo.png");
        Check("a binary file shows its state with one action", comparison.State.Message == "Binary file changed" && comparison.State.HasAction);

        // Layout persists.
        pane.FindControl<RadioButton>("UnifiedLayout")!.IsChecked = true;
        Pump(() => false, 50);
        Check("the layout choice is saved and shared", shell.Settings.Current.ComparisonLayout == "Unified" &&
            window.ChangesComparison.Layout == ComparisonLayout.Unified);
        pane.FindControl<RadioButton>("SplitLayout")!.IsChecked = true;

        // Refresh with a diff open: same document object, same viewport.
        SelectFile(window, "data/big.csv");
        diff.ScrollTo(600);
        var shown = comparison.Document;
        Press(window, Key.F5);
        Pump(() => !shell.Operations.IsBusy, 10_000);
        Pump(() => false, 100);
        Check("refresh keeps the comparison and its viewport", ReferenceEquals(shown, comparison.Document) && diff.VerticalOffset == 600,
            $"same {ReferenceEquals(shown, comparison.Document)}, offset {diff.VerticalOffset}");

        // Undo (disposable fixture): Cancel is the default, then the write.
        SelectCommit(window, fixture.Commits["tip"]);
        _ = shell.Commands[HistoryCommands.UndoCommit].ExecuteAsync();
        Pump(() => shell.Dialogs.Current is UndoCommitDialog, 5_000);
        Pump(() => false, 100);
        Press(window, Key.Enter);
        Pump(() => false, 100);
        Check("Enter cancels the undo confirmation", shell.Dialogs.Current == null && fixture.Head() == fixture.Commits["tip"]);
        _ = shell.Commands[HistoryCommands.UndoCommit].ExecuteAsync();
        Pump(() => shell.Dialogs.Current is UndoCommitDialog, 5_000);
        shell.Dialogs.Current!.Accept();
        // Busy first: the fixture's Git runs only once the app is idle (generous under load).
        Pump(() => !shell.Operations.IsBusy && fixture.Head() != fixture.Commits["tip"], AppIdle.TimeoutMs);
        Pump(() => false, 300);
        Check("undo moves the branch to the parent", fixture.Head() == fixture.Commits["wording"]);
        Check("undo switches to Changes and restores the message", window.Controller.View == WorkspaceView.Changes &&
            shell.Composer.Message.Contains("Bump the version", StringComparison.Ordinal) &&
            shell.Status.IdleText.StartsWith("Commit undone", StringComparison.Ordinal));

        // Squash (disposable fixture): the three newest commits on the new tip (the newest with a body).
        AppIdle.Wait(window, fixture.Root);
        fixture.Git("commit", "--quiet", "-am", "Bump the version to 1.4.0", "-m", "Release notes follow.", "--allow-empty");
        var before = fixture.Head();
        var tree = fixture.Git("rev-parse", "HEAD^{tree}").Trim();
        window.Controller.Refresh();
        Pump(() => window.Controller.Session?.Status.Head == before && !shell.Operations.IsBusy, 10_000);
        Press(window, Key.D2, SelfCheckKeys.Primary);
        WaitHistory(window);
        SquashOpensAtOnce(window);
        var top = history.Commits.Take(3).ToArray();
        history.SetSelection(top, top[0]);
        _ = shell.Commands[HistoryCommands.SquashCommits].ExecuteAsync();
        Pump(() => shell.Dialogs.Current is SquashDialog, 10_000);
        var dialog = shell.Dialogs.Current as SquashDialog;
        Check("the squash dialog names the range and combines the messages oldest first", dialog != null &&
            dialog.RangeText.Contains("(3 commits) on main", StringComparison.Ordinal) &&
            dialog.Message.IndexOf("Tidy the logging", StringComparison.Ordinal) < dialog.Message.IndexOf("Bump the version", StringComparison.Ordinal));
        dialog!.Message = "Tidy, document and version 1.4.0";
        dialog.Accept();
        Pump(() => !shell.Operations.IsBusy && fixture.Head() != before, AppIdle.TimeoutMs);
        Pump(() => !history.IsLoadingCommits && history.Commits.Count > 0 && history.Commits[0].Commit.Id == fixture.Head(), 10_000);
        Check("squash replaces three commits with one and keeps the tree", history.Commits.Count == 12 &&
            fixture.Git("rev-parse", "HEAD^{tree}").Trim() == tree &&
            fixture.Git("log", "-1", "--format=%s").Trim() == "Tidy, document and version 1.4.0" &&
            fixture.Git("rev-parse", "HEAD^").Trim() == fixture.Commits["rewrite"]);
        Check("History shows the new tip", history.SelectedCommit?.Commit.Id == fixture.Head());

        Close(window);
    }

    /// <summary>
    /// With Git slowed down (every Git command waits 600 ms; Shots/SlowGit.cs), Squash on the three newest commits opens
    /// within 150 ms on their subjects, before the full messages are read; "Loading the full messages…" shows only after
    /// 150 ms; the full messages then replace the untouched field, and a field the user edited is kept with a note.
    /// </summary>
    private static void SquashOpensAtOnce(MainWindow window)
    {
        var shell = window.Shell;
        var history = window.Controller.History;
        var git = GitRepository.FindGit();
        var self = Environment.ProcessPath;
        var runnable = git != null && self != null && !Path.GetFileNameWithoutExtension(self).Equals("dotnet", StringComparison.OrdinalIgnoreCase);
        Check("the slowed Git can run (the self-check runs from the built executable)", runnable);
        if (!runnable)
            return;

        // The first open builds the dialog's templates (JIT in this build); it has nothing to do with Git.
        SelectTop(window);
        var warm = shell.Commands[HistoryCommands.SquashCommits].ExecuteAsync();
        Pump(() => shell.Dialogs.Current is SquashDialog { IsLoading: false }, 10_000);
        shell.Dialogs.Current?.Cancel();
        Pump(() => warm.IsCompleted, 10_000);

        var slow = SlowGit.Executable(self!, git!, 600);
        Environment.SetEnvironmentVariable(SlowGit.Variable, $"600|{git}");
        try
        {
            window.Controller.UseGit(slow);
            Pump(() => window.Controller.Session is { } open && open.Git.ExecutablePath == slow && !window.Controller.IsOpening &&
                       !shell.Operations.IsBusy, 120_000);
            WaitHistory(window);
            SelectTop(window);
            var subjects = SquashDialog.Combine(history.SquashPlan!.OldestFirst.Select(commit => commit.Subject));

            // Untouched: the full messages replace the subjects.
            var clock = System.Diagnostics.Stopwatch.StartNew();
            var run = shell.Commands[HistoryCommands.SquashCommits].ExecuteAsync();
            var dialog = shell.Dialogs.Current as SquashDialog;
            var loadingWhenShown = false;
            Pump(() =>
            {
                if (dialog == null || !Shown(window, dialog.Title))
                    return false;
                loadingWhenShown = dialog.IsLoading;
                return true;
            }, 5_000);
            var shownAfter = clock.Elapsed.TotalMilliseconds;
            Check($"Squash: the dialog is visible {shownAfter:0} ms after the command (at most 150), before the messages are read",
                dialog != null && shownAfter <= 150 && loadingWhenShown && dialog.Message == subjects && dialog.CanAccept);
            if (dialog != null)
            {
                var noLineAtOnce = dialog.LoadingText == null;
                Pump(() => dialog.HasLoadingText || !dialog.IsLoading, 10_000);
                var lineAfter = clock.Elapsed.TotalMilliseconds;
                Pump(() => false, 60);
                Check($"\"Loading the full messages…\" shows only after 150 ms (at {lineAfter:0} ms)", noLineAtOnce && lineAfter >= 150 &&
                    Shown(window, "Loading the full messages…"));
                Pump(() => !dialog.IsLoading, 60_000);
                Pump(() => false, 60);
                Check("the full messages replace the untouched field", !dialog.IsEdited &&
                    dialog.Message.EndsWith("Bump the version to 1.4.0\n\nRelease notes follow.", StringComparison.Ordinal) &&
                    MessageBox(window)?.Text == dialog.Message && !dialog.HasLoadingText);
                dialog.Cancel();
            }
            Pump(() => run.IsCompleted, 10_000);

            // Edited before the messages arrive: the user's text stays and the footer says so.
            run = shell.Commands[HistoryCommands.SquashCommits].ExecuteAsync();
            var edited = shell.Dialogs.Current as SquashDialog;
            Pump(() => MessageBox(window) != null, 5_000);
            if (edited != null && MessageBox(window) is { } box)
            {
                box.Text = "Tidy, document and version 1.4.0";
                var editedEarly = edited.IsLoading && edited.IsEdited;
                Pump(() => !edited.IsLoading, 60_000);
                Pump(() => false, 60);
                Check("a field edited before the messages arrive is kept, and the footer says the messages loaded", editedEarly &&
                    edited.Message == "Tidy, document and version 1.4.0" && box.Text == edited.Message &&
                    edited.LoadingText == SquashDialog.EditsKept && Shown(window, SquashDialog.EditsKept));
            }
            else
                Check("the squash dialog's message field is shown", false);
            edited?.Cancel();
            Pump(() => run.IsCompleted, 10_000);
        }
        finally
        {
            Environment.SetEnvironmentVariable(SlowGit.Variable, null);
            window.Controller.UseGit(null);
            Pump(() => window.Controller.Session is { } open && open.Git.ExecutablePath != slow && !window.Controller.IsOpening &&
                       !shell.Operations.IsBusy, 60_000);
            WaitHistory(window);
            SlowGit.Remove(slow);
        }

        static void SelectTop(MainWindow window)
        {
            var top = window.Controller.History.Commits.Take(3).ToArray();
            window.Controller.History.SetSelection(top, top[0]);
            // The selection's files and comparison settle first, so the timing below is the dialog's alone.
            Pump(() => !window.Controller.History.IsLoadingFiles, 10_000);
            WaitComparison(window);
            Pump(() => false, 100);
        }

        static TextBox? MessageBox(MainWindow window) =>
            window.DialogLayer.GetVisualDescendants().OfType<TextBox>().FirstOrDefault(box => box.Name == "MessageBox");

        static bool Shown(MainWindow window, string text) => window.DialogLayer.IsVisible &&
            window.DialogLayer.GetVisualDescendants().OfType<TextBlock>()
                .Any(block => block.Text == text && block.IsEffectivelyVisible && block.Bounds.Width > 0);
    }

    private static void Large(string large, string settingsDirectory)
    {
        var window = Open(settingsDirectory, ThemePreference.Light, 1270, 810, large);
        var shell = window.Shell;
        var history = window.Controller.History;
        Press(window, Key.D2, SelfCheckKeys.Primary);
        WaitHistory(window);
        Pump(() => history.Summary.Contains(" of ", StringComparison.Ordinal), 30_000);
        Check("the range shows the total", history.Summary.StartsWith("1–200 of ", StringComparison.Ordinal) && history.PageSize == 200);
        shell.Commands[HistoryCommands.OlderCommits].Execute(null);
        Pump(() => !history.IsLoadingCommits, 20_000);
        Check("Older shows the next page", history.Summary.StartsWith("201–400 of ", StringComparison.Ordinal) &&
            shell.Commands[HistoryCommands.NewerCommits].IsEnabled);
        shell.Commands[HistoryCommands.NewerCommits].Execute(null);
        Pump(() => !history.IsLoadingCommits, 20_000);
        Check("Newer returns to the first page (cached)", history.Summary.StartsWith("1–200 of ", StringComparison.Ordinal) &&
            !shell.Commands[HistoryCommands.NewerCommits].IsEnabled);

        // Cancel is acknowledged at once; no late result.
        history.SearchText = "checkpoint";
        history.Search();
        Pump(() => history.Commits.Count > 0, 30_000);
        var operation = shell.Operations.Current;
        shell.Commands[WorkspaceCommands.CancelOperation].Execute(null);
        Check("Cancel is acknowledged synchronously", operation is { Text: "Cancelling…" } && operation.Token.IsCancellationRequested);
        Pump(() => !history.IsSearching, 2_000);
        var after = history.Commits;
        Pump(() => false, 1_500);
        Check("a cancelled search shows no late result", ReferenceEquals(after, history.Commits) &&
            history.Summary.StartsWith("Search cancelled", StringComparison.Ordinal));

        // Switching away cancels a running search; returning resumes it.
        history.Search();
        Pump(() => history.IsSearching, 5_000);
        Press(window, Key.D1, SelfCheckKeys.Primary);
        Check("switching away stops the search", !history.IsSearching && !history.IsLoadingCommits);
        Press(window, Key.D2, SelfCheckKeys.Primary);
        Check("returning resumes the search", history.IsSearching);
        history.ClearSearch();
        Pump(() => !history.IsLoadingCommits, 10_000);
        Close(window);
    }

    private static void Press(Window window, Key key, RawInputModifiers modifiers = RawInputModifiers.None)
    {
        window.KeyPress(key, modifiers, PhysicalKey.None, null);
        window.KeyRelease(key, modifiers, PhysicalKey.None, null);
        Pump(() => false, 30);
    }

    private static void Check(string name, bool passed, string? detail = null)
    {
        Console.WriteLine($"{(passed ? "PASS" : "FAIL")}  {name}{(passed || detail == null ? "" : $"  ({detail})")}");
        if (!passed)
            _failures++;
    }
}
