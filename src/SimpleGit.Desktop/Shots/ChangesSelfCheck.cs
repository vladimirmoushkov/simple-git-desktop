using System.Diagnostics;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Headless;
using Avalonia.Input;
using Avalonia.Styling;
using Avalonia.Threading;
using Avalonia.VisualTree;
using SimpleGit.Core;
using SimpleGit.Desktop.Controls;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Comparison;
using SimpleGit.Workspace.Dialogs;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Settings;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// <c>--selfcheck --area changes [--repo &lt;disposable checkout&gt;]</c>: drives the Changes view headlessly with real key and
/// pointer input against a disposable repository (it stages, unstages, commits and undoes, so it refuses a checkout
/// without the <c>.simplegit-changes-fixture</c> marker from <c>Shots/New-ChangesFixture.ps1</c>). Checks extended selection,
/// row actions, keyboard staging, the selection after writes, refresh with nothing changed, commit and undo, drafts
/// across views and checkouts, the identity picker's persistence, and the expanded editor. Exit code 0 when all pass.
/// </summary>
internal static class ChangesSelfCheck
{
    private static int _failures;

    public static int Run(string? repository)
    {
        if (repository == null || FindMarker(repository) == null)
        {
            Console.Error.WriteLine("--selfcheck --area changes writes to the repository: pass --repo <checkout made by Shots/New-ChangesFixture.ps1>");
            return 2;
        }
        AppBuilder.Configure<App>()
            .UseSkia()
            .UseHarfBuzz()
            .UseHeadless(new AvaloniaHeadlessPlatformOptions { UseHeadlessDrawing = false })
            .WithInterFont()
            .SetupWithoutStarting();
        Application.Current!.RequestedThemeVariant = ThemeVariant.Light;
        var directory = Path.Combine(Path.GetTempPath(), $"simplegit-selfcheck-changes-{Environment.ProcessId}");
        try
        {
            var settings = new SettingsStore(new SettingsLocation(Path.Combine(directory, "settings.json")));
            settings.Load();
            settings.Update(s =>
            {
                s.AuthorProfiles = [new GitIdentity("Robin Check", "robin@example.invalid")];
                s.DefaultAuthorName = "Default Person";
                s.DefaultAuthorEmail = "default@example.invalid";
            });
            var window = new MainWindow(settings, Task.CompletedTask, null, ThemePreference.Light) { Width = 1270, Height = 810 };
            window.Show();
            window.Shell.Start(repository);
            Pump(() => window.Controller.Session != null, 30_000);
            Check("workspace opens", window.Controller.Session != null);
            // Start-up focus (QA Linux D3): a row of the Unstaged list, not the repository chip, and no keyboard ring yet.
            Pump(() => window.FocusManager?.GetFocusedElement() is ListBoxItem, 5_000);
            var startFocus = window.FocusManager?.GetFocusedElement() as ListBoxItem;
            Check("at start-up focus is in the Unstaged list without the keyboard ring", startFocus != null &&
                ReferenceEquals(startFocus.FindAncestorOfType<ListBox>(), window.Sidebar.Changes.UnstagedList) &&
                !startFocus.Classes.Contains(":focus-visible"));
            var splitters = window.GetVisualDescendants().OfType<GridSplitter>().ToList();
            Check("every splitter is named for what it resizes, not “GridSplitter” (QA Linux obs)", splitters.Count >= 2 &&
                splitters.All(splitter => AccessibilityProbe.NameOf(splitter) is { Length: > 0 } name && name != "GridSplitter" &&
                                          name.StartsWith("Resize the ", StringComparison.Ordinal)));
            if (window.Controller.Session == null)
                return 1;
            var shell = window.Shell;
            var changes = shell.Changes;
            var composer = shell.Composer;
            var view = window.Sidebar.Changes;
            Pump(() => changes.Comparison.Document is { Status: not ComparisonStatus.Loading } && composer.HasIdentity, 20_000);
            Pump(() => false, 200);

            // ---- opening selects the first uncommitted file
            Check("opening selects the first unstaged file", ReferenceEquals(changes.Selected, changes.Unstaged.FirstOrDefault()) &&
                changes.Comparison.Request?.Path == changes.Unstaged.FirstOrDefault()?.Path);
            Check("the staged section shows with staged files", view.StagedList.IsEffectivelyVisible && changes.Staged.Count > 0);
            Check("rows are 26 px", Row(view.UnstagedList, 0) is { } firstRow && Math.Abs(firstRow.Bounds.Height - 26) < 0.5);

            // ---- row action only on hover, focus or selection
            var restingRow = Row(view.UnstagedList, 1);
            var selectedRow = Row(view.UnstagedList, 0);
            Check("row action hidden on a resting row", restingRow != null && !RowAction(restingRow).IsVisible);
            Check("row action shown on the selected row", selectedRow != null && RowAction(selectedRow).IsVisible);

            // ---- extended selection: click, Shift+Down, Ctrl+A, Ctrl+click
            Click(window, Row(view.UnstagedList, 0)!);
            Press(window, Key.Down, RawInputModifiers.Shift);
            Press(window, Key.Down, RawInputModifiers.Shift);
            Check("Shift+Down extends the selection", changes.Selection is { Section: ChangeSection.Unstaged, Count: 3 } &&
                ReferenceEquals(changes.Selected, changes.Unstaged[2]));
            Check("the comparison follows the most recently added file", changes.Comparison.Request?.Path == changes.Unstaged[2].Path);
            Check("the context menu counts the selection", shell.Commands[ChangesCommands.StageSelected].Label == "Stage 3 files" &&
                !shell.Commands[ChangesCommands.UnstageSelected].IsVisible);
            RightClick(window, Row(view.UnstagedList, 1)!);
            Check("right-clicking a selected row keeps the multi-selection", changes.Selection.Count == 3);
            var fileMenu = (MenuFlyout)view.UnstagedList.ContextFlyout!;
            // Wait for the condition itself (open and labelled), not for a time.
            bool MenuReady() => fileMenu.IsOpen && fileMenu.Items.OfType<MenuItem>().First().Header as string == "_Stage 3 files";
            Pump(MenuReady, 10_000);
            if (!MenuReady())
                Console.WriteLine($"      menu open {fileMenu.IsOpen}; first item {fileMenu.Items.OfType<MenuItem>().FirstOrDefault()?.Header}; " +
                                  $"selection {changes.Selection.Count} in {changes.Selection.Section}; label {shell.Commands[ChangesCommands.StageSelected].Label}; " +
                                  $"window active {window.IsActive}; rows {view.UnstagedList.ItemCount}");
            Check("the context menu opens with the exact count", MenuReady());
            fileMenu.Hide();
            Pump(() => false, 50);
            RightClick(window, Row(view.UnstagedList, 5)!);
            Check("right-clicking an unselected row selects just that row", changes.Selection.Count == 1 &&
                ReferenceEquals(changes.Selected, changes.Unstaged[5]));
            fileMenu.Hide();
            Pump(() => false, 50);
            Click(window, Row(view.UnstagedList, 0)!);
            Press(window, Key.A, RawInputModifiers.Control);
            Check("Ctrl+A selects every unstaged file", changes.Selection.Count == changes.Unstaged.Count);
            Click(window, Row(view.UnstagedList, 1)!);
            Click(window, Row(view.UnstagedList, 3)!, RawInputModifiers.Control);
            Check("Ctrl+click adds to the selection", changes.Selection.Count == 2);
            Check("selecting in Unstaged clears Staged", view.StagedList.Selection.Count == 0);

            // ---- section menu commands
            shell.Commands[ChangesCommands.InvertSelection].Execute("unstaged");
            Pump(() => false, 50);
            Check("Invert selection", changes.Selection.Count == changes.Unstaged.Count - 2 && view.UnstagedList.Selection.Count == changes.Unstaged.Count - 2);
            shell.Commands[ChangesCommands.ClearSelection].Execute("unstaged");
            Pump(() => false, 50);
            Check("Clear selection", changes.Selection.IsEmpty && view.UnstagedList.Selection.Count == 0);

            // ---- Space stages the focused row and the selection moves to the next file
            Click(window, Row(view.UnstagedList, 0)!);
            var first = changes.Unstaged[0];
            var second = changes.Unstaged[1];
            var stagedBefore = changes.Staged.Count;
            Press(window, Key.Space);
            WaitIdle(shell);
            Check("Space stages the focused file", changes.Staged.Any(item => item.Path == first.Path) &&
                (changes.Unstaged.All(item => item.Path != first.Path) || first.IsModified && changes.Staged.Count > stagedBefore));
            Check("the selection moves to the next file", changes.Selected?.Path == second.Path && !changes.Selected.Staged);
            Check("the comparison follows the new selection", changes.Comparison.Request?.Path == second.Path);
            Check("keyboard focus stays on the list", view.UnstagedList.IsKeyboardFocusWithin);

            // ---- Enter on a staged row unstages it
            var stagedRow = Row(view.StagedList, 0)!;
            var stagedItem = (FileItem)stagedRow.DataContext!;
            Click(window, stagedRow);
            Check("selecting in Staged clears Unstaged", view.UnstagedList.Selection.Count == 0 && changes.Selection.Section == ChangeSection.Staged);
            Press(window, Key.Enter);
            WaitIdle(shell);
            Check("Enter unstages the focused staged file", changes.Staged.All(item => item.Path != stagedItem.Path || item.OldPath != stagedItem.OldPath));

            // ---- refresh with nothing changed changes nothing visible
            Pump(() => changes.Comparison.Document is { Status: not ComparisonStatus.Loading }, 10_000);
            var unstagedList = changes.Unstaged;
            var stagedList = changes.Staged;
            var selection = changes.Selection;
            var document = changes.Comparison.Document;
            var offset = window.ChangesComparison.Diff.VerticalOffset;
            Press(window, Key.F5);
            WaitIdle(shell);
            Pump(() => false, 150);
            Check("F5 keeps the lists", ReferenceEquals(unstagedList, changes.Unstaged) && ReferenceEquals(stagedList, changes.Staged));
            Check("F5 keeps the selection", ReferenceEquals(selection, changes.Selection) || selection.Equals(changes.Selection));
            Check("F5 keeps the comparison and its viewport", ReferenceEquals(document, changes.Comparison.Document) &&
                window.ChangesComparison.Diff.VerticalOffset == offset && !changes.Comparison.State.IsVisible);

            // ---- refresh after an edit re-reads the shown file and keeps its viewport
            if (changes.Unstaged.FirstOrDefault(item => item.Path == "src/app/Large.cs") is { } large)
            {
                changes.Select(large);
                Pump(() => changes.Comparison.Document is { IsComplete: true } loaded && loaded.Request.Path == large.Path, 10_000);
                Pump(() => false, 100);
                var diff = window.ChangesComparison.Diff;
                diff.ScrollTo(300);
                var scrolled = diff.VerticalOffset;
                var shown = changes.Comparison.Document;
                File.AppendAllText(Path.Combine(window.Controller.Session!.CheckoutPath, "src", "app", "Large.cs"), "\n    var extra = 1;\n");
                Press(window, Key.F5);
                WaitIdle(shell);
                Pump(() => changes.Comparison.Document is { IsComplete: true } reread && !ReferenceEquals(reread, shown), 10_000);
                // The viewport is restored a layout pass after the new document arrives: wait for it (a fixed 100 ms was
                // not always enough on the Linux runner).
                Pump(() => Math.Abs(diff.VerticalOffset - scrolled) < 1, 2_000);
                var kept = scrolled > 0 && !ReferenceEquals(shown, changes.Comparison.Document) && Math.Abs(diff.VerticalOffset - scrolled) < 1 &&
                           changes.Selected?.Path == large.Path;
                Check("F5 after an edit re-reads the file and keeps its viewport", kept);
                if (!kept)
                    Console.WriteLine($"      scrolled={scrolled} now={diff.VerticalOffset} reread={!ReferenceEquals(shown, changes.Comparison.Document)} " +
                                      $"selected={changes.Selected?.Path}");
            }
            else
                Check("the fixture has src/app/Large.cs", false);

            // ---- the same on a slow machine, made deterministic: the re-read's first rows stop short of the viewport
            SlowRereadKeepsViewport();

            // ---- render-pass safety: refresh a scrolled document 200 times while its viewport restore is pending
            // (packaging saw "Visual was invalidated during the render pass" when the render pass raised ViewportChanged).
            if (changes.Selected?.Path == "src/app/Large.cs")
            {
                var diff = window.ChangesComparison.Diff;
                var file = Path.Combine(window.Controller.Session!.CheckoutPath, "src", "app", "Large.cs");
                var original = File.ReadAllText(file);
                Exception? failure = null;
                var rounds = 0;
                // Any event from the diff view while it renders breaks the rule, whether or not Avalonia notices.
                var duringRender = 0;
                void Observe() { if (diff.IsInRenderPass) duringRender++; }
                Action viewportObserver = Observe, selectionObserver = Observe;
                Action<DiffView.RenderedRows> rowsObserver = _ => Observe();
                diff.ViewportChanged += viewportObserver;
                diff.SelectionChanged += selectionObserver;
                diff.FirstRowsRendered += rowsObserver;
                diff.CompleteRendered += rowsObserver;
                try
                {
                    for (; rounds < 200; rounds++)
                    {
                        diff.ScrollTo(200 + rounds % 7 * 40);
                        var before = changes.Comparison.Document;
                        WriteRetrying(file, original + Environment.NewLine + $"    var round{rounds} = {rounds};" + Environment.NewLine);
                        window.Controller.Refresh(background: true);
                        // Render frames while the re-read streams in: the restore is pending until its line arrives.
                        Pump(() => !ReferenceEquals(before, changes.Comparison.Document), 10_000);
                        Pump(() => false, 10);
                    }
                    WaitIdle(shell);
                }
                catch (Exception ex)
                {
                    failure = ex;
                }
                finally
                {
                    WriteRetrying(file, original);
                    diff.ViewportChanged -= viewportObserver;
                    diff.SelectionChanged -= selectionObserver;
                    diff.FirstRowsRendered -= rowsObserver;
                    diff.CompleteRendered -= rowsObserver;
                }
                Check($"200 refreshes with a pending viewport restore render without an exception ({rounds} done)",
                    failure == null && rounds == 200);
                Check($"the diff view raises no event inside its render pass ({duringRender} raised)", duringRender == 0);
                if (failure != null)
                    Console.WriteLine($"      {failure.GetType().Name}: {failure.Message}");
                window.Controller.Refresh();
                WaitIdle(shell);
            }

            // ---- drafts survive view switches and checkout switches
            composer.Message = "Draft kept across views";
            Press(window, Key.D2, SelfCheckKeys.Primary);
            Press(window, Key.D1, SelfCheckKeys.Primary);
            Check("the draft survives a view switch", composer.Message == "Draft kept across views");
            var main = window.Controller.Session!.CheckoutPath;
            // The fixture's linked worktree sits beside the main checkout (a .git file, not a folder).
            var linked = Directory.GetDirectories(Path.GetDirectoryName(main)!)
                .FirstOrDefault(path => !PathKeys.Same(path, main) && File.Exists(Path.Combine(path, ".git")));
            Check("the fixture has a linked worktree", linked != null);
            if (linked != null)
            {
                window.Controller.Open(linked);
                Pump(() => PathKeys.Same(window.Controller.Session?.CheckoutPath, linked), 30_000);
                Check("another checkout has its own draft", composer.Message == "");
                Pump(() => window.Controller.History.SelectedFile != null, 10_000);
                Check("a clean checkout shows the first file of its tip commit (History)", window.Controller.View == WorkspaceView.History &&
                    window.Controller.History.SelectedCommit != null && window.Controller.History.SelectedFile != null);
                composer.Message = "Draft of the linked worktree";
                window.Controller.Open(main);
                Pump(() => PathKeys.Same(window.Controller.Session?.CheckoutPath, main), 30_000);
                Press(window, Key.D1, SelfCheckKeys.Primary);
                Pump(() => false, 100);
                Check("the draft returns with its checkout", composer.Message == "Draft kept across views");
            }
            composer.Drafts.Flush();
            Check("drafts are written to disk", composer.Drafts.File is { } draftsFile && File.ReadAllText(draftsFile).Contains("Draft kept across views"));

            // ---- identity picker: explicit profile, App default following the default, Automatic
            var session = window.Controller.Session!;
            var robin = composer.IdentityOptions.First(option => option.Label == "Robin Check");
            composer.Choose(robin.Choice!);
            Check("an explicit identity is used and saved for the repository", composer.IdentityName == "Robin Check" &&
                settings.Current.AuthorByRepository.ContainsKey(PathKeys.Normalize(session.Location.CommonDirectory)));
            composer.Choose(RepositoryIdentityChoice.AppDefault);
            settings.Update(s => s.DefaultAuthorName = "Default Renamed");
            Pump(() => false, 50);
            Check("App default follows a later default change (inconsistency 16)", composer.IdentityName == "Default Renamed" &&
                !settings.Current.AuthorByRepository.ContainsKey(PathKeys.Normalize(session.Location.CommonDirectory)));
            composer.Choose(RepositoryIdentityChoice.Automatic);
            Pump(() => composer.HasIdentity, 5_000);
            // R32's rule (the settings feature's CommitIdentities): repository-level Git values win, then the app default, then the global identity.
            Check("Automatic inherits the app default over the global Git identity", composer.IdentityName == "Default Renamed" &&
                composer.Identity.Source == "Inherited app default");
            window.Sidebar.Composer.ShowIdentityPicker();
            Pump(() => false, 150);
            Check("the identity picker opens with Automatic checked", window.Sidebar.Composer.IdentityPicker is { IsOpen: true } picker &&
                picker.Items.OfType<MenuItem>().First().IsChecked);
            window.Sidebar.Composer.IdentityPicker?.Hide();
            Pump(() => false, 50);
            // Keyboard: Enter on the chip opens the picker, arrows move, Enter chooses.
            window.Sidebar.Composer.IdentityChip.Focus(NavigationMethod.Tab);
            Press(window, Key.Enter);
            Pump(() => window.Sidebar.Composer.IdentityPicker?.IsOpen == true, 1_000);
            Pump(() => false, 100);
            Press(window, Key.Down);
            Press(window, Key.Down);
            Press(window, Key.Enter);
            Pump(() => false, 100);
            Check("the identity picker works from the keyboard", window.Sidebar.Composer.IdentityPicker == null &&
                composer.Choice.Mode != RepositoryIdentityMode.Automatic);
            composer.Choose(RepositoryIdentityChoice.Automatic);
            Pump(() => composer.HasIdentity, 5_000);

            // ---- the expanded editor edits the same draft; Preview never rewrites the text
            const string markdown = "Strike ~~this~~ and keep \\*escapes\\*\n\n### Level three\n\n- item";
            composer.Message = markdown;
            _ = shell.Commands[ChangesCommands.ExpandEditor].ExecuteAsync();
            Pump(() => shell.Dialogs.Current is CommitEditorDialog, 2_000);
            var editor = shell.Dialogs.Current as CommitEditorDialog;
            Check("the expanded editor opens with the draft", editor?.Text == markdown);
            if (editor != null)
            {
                editor.IsPreview = true;
                Pump(() => !editor.IsRendering && editor.Preview.Count > 0, 5_000);
                Check("Preview renders strikethrough as strikethrough", editor.Preview.SelectMany(block => block.Runs).Any(run => run.Strike && run.Text == "this"));
                editor.IsPreview = false;
                Pump(() => false, 50);
                Press(window, Key.Escape);
                Pump(() => false, 100);
                Check("Escape closes the editor and keeps the text unchanged", shell.Dialogs.Current == null && composer.Message == markdown);
            }

            // ---- commit (Ctrl+Enter) and the unpushed strip
            composer.Message = "Commit from the self-check";
            Check("Commit is enabled with staged files, a message and an identity", shell.Commands[ChangesCommands.Commit].IsEnabled);
            Pump(() => false, 100);
            var focused = window.Sidebar.Composer.MessageBox.Focus(NavigationMethod.Tab);
            Check("the message field takes focus", focused && window.Sidebar.Composer.MessageBox.IsKeyboardFocusWithin);
            if (!focused)
            {
                var box = window.Sidebar.Composer.MessageBox;
                Console.WriteLine($"      visible={box.IsEffectivelyVisible} enabled={box.IsEffectivelyEnabled} focusable={box.Focusable} " +
                                  $"active={window.IsActive} focus={window.FocusManager?.GetFocusedElement()} dialogLayer={window.DialogLayer.IsVisible}");
            }
            Press(window, Key.Enter, SelfCheckKeys.Primary);
            WaitIdle(shell);
            Pump(() => composer.PendingCommit?.Subject == "Commit from the self-check", 10_000);
            Check("Ctrl+Enter commits and clears the draft", composer.Message == "" && changes.Staged.Count == 0);
            if (composer.Message != "")
                Console.WriteLine($"      message='{composer.Message}' staged={changes.Staged.Count} error={shell.Operations.Error?.Details} " +
                                  $"notice={shell.Operations.Notice} focus={window.FocusManager?.GetFocusedElement()} dialog={shell.Dialogs.Current}");
            Check("the unpushed strip shows the new commit", composer.PendingCommit?.Subject == "Commit from the self-check");
            Check("Commit is disabled with nothing staged", !shell.Commands[ChangesCommands.Commit].IsEnabled &&
                shell.Commands[ChangesCommands.Commit].Tooltip == "Stage the files to commit");
            Check("the Undo tooltip says the changes return to Unstaged", composer.UndoTooltip.Contains("return to Unstaged"));

            // ---- undo: confirmation names the commit, Cancel is the default, changes return to Unstaged
            var undo = shell.Commands[ChangesCommands.UndoLastCommit].ExecuteAsync();
            Pump(() => shell.Dialogs.Current is UndoCommitDialog, 2_000);
            var confirm = shell.Dialogs.Current as UndoCommitDialog;
            Check("undo asks first, naming the commit, with Cancel as the default", confirm is { IsDestructive: true, Default: DialogDefault.Cancel } &&
                confirm.Target?.Contains("Commit from the self-check") == true);
            confirm?.Accept();
            Pump(() => undo.IsCompleted, 10_000);
            WaitIdle(shell);
            Check("undo returns the message to the composer", composer.Message == "Commit from the self-check");
            Check("with a clean index the changes return to Unstaged", changes.Staged.Count == 0 && changes.Unstaged.Count > 0 &&
                shell.Operations.Notice == "Commit undone · changes unstaged");

            // ---- the Commit button names the branch (Shots/CommitLabelCheck.cs). It needs this fixture open, so it runs
            // before the stash checks, which open their own fixture and close it at the end.
            _failures += CommitLabelCheck.Run(window);
            // Stashes: the row, the list and a stash with the keyboard, stash, apply, apply and delete, delete, a conflict.
            StashSelfCheck.Changes(window, Check);

            Conflicts(window);

            // Submodules: the status without their content, the caption afterwards, and an unchanged activation reads nothing.
            SubmoduleCheck.Run(window, Check);

            window.Close();
            Pump(() => false, 50);
        }
        finally
        {
            try { Directory.Delete(directory, recursive: true); }
            catch (IOException) { }
        }
        Console.WriteLine(_failures == 0 ? "All Changes checks passed." : $"{_failures} Changes check(s) failed.");
        return _failures == 0 ? 0 : 1;
    }

