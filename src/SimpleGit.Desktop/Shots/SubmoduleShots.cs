using System.Diagnostics;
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
using SimpleGit.Workspace.Settings;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// Submodules as sub-repositories on a disposable <see cref="SubmodulesFixture"/>:
/// <list type="bullet">
/// <item><c>--shots &lt;dir&gt; --area submodules</c> renders, light and dark, at 1270×810 and the minimum 1040×608, scale 1.0
/// and 1.5: a moved submodule's row and detail in Changes, a submodule changed only inside (its disabled stage button and
/// tooltip), the Submodules list with a moved and an uninitialized submodule's detail, the Update all confirmation, the Add
/// submodule dialog and the Remove confirmation, and an open submodule (the title's "platform ›" and "‹ Back to platform"
/// in the status row, in History and in Changes, and the repository flyout with the submodules nested under their
/// superproject).</item>
/// <item><c>--selfcheck --area submodules</c> drives them: the rows and their stage buttons (Stage all, the keyboard and
/// the context menu stage only what Git can stage), the detail's commits compared with the Git CLI, the list and its
/// order, the Git processes of an unchanged refresh and of F5, Initialize, Open and Back, Pull latest, Stage the new
/// pointer, Check out recorded, Update all's question, Sync URL, Add submodule and Remove submodule, each checked with the
/// Git CLI.</item>
/// </list>
/// </summary>
internal static class SubmoduleShots
{
    private static readonly (int Width, int Height)[] Sizes = [(1270, 810), (1040, 608)];
    private static int _failures;

    private static void Setup() =>
        AppBuilder.Configure<App>()
            .UseSkia()
            .UseHarfBuzz()
            .UseHeadless(new AvaloniaHeadlessPlatformOptions { UseHeadlessDrawing = false })
            .WithInterFont()
            .SetupWithoutStarting();

    // ------------------------------------------------------------------ renders