    /// <summary>
    /// Conflicted files (QA D7) in a merge stopped with UU, AA, UD and DU files: the comparison shows this side against
    /// the working file (the markers are added lines), the header and the row name the conflict, and a conflict without a
    /// textual difference says what it is and what to do instead of "No textual changes".
    /// </summary>
    private static void Conflicts(MainWindow window)
    {
        using var fixture = ConflictFixture.Create();
        var changes = window.Shell.Changes;
        window.Controller.Open(fixture.Root);
        Pump(() => window.Controller.Session is { } session && PathKeys.Same(session.CheckoutPath, fixture.Root) &&
                   changes.Unstaged.Count(item => item.IsConflict) == 4 && !window.Shell.Operations.IsBusy, 30_000);
        Check("the merge's four conflicts are listed", changes.Unstaged.Count(item => item.IsConflict) == 4);
        var stateText = window.ChangesComparison.FindControl<TextBlock>("StateText");

        ComparisonDocument? Select(string path)
        {
            if (changes.Unstaged.FirstOrDefault(item => item.Path == path) is not { } item)
                return null;
            changes.SetSelection(new ChangeSelection(ChangeSection.Unstaged, [item], item));
            Pump(() => changes.Comparison.Document is { IsComplete: true } document && document.Request.Path == path &&
                       changes.Comparison.State.Kind != Workspace.Shell.ViewStateKind.Loading, 10_000);
            Pump(() => false, 60);
            return changes.Comparison.Document;
        }

        var both = Select("src/both.txt");
        Check("a both-modified file shows the conflict markers as added lines", both != null &&
            both.After.Any(row => row.Kind == PatchLineKind.Added && row.Text.StartsWith("<<<<<<< HEAD", StringComparison.Ordinal)) &&
            both.After.Any(row => row.Kind == PatchLineKind.Added && row.Text.StartsWith(">>>>>>> theirs", StringComparison.Ordinal)));
        Check("the comparison header says “Conflict · both modified”", stateText?.Text == "Conflict · both modified" &&
            stateText.IsEffectivelyVisible);
        var row = window.Sidebar.Changes.UnstagedList.ContainerFromItem(changes.Selected!) as Control;
        Check("the row's accessible name and tooltip carry the kind", row != null &&
            AccessibilityProbe.NameOf(row) == "both.txt in src, Conflict, both modified" &&
            changes.Selected!.Tooltip == "Conflict · both modified: src/both.txt");

        var added = Select("added.txt");
        Check("an added-by-both file shows its markers and says so", added != null &&
            added.After.Any(line => line.Text.StartsWith("<<<<<<< HEAD", StringComparison.Ordinal)) && stateText?.Text == "Conflict · added by both");

        var there = Select("deleted-there.txt");
        Check("deleted on the other side, unchanged here: the empty state names the conflict and what to do", there is { Before.Count: 0 } &&
            changes.Comparison.State.Message == ConflictKind.For('U', 'D').EmptyText &&
            changes.Comparison.State.Message != "No textual changes" && stateText?.Text == "Conflict · deleted on the other side");

        var here = Select("deleted-here.txt");
        Check("deleted here: the other side's file shows as added lines", here != null && here.Additions > 0 &&
            stateText?.Text == "Conflict · deleted here");
        window.Controller.Close();
        Pump(() => window.Controller.Session == null, 5_000);
    }

    private static string? FindMarker(string path)
    {
        for (var directory = new DirectoryInfo(Path.GetFullPath(path)); directory != null; directory = directory.Parent)
            if (File.Exists(Path.Combine(directory.FullName, ".simplegit-changes-fixture")))
                return directory.FullName;
        return null;
    }

    private static ListBoxItem? Row(ListBox list, int index)
    {
        if (index >= list.ItemCount)
            return null;
        list.ScrollIntoView(index);
        Pump(() => list.ContainerFromIndex(index) != null, 1_000);
        return list.ContainerFromIndex(index) as ListBoxItem;
    }

    private static Button RowAction(ListBoxItem row) =>
        row.GetVisualDescendants().OfType<Button>().First(button => button.Classes.Contains("row-actions"));

    /// <summary>Writes a fixture file; a reader of the app may hold it mapped for a moment (Windows refuses the write then).</summary>
    private static void WriteRetrying(string file, string text)
    {
        for (var attempt = 0; ; attempt++)
        {
            try
            {
                File.WriteAllText(file, text);
                return;
            }
            catch (IOException) when (attempt < 50)
            {
                Pump(() => false, 20);
            }
        }
    }

    private static void WaitIdle(Workspace.Shell.ShellViewModel shell)
    {
        Pump(() => false, 50);
        Pump(() => !shell.Operations.IsBusy, 20_000);
        Pump(() => false, 150);
    }