    public static int Run(string directory)
    {
        Directory.CreateDirectory(directory);
        var clock = Stopwatch.StartNew();
        Setup();
        using var fixture = SubmodulesFixture.Create(processConfig: true);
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
                    var window = Open(settingsDirectory, preference, comparisons, width, height, fixture.Super);
                    if (window == null)
                        return 1;
                    written += States(window, directory, $"{theme}-{width}x{height}");
                    window.Close();
                    Pump(() => false, 30);
                }
            }
        }
        finally
        {
            Pump(() => false, 1_000);
            HeaderFixture.DeleteDirectory(settingsDirectory);
        }
        Console.WriteLine($"{written} submodule screenshots in {clock.Elapsed.TotalSeconds:0.0} s");
        return written > 0 ? 0 : 1;
    }

    private static int States(MainWindow window, string directory, string suffix)
    {
        var shell = window.Shell;
        var changes = shell.Changes;
        var list = shell.Submodules;
        var count = 0;

        // Changes: a moved submodule selected, its commits in the comparison area.
        SelectRow(window, "libs/web");
        Pump(() => list.Detail.HasCommits, 20_000);
        Pump(() => false, 200);
        count += Capture(window, directory, $"submodules-changes-moved-{suffix}");

        // A submodule changed only inside: no stage action; its button says why.
        SelectRow(window, "libs/api");
        Pump(() => list.Detail.HasInside && list.Detail.HasFrom, 20_000);
        Pump(() => false, 200);
        var button = StageButtons(window, "libs/api").FirstOrDefault(item => item.Parent is Panel { IsVisible: true } && !item.IsEnabled);
        if (button != null)
        {
            ToolTip.SetPlacement(button, PlacementMode.BottomEdgeAlignedLeft);
            ToolTip.SetIsOpen(button, true);
            Pump(() => false, 150);
        }
        count += Capture(window, directory, $"submodules-changes-inside-{suffix}");
        if (button != null)
        {
            ToolTip.SetIsOpen(button, false);
            button.ClearValue(ToolTip.PlacementProperty);
            Pump(() => false, 80);
        }

        // The list, a moved submodule selected (its URL and branch from .gitmodules, "moved +3" once counted).
        list.OpenList();
        list.SelectInList("libs/web");
        Pump(() => list.Items.Any(item => item.StateText.StartsWith("moved +", StringComparison.Ordinal)) && list.Detail.HasCommits &&
                   list.Detail.Subtitle.Contains("example.com", StringComparison.Ordinal), 20_000);
        Pump(() => false, 200);
        count += Capture(window, directory, $"submodules-list-{suffix}");

        // An uninitialized submodule.
        list.SelectInList("tools/lint");
        Pump(() => list.Detail.ShowInitialize, 5_000);
        Pump(() => false, 150);
        count += Capture(window, directory, $"submodules-list-uninitialized-{suffix}");

        // Update all asks first (web would move).
        _ = shell.Commands[SubmoduleCommands.UpdateAll].ExecuteAsync();
        Pump(() => shell.Dialogs.Current is ConfirmationDialog, 3_000);
        Pump(() => false, 150);
        count += Capture(window, directory, $"submodules-update-all-dialog-{suffix}");
        shell.Dialogs.Current?.Cancel();
        Pump(() => false, 80);

        // Add submodule… with a URL typed (the folder follows it), and Remove's confirmation.
        _ = shell.Commands[SubmoduleCommands.Add].ExecuteAsync();
        Pump(() => shell.Dialogs.Current is AddSubmoduleDialog, 3_000);
        if (shell.Dialogs.Current is AddSubmoduleDialog add)
            add.Url.Text = "https://example.com/acme/guide.git";
        Pump(() => false, 150);
        count += Capture(window, directory, $"submodules-add-dialog-{suffix}");
        shell.Dialogs.Current?.Cancel();
        Pump(() => false, 80);
        list.SelectInList("libs/api");
        Pump(() => list.Target?.Path == "libs/api", 2_000);
        _ = shell.Commands[SubmoduleCommands.Remove].ExecuteAsync();
        Pump(() => shell.Dialogs.Current is ConfirmationDialog, 3_000);
        Pump(() => false, 150);
        count += Capture(window, directory, $"submodules-remove-confirm-{suffix}");
        shell.Dialogs.Current?.Cancel();
        Pump(() => false, 80);

        // An open submodule: "platform › web" in the title, "Back to platform" in the status row.
        list.SelectInList("libs/web");
        Pump(() => false, 80);
        var web = window.Controller.Session!.Location;
        _ = shell.Commands[SubmoduleCommands.Open].ExecuteAsync();
        Pump(() => window.Controller.Session is { Superproject: not null } && !window.Controller.IsOpening && !shell.Operations.IsBusy, 30_000);
        Pump(() => window.Controller.Changes.Comparison.Document is { Status: not ComparisonStatus.Loading } ||
                   window.Controller.View == WorkspaceView.History, 10_000);
        Pump(() => false, 300);
        // A clean submodule opens in History (the app's rule for a clean checkout): its commits, three to push.
        count += Capture(window, directory, $"submodule-open-{suffix}");
        // Its Changes tab: nothing to commit, the title "platform › web" and "‹ Back to platform" in the status row.
        window.SelectView(WorkspaceView.Changes);
        Pump(() => window.Controller.View == WorkspaceView.Changes, 5_000);
        Pump(() => false, 300);
        count += Capture(window, directory, $"submodule-open-changes-{suffix}");

        // The repository flyout: the submodules nested under their superproject, the open one current.
        var flyout = window.TitleBar.RepositoryFlyout!;
        flyout.Show();
        Pump(() => shell.Title.Repositories.IsOpen && shell.Title.Repositories.VisibleItems.Count > 2 && !shell.Title.Repositories.IsLoadingVisible, 15_000);
        Pump(() => false, 400);
        count += Capture(window, directory, $"submodule-open-flyout-{suffix}");
        flyout.Hide();
        Pump(() => false, 80);

        // Back to the superproject (the list again, web selected).
        _ = shell.Commands[SubmoduleCommands.BackToSuperproject].ExecuteAsync();
        Pump(() => window.Controller.Session is { Superproject: null } && PathKeys.Same(window.Controller.Session.Location.GitDirectory, web.GitDirectory) &&
                   !window.Controller.IsOpening, 30_000);
        Pump(() => false, 300);
        return count;
    }

    private static MainWindow? Open(string settingsDirectory, ThemePreference theme, ComparisonService comparisons, int width, int height,
        string checkout)
    {
        var settings = new SettingsStore(new SettingsLocation(Path.Combine(settingsDirectory, $"{Guid.NewGuid():N}.json")));
        settings.Load();
        settings.Update(s =>
        {
            s.Theme = theme;
            s.DefaultAuthorName = "Mira Okafor";
            s.DefaultAuthorEmail = "mira@example.com";
        });
        var window = new MainWindow(settings, Task.CompletedTask, comparisons, theme) { Width = width, Height = height };
        window.Show();
        window.Shell.Start(checkout);
        Pump(() => window.Controller.Session != null && window.Shell.Submodules.HasSubmodules && !window.Controller.Submodules.IsBusy &&
                   !window.Shell.Operations.IsBusy || window.Shell.Operations.Error != null, 60_000);
        if (window.Controller.Session == null || !window.Shell.Submodules.HasSubmodules)
        {
            Console.Error.WriteLine($"Unable to open {checkout} with its submodules: {window.Shell.Operations.Error?.Summary}");
            window.Close();
            return null;
        }
        if (window.Controller.View != WorkspaceView.Changes)
            window.SelectView(WorkspaceView.Changes);
        Pump(() => window.Shell.Composer.HasIdentity, 10_000);
        Pump(() => false, 200);
        return window;
    }

    private static void SelectRow(MainWindow window, string path)
    {
        var changes = window.Shell.Changes;
        if (changes.Unstaged.FirstOrDefault(item => item.Path == path) is { } row)
            changes.Select(row);
        Pump(() => false, 100);
    }

    /// <summary>The stage buttons of the row of <paramref name="path"/> in the Unstaged list.</summary>
    private static IReadOnlyList<Button> StageButtons(MainWindow window, string path)
    {
        var list = window.Sidebar.Changes.UnstagedList;
        var item = window.Shell.Changes.Unstaged.FirstOrDefault(row => row.Path == path);
        return item != null && list.ContainerFromItem(item) is { } container
            ? container.GetVisualDescendants().OfType<Button>().Where(button => button.Classes.Contains("row-actions")).ToArray()
            : [];
    }

    private static int Capture(MainWindow window, string directory, string name) => StashShots.Capture(window, directory, name);

    // ------------------------------------------------------------------ self-check

    public static int Check()
    {
        Setup();
        _failures = 0;
        Application.Current!.RequestedThemeVariant = ThemeVariant.Light;
        using var fixture = SubmodulesFixture.Create(processConfig: true);
        var settingsDirectory = fixture.Root + "-settings";
        try
        {
            var window = Open(settingsDirectory, ThemePreference.Light, new ComparisonService(), 1270, 810, fixture.Super);
            Expect("the superproject opens with its submodules", window != null);
            if (window == null)
                return 1;
            Drive(window, fixture);
            window.Close();
            Pump(() => false, 300);
        }
        finally
        {
            Pump(() => false, 1_000);
            HeaderFixture.DeleteDirectory(settingsDirectory);
        }
        Console.WriteLine(_failures == 0 ? "All submodule checks passed." : $"{_failures} submodule check(s) failed.");
        return _failures == 0 ? 0 : 1;
    }

    private static void Drive(MainWindow window, SubmodulesFixture fixture)
    {
        var shell = window.Shell;
        var controller = window.Controller;
        var changes = shell.Changes;
        var list = shell.Submodules;
        var commands = shell.Commands;

        // ---------------------------------------------------------------- the Changes rows
        Pump(() => changes.Unstaged.Any(item => item is { Path: "libs/api", ChangedInside: true, InsideCount: 2 }), 30_000);
        var web = changes.Unstaged.FirstOrDefault(item => item.Path == "libs/web");
        var api = changes.Unstaged.FirstOrDefault(item => item.Path == "libs/api");
        Expect($"a moved submodule's row says so and can be staged ({web?.SubmoduleTag})",
            web is { IsSubmodule: true, CanStage: true, SubmoduleTag: FileItem.MovedCaption });
        Expect($"a submodule changed only inside says how much and cannot be staged ({api?.SubmoduleTag})",
            api is { IsSubmodule: true, CanStage: false, SubmoduleTag: "2 changed inside" } &&
            api.AccessibleName.Contains("submodule, 2 changed inside", StringComparison.Ordinal));
        Expect("the up-to-date submodules are not rows", !changes.Unstaged.Any(item => item.Path is "libs/infra" or "docs/handbook" or "tools/lint"));
        Expect("its stage button is disabled with the reason", api != null && !commands[ChangesCommands.StageFile].CanExecute(api) &&
            StageButtons(window, "libs/api") is var buttons && (buttons.Count == 0 ||
                buttons.Any(button => !button.IsEnabled && button.Parent is Panel { IsVisible: true } && ToolTip.GetTip(button) as string == api.StageBlockedReason)));
        // Selected alone, "Stage selected" is disabled with the reason; Space says why in the status row and writes nothing.
        var reads = list.DetailReads;
        changes.Select(api);
        Pump(() => false, 100);
        Expect("Stage selected is disabled for it, with the reason",
            !commands[ChangesCommands.StageSelected].IsEnabled && commands[ChangesCommands.StageSelected].Tooltip == api!.StageBlockedReason);
        if (window.Sidebar.Changes.UnstagedList.ContainerFromItem(api!) is { } apiRow)
        {
            apiRow.Focus(NavigationMethod.Tab);
            window.KeyPress(Key.Space, RawInputModifiers.None, PhysicalKey.Space, " ");
            window.KeyRelease(Key.Space, RawInputModifiers.None, PhysicalKey.Space, " ");
            Pump(() => false, 200);
        }
        Expect("Space on it explains and stages nothing", shell.Operations.Notice == api?.StageBlockedReason && !shell.Operations.IsWriting &&
            Git(fixture.Super, "diff", "--cached", "--name-only") == "");
        // Stage all stages the files and the moved submodule, never the one changed only inside.
        Expect("Stage all would leave it out", ChangesActions.ChangesFor(ChangeSection.Unstaged, changes.Unstaged).All(change => change.Path != "libs/api") &&
            ChangesActions.ChangesFor(ChangeSection.Unstaged, changes.Unstaged).Any(change => change.Path == "libs/web"));

        // ---------------------------------------------------------------- the detail in Changes
        Expect("selecting it shows the submodule's detail, not a diff", list.DetailVisible && window.SubmoduleDetail.IsVisible &&
            !window.ChangesComparison.IsVisible);
        Pump(() => list.Detail.HasFrom, 20_000);
        Expect($"the detail names the recorded commit and the changes inside ({list.Detail.InsideText})",
            list.Detail.Summary.Contains("recorded commit", StringComparison.Ordinal) && list.Detail.InsideText.StartsWith("2 changes inside", StringComparison.Ordinal) &&
            list.Detail is { ShowStagePointer: false, ShowOpen: true, OpenIsPrimary: true } && list.DetailReads > reads);
        changes.Select(web);
        Pump(() => list.Detail.HasCommits, 20_000);
        var recorded = Git(fixture.Super, "rev-parse", "HEAD:libs/web");
        var head = Git(fixture.Web, "rev-parse", "HEAD");
        var subjects = Git(fixture.Web, "log", "--format=%s", $"{recorded}..{head}").Split('\n');
        Expect($"the moved submodule's detail lists the commits Git lists ({list.Detail.Commits.Count})",
            list.Detail.Commits.Select(item => item.Subject).SequenceEqual(subjects) &&
            list.Detail.From?.ShortId == recorded[..8] && list.Detail.To?.ShortId == head[..8] &&
            list.Detail.RangeText == $"{recorded[..8]} → {head[..8]}" && list.Detail.DistanceText.StartsWith("3 commits", StringComparison.Ordinal));
        Expect("it warns that the new commits are on no remote, and offers Stage the new pointer first",
            list.Detail.HasWarning && list.Detail is { ShowStagePointer: true, StagePointerIsPrimary: true, ShowCheckOutRecorded: true });
        // Back to the cached detail: no Git process.
        changes.Select(changes.Unstaged.First(item => !item.IsSubmodule));
        Pump(() => !list.DetailVisible, 2_000);
        var cachedReads = list.DetailReads;
        changes.Select(changes.Unstaged.First(item => item.Path == "libs/web"));
        Pump(() => list.Detail.HasCommits, 5_000);
        Expect("returning to it reads nothing again", list.DetailReads == cachedReads);

        // ---------------------------------------------------------------- the list
        Expect($"the row under the lists counts the submodules ({list.RowCaption})", list is { Count: 5, RowCaption: "1 not initialized" } &&
            window.Sidebar.SubmodulesRow.IsEffectivelyVisible);
        list.OpenList();
        Pump(() => list.Items.Any(item => item.StateText == "moved +3") && window.Sidebar.SubmoduleList.IsEffectivelyVisible, 20_000);
        Expect($"the list puts what needs attention first, then by path ({string.Join(", ", list.Items.Select(item => item.Path))})",
            list.Items.Select(item => item.Path).SequenceEqual(["libs/api", "libs/web", "docs/handbook", "libs/infra", "tools/lint"]));
        Expect("each row says its state", list.Items.Select(item => item.StateText)
            .SequenceEqual(["2 changed inside", "moved +3", "up to date", "up to date", "not initialized"]) &&
            list.Items.First(item => item.Path == "libs/infra").DetailText.StartsWith("detached · ", StringComparison.Ordinal) &&
            list.Items.First(item => item.Path == "libs/web").DetailText.StartsWith("main · ", StringComparison.Ordinal));
        Expect("the Changes lists are hidden behind it", !window.Sidebar.ChangesPane.IsVisible);

        // ---------------------------------------------------------------- Git processes: an unchanged refresh and F5
        list.Close();
        changes.Select(changes.Unstaged.First(item => !item.IsSubmodule));
        Pump(() => !controller.Submodules.IsBusy && !shell.Operations.IsBusy && !list.DetailVisible, 30_000);
        Activate(window);
        AppIdle.Wait(window, fixture.Super);
        Pump(() => !controller.Submodules.IsBusy && !shell.Operations.IsBusy, 30_000);
        Pump(() => false, 1_500);
        var activation = Processes(window, () => Activate(window));
        Console.WriteLine($"  processes, unchanged activation: {activation.Count} ({string.Join("; ", activation)})");
        Expect($"an unchanged activation starts no Git process ({activation.Count})", activation.Count == 0);
        var refresh = Processes(window, () => controller.Refresh(background: true));
        Console.WriteLine($"  processes, unchanged background refresh: {refresh.Count} ({string.Join("; ", refresh)})");
        Expect($"an unchanged refresh reads no submodule ({refresh.Count})",
            refresh.Count(args => args.Contains("status", StringComparison.Ordinal)) == 1 && refresh.Count <= 2);
        var f5 = Processes(window, () => controller.Refresh());
        Console.WriteLine($"  processes, F5: {f5.Count} ({string.Join("; ", f5)})");
        Expect($"F5 reads each initialized submodule once ({f5.Count})", f5.Count(args => args.StartsWith("status --porcelain=v2 -z", StringComparison.Ordinal)) == 4);
        var opening = Processes(window, () =>
        {
            list.OpenList();
            list.SelectInList("libs/infra");
        });
        Console.WriteLine($"  processes, opening the list: {opening.Count} ({string.Join("; ", opening)})");

        // ---------------------------------------------------------------- Initialize
        list.SelectInList("tools/lint");
        Pump(() => list.Detail.ShowInitialize, 5_000);
        Expect("an uninitialized submodule offers Initialize", commands[SubmoduleCommands.Initialize].IsEnabled && !commands[SubmoduleCommands.Open].IsEnabled);
        _ = commands[SubmoduleCommands.Initialize].ExecuteAsync();
        Pump(() => list.Items.FirstOrDefault(item => item.Path == "tools/lint") is { IsInitialized: true } && !shell.Operations.IsBusy, 60_000);
        var lintRecorded = Git(fixture.Super, "rev-parse", "HEAD:tools/lint");
        Expect("Initialize clones it at the recorded commit", File.Exists(Path.Combine(fixture.Lint, ".git")) &&
            Git(fixture.Lint, "rev-parse", "HEAD") == lintRecorded && shell.Operations.Error == null &&
            list.Items.First(item => item.Path == "tools/lint").StateText != "not initialized");

        // ---------------------------------------------------------------- Sync URL
        list.SelectInList("tools/lint");
        Pump(() => list.Target?.Path == "tools/lint", 2_000);
        _ = commands[SubmoduleCommands.SyncUrl].ExecuteAsync();
        Pump(() => !shell.Operations.IsBusy, 30_000);
        AppIdle.Wait(window, fixture.Super);
        Expect("Sync URL copies the URL from .gitmodules", shell.Operations.Error == null &&
            Git(fixture.Super, "config", "submodule.tools/lint.url") == Git(fixture.Super, "config", "--file", ".gitmodules", "submodule.tools/lint.url"));

        // ---------------------------------------------------------------- Open and Back
        list.SelectInList("libs/web");
        Pump(() => list.Target?.Path == "libs/web", 2_000);
        var recent = shell.Settings.Current.Recent.Count;
        _ = commands[SubmoduleCommands.Open].ExecuteAsync();
        Pump(() => controller.Session is { Superproject: not null } && !controller.IsOpening, 30_000);
        var session = controller.Session;
        Expect("Open web opens the submodule as a repository", session is { Superproject.Path: "libs/web" } &&
            PathKeys.Same(session.CheckoutPath, fixture.Web) && session.RepositoryName == "web");
        Expect($"the title shows the way up ({shell.Title.RepositoryParentText} {shell.Title.RepositoryText})",
            shell.Title is { RepositoryParentText: "platform ›", RepositoryText: "web" } && shell.Status.ShowBack &&
            shell.Status.BackText == "Back to platform" && window.StatusBar.IsVisible);
        Expect("a submodule is not added to the repository list", shell.Settings.Current.Recent.Count == recent);
        Pump(() => !shell.Operations.IsBusy, 20_000);
        window.TitleBar.RepositoryFlyout!.Show();
        Pump(() => shell.Title.Repositories.IsOpen && shell.Title.Repositories.Items.Count(item => item.IsSubmodule) == 5 &&
                   !shell.Title.Repositories.IsLoadingVisible, 15_000);
        var rows = shell.Title.Repositories.Items;
        var host = rows.ToList().FindIndex(item => !item.IsSubmodule && PathKeys.Same(item.Entry.MainPath, fixture.Super));
        Expect($"the repository flyout nests the submodules under their superproject ({rows.Count} rows)",
            host >= 0 && rows.Skip(host + 1).Take(5).All(item => item is { IsSubmodule: true, IsNested: true }) &&
            rows.Count(item => item.IsCurrent) == 1 && rows.First(item => item.IsCurrent).Title == "libs/web");
        window.TitleBar.RepositoryFlyout.Hide();
        Pump(() => false, 100);
        _ = commands[SubmoduleCommands.BackToSuperproject].ExecuteAsync();
        Pump(() => controller.Session is { Superproject: null } && PathKeys.Same(controller.Session.CheckoutPath, fixture.Super) &&
                   !controller.IsOpening && list.IsOpen, 30_000);
        Expect($"Back to platform opens the superproject with the list and web selected ({list.IsOpen}, {list.ListSelection?.Path}, " +
               $"{shell.Status.ShowBack}, {controller.Session?.CheckoutPath})",
            list.IsOpen && list.ListSelection?.Path == "libs/web" && !shell.Status.ShowBack);

        // ---------------------------------------------------------------- Pull latest, then Stage the new pointer
        var latest = fixture.AdvanceHandbookUpstream();
        list.SelectInList("docs/handbook");
        Pump(() => list.Target?.Path == "docs/handbook" && list.Detail.PullLatestText == "Pull latest from main", 10_000);
        Expect($"Pull latest names the branch .gitmodules gives ({list.Detail.PullLatestText})", list.Detail.PullLatestText == "Pull latest from main");
        _ = commands[SubmoduleCommands.PullLatest].ExecuteAsync();
        Pump(() => !shell.Operations.IsBusy && shell.Dialogs.Current == null, 60_000);
        AppIdle.Wait(window, fixture.Super);
        Pump(() => changes.Unstaged.Any(item => item is { Path: "docs/handbook", CanStage: true }), 30_000);
        Expect("Pull latest checks out the upstream's newest commit; the submodule shows as moved",
            Git(fixture.Handbook, "rev-parse", "HEAD") == latest && changes.Unstaged.Any(item => item is { Path: "docs/handbook", SubmoduleTag: FileItem.MovedCaption }));
        list.SelectInList("docs/handbook");
        Pump(() => list.Target?.Head == latest, 5_000);
        _ = commands[SubmoduleCommands.StagePointer].ExecuteAsync();
        Pump(() => !shell.Operations.IsBusy && changes.Staged.Any(item => item.Path == "docs/handbook"), 30_000);
        Expect("Stage the new pointer stages it as git add would", Git(fixture.Super, "rev-parse", ":docs/handbook") == latest);

        // ---------------------------------------------------------------- Check out recorded
        list.SelectInList("libs/web");
        Pump(() => list.Target?.Path == "libs/web" && list.Detail.HasCommits, 20_000);
        _ = commands[SubmoduleCommands.CheckOutRecorded].ExecuteAsync();
        // web is on a branch with no changes inside: nothing to lose, so no question.
        Pump(() => !shell.Operations.IsBusy && shell.Dialogs.Current == null, 60_000);
        AppIdle.Wait(window, fixture.Super);
        Pump(() => !changes.Unstaged.Any(item => item.Path == "libs/web"), 30_000);
        Expect("Check out recorded moves it back to the recorded commit, detached",
            Git(fixture.Web, "rev-parse", "HEAD") == recorded && Git(fixture.Web, "branch", "--show-current") == "" &&
            Git(fixture.Web, "rev-parse", "main") == head);
        // api moves (a local commit of its edit) and keeps an untracked file inside: Update all asks first and names it.
        Git(fixture.Api, "commit", "--quiet", "-am", "Local api work");
        controller.Refresh();
        Pump(() => list.Items.Any(item => item is { Path: "libs/api", IsMoved: true, InsideCount: 1 }) && !shell.Operations.IsBusy &&
                   !controller.Submodules.IsBusy, 30_000);
        _ = commands[SubmoduleCommands.UpdateAll].ExecuteAsync();
        Pump(() => shell.Dialogs.Current is ConfirmationDialog, 5_000);
        var question = shell.Dialogs.Current as ConfirmationDialog;
        Expect($"Update all asks first, naming the changes inside ({question?.Message})", question != null &&
            question.Message.Contains("api has 1 change inside", StringComparison.Ordinal) && question.Target == "libs/api");
        shell.Dialogs.Current?.Cancel();
        Pump(() => false, 100);
        Expect("cancelled, nothing moved", Git(fixture.Api, "rev-parse", "HEAD") != Git(fixture.Super, "rev-parse", ":libs/api"));

        // ---------------------------------------------------------------- Add submodule…, Remove submodule…
        var guide = fixture.NewUpstream("guide");
        _ = commands[SubmoduleCommands.Add].ExecuteAsync();
        Pump(() => shell.Dialogs.Current is AddSubmoduleDialog, 5_000);
        var add = shell.Dialogs.Current as AddSubmoduleDialog;
        if (add != null)
        {
            add.Url.Text = guide;
            Expect($"Add submodule fills the folder from the URL ({add.Path.Text})", add.Path.Text == "guide");
            add.Path.Text = "docs/guide";
            add.Accept();
        }
        Pump(() => shell.Dialogs.Current == null && !shell.Operations.IsBusy && list.Items.Any(item => item.Path == "docs/guide"), 60_000);
        AppIdle.Wait(window, fixture.Super);
        Expect("Add submodule clones it and stages it with .gitmodules", shell.Operations.Error == null &&
            Git(Path.Combine(fixture.Super, "docs", "guide"), "rev-parse", "HEAD") == Git(guide, "rev-parse", "HEAD") &&
            Git(fixture.Super, "diff", "--cached", "--name-only").Split('\n').Contains("docs/guide") && list.ListSelection?.Path == "docs/guide");
        list.SelectInList("libs/infra");
        Pump(() => list.Target?.Path == "libs/infra", 2_000);
        _ = commands[SubmoduleCommands.Remove].ExecuteAsync();
        Pump(() => shell.Dialogs.Current is ConfirmationDialog, 5_000);
        var remove = shell.Dialogs.Current as ConfirmationDialog;
        Expect("Remove asks first, destructive, naming the path", remove is { IsDestructive: true, Target: "libs/infra", Default: DialogDefault.Cancel });
        remove?.Accept();
        Pump(() => shell.Dialogs.Current == null && !shell.Operations.IsBusy && list.Items.All(item => item.Path != "libs/infra"), 60_000);
        AppIdle.Wait(window, fixture.Super);
        Expect("Remove stages the removal as git rm does", shell.Operations.Error == null &&
            Git(fixture.Super, "ls-files", "--", "libs/infra") == "" && list.Items.All(item => item.Path != "libs/infra"));
        list.Close();
    }

    /// <summary>The Git processes the app started while <paramref name="act"/> ran and the app settled.</summary>
    private static IReadOnlyList<string> Processes(MainWindow window, Action act)
    {
        var started = new List<string>();
        GitProcessObserver.Started = args => { lock (started) started.Add(string.Join(' ', args)); };
        try
        {
            act();
            Pump(() => false, 900);
            Pump(() => !window.Controller.Submodules.IsBusy && !window.Shell.Operations.IsBusy, 30_000);
            Pump(() => false, 1_200);
            lock (started)
                return started.ToArray();
        }
        finally
        {
            GitProcessObserver.Started = null;
        }
    }

    /// <summary>The window lost activation and got it back; the shell refreshes after its debounce.</summary>
    private static void Activate(MainWindow window)
    {
        window.Shell.WindowDeactivated();
        window.Shell.WindowActivated();
        Pump(() => false, 700);
    }

    private static string Git(string directory, params string[] args)
    {
        var info = new ProcessStartInfo(GitRepository.FindGit()!)
        {
            WorkingDirectory = directory, UseShellExecute = false, RedirectStandardOutput = true, RedirectStandardError = true,
            CreateNoWindow = true
        };
        foreach (var arg in args)
            info.ArgumentList.Add(arg);
        using var process = Process.Start(info)!;
        var output = process.StandardOutput.ReadToEndAsync();
        _ = process.StandardError.ReadToEnd();
        process.WaitForExit();
        return output.Result.Trim();
    }

    private static void Expect(string name, bool ok)
    {
        Console.WriteLine($"{(ok ? "PASS" : "FAIL")}  {name}");
        if (!ok)
            _failures++;
    }

    private static void Pump(Func<bool> done, int timeoutMs) => ChangesShots.Pump(done, timeoutMs);
}