    private static void Click(Window window, Control target, RawInputModifiers modifiers = RawInputModifiers.None)
    {
        var point = target.TranslatePoint(new Point(target.Bounds.Width / 3, target.Bounds.Height / 2), window) ?? default;
        window.MouseDown(point, MouseButton.Left, modifiers);
        window.MouseUp(point, MouseButton.Left, modifiers);
        Pump(() => false, 40);
    }

    private static void RightClick(Window window, Control target)
    {
        var point = target.TranslatePoint(new Point(target.Bounds.Width / 3, target.Bounds.Height / 2), window) ?? default;
        window.MouseDown(point, MouseButton.Right);
        window.MouseUp(point, MouseButton.Right);
        Pump(() => false, 80);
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

    private static void Pump(Func<bool> done, int timeoutMs) => ChangesShots.Pump(done, timeoutMs);

    /// <summary>
    /// A re-read of the shown file publishes its first rows after 30 ms however few there are. On a slow machine those
    /// can hold the line that was at the top but not the rows below it that let the view scroll there: the view must
    /// wait for more rows rather than settle at the top (CI's Linux runner saw F5 lose the viewport this way).
    /// </summary>
    private static void SlowRereadKeepsViewport()
    {
        var request = new DiffRequest(".", "slow.cs", null, DiffKind.Worktree);
        static PatchLine Line(int n) => new($" line {n}", PatchLineKind.Context, n, n);
        static IEnumerable<PatchLine> Patch(int count) =>
            [new("diff --git a/slow.cs b/slow.cs", PatchLineKind.Header), new($"@@ -1,{count} +1,{count} @@", PatchLineKind.Hunk),
             .. Enumerable.Range(1, count).Select(Line)];
        var view = new DiffView();
        var host = new Window { Width = 900, Height = 500, Content = view };
        host.Show();
        var gate = new TaskCompletionSource();
        try
        {
            view.Document = ComparisonBuilder.Build(Patch(400), request: request);
            Pump(() => false, 50);
            view.ScrollTo(300);
            var scrolled = view.VerticalOffset;

            var reread = new ComparisonDocument(new ComparisonKey("slow", DiffKind.Worktree, "slow.cs", null, null, null, false, false, null), request);
            var published = 0;
            reread.Changed += _ => Dispatcher.UIThread.Post(() => { published++; view.Refresh(); });
            async IAsyncEnumerable<PatchLine> Stream()
            {
                foreach (var line in Patch(401).Take(2 + 25))
                    yield return line;
                await Task.Delay(40).ConfigureAwait(false); // past 30 ms: the next row publishes the first 26
                yield return Line(26);
                await gate.Task.ConfigureAwait(false);
                foreach (var line in Enumerable.Range(27, 401 - 26).Select(Line))
                    yield return line;
            }
            view.Document = reread;
            var build = Task.Run(() => ComparisonBuilder.BuildAsync(Stream(), reread, CancellationToken.None));
            Pump(() => published > 0 && reread.Before.Count >= 26, 5_000);
            Pump(() => false, 50);
            var waiting = view.VerticalOffset;
            gate.TrySetResult();
            Pump(() => build.IsCompleted && reread.IsComplete, 10_000);
            Pump(() => false, 50);
            var restored = view.VerticalOffset;
            Check($"a re-read whose first rows stop short of the viewport waits for more rows, then keeps the viewport (scrolled {scrolled:0}, " +
                  $"with 26 rows {waiting:0}, complete {restored:0})",
                scrolled > 0 && published > 0 && Math.Abs(waiting - scrolled) < 1 && Math.Abs(restored - scrolled) < 1);
        }
        finally
        {
            gate.TrySetResult();
            host.Close();
        }
    }
}
