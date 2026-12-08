using System.Diagnostics;
using Avalonia;
using Avalonia.Headless;
using Avalonia.Media.Imaging;
using Avalonia.Styling;
using Avalonia.Threading;
using SimpleGit.Core;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Dialogs;
using SimpleGit.Workspace.Header;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Selectors;
using SimpleGit.Workspace.Settings;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// <c>--shots &lt;dir&gt; --area header</c>: renders the title bar's surfaces with fixture data (<see cref="HeaderFixture"/>),
/// light and dark, at 1040×608 (the minimum window) and 1270×810, scale 1.0 and 1.5: the three flyouts (with Locked,
/// Missing, detached and bare-style rows), the sync menu, every sync verb, each dialog reached through its real
/// command (clone filled and in progress, new worktree, move, lock, delete, a dirty worktree, new branch, delete
/// branch, merge, publish, rewrite remote branch, remove from list), and the welcome state with and without Git.
/// </summary>
internal static class HeaderShots
{
    private static readonly (int Width, int Height)[] Sizes = [(1040, 608), (1270, 810)];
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
        using var fixture = HeaderFixture.Create();
        var written = 0;
        foreach (var (variant, theme, preference) in new[]
                 {
                     (ThemeVariant.Light, "light", ThemePreference.Light), (ThemeVariant.Dark, "dark", ThemePreference.Dark)
                 })
        {
            Application.Current!.RequestedThemeVariant = variant;
            foreach (var (width, height) in Sizes)
            {
                var suffix = $"{theme}-{width}x{height}";
                var window = Open(fixture, preference, width, height, fixture.Main);
                written += States(window, fixture, directory, suffix);
                Close(window);

                var welcome = Open(fixture, preference, width, height, null);
                Pump(() => welcome.Shell.ShowWelcome, 5_000);
                written += Capture(welcome, directory, $"header-welcome-{suffix}");
                Close(welcome);

                // No Git on the machine: the Welcome view's notice.
                var noGit = Open(fixture, preference, width, height, null, new SwitchableGitDiscovery());
                Pump(() => noGit.Shell.ShowWelcome && noGit.Controller.GitMissing, 5_000);
                written += Capture(noGit, directory, $"header-welcome-no-git-{suffix}");
                Close(noGit);
            }
        }
        // A bare repository: History only, the Changes tab disabled (PARITY §1).
        foreach (var (variant, theme, preference) in new[]
                 {
                     (ThemeVariant.Light, "light", ThemePreference.Light), (ThemeVariant.Dark, "dark", ThemePreference.Dark)
                 })
        {
            Application.Current!.RequestedThemeVariant = variant;
            var bare = new MainWindow(fixture.Settings(preference), Task.CompletedTask, null, preference) { Width = 1270, Height = 810 };
            bare.Show();
            bare.Shell.Start(fixture.Origin);
            Pump(() => bare.Controller.Session is { Location.IsBare: true } && !bare.Shell.Operations.IsBusy &&
                       bare.Controller.History.Commits.Count > 0, 30_000);
            Pump(() => false, 300);
            written += Capture(bare, directory, $"header-bare-{theme}-1270x810");
            Close(bare);
        }
        Console.WriteLine($"{written} screenshots in {clock.Elapsed.TotalSeconds:0.0} s");
        return 0;
    }

    private static MainWindow Open(HeaderFixture fixture, ThemePreference theme, int width, int height, string? repository,
        IGitDiscovery? git = null)
    {
        var settings = fixture.Settings(theme, withRegistry: repository != null);
        var window = new MainWindow(settings, Task.CompletedTask, null, theme, git: git) { Width = width, Height = height };
        window.Show();
        window.Shell.Start(repository);
        if (repository != null)
            WaitForCheckout(window, repository);
        return window;
    }

    private static void WaitForCheckout(MainWindow window, string path)
    {
        Pump(() => window.Controller.Session is { } session && PathKeys.Same(session.CheckoutPath, path) &&
                   window.Shell.Title.Remotes != null && !window.Shell.Operations.IsBusy, 30_000);
        Pump(() => false, 150);
    }

    private static int States(MainWindow window, HeaderFixture fixture, string directory, string suffix)
    {
        var shell = window.Shell;
        var title = window.TitleBar;
        var count = 0;

        // Flyouts with their rows loaded.
        foreach (var (name, flyout, selector) in new (string, Controls.SelectorFlyout?, ISelector)[]
                 {
                     ("repository", title.RepositoryFlyout, shell.Title.Repositories),
                     ("worktree", title.WorktreeFlyout, shell.Title.Worktrees),
                     ("branch", title.BranchFlyout, shell.Title.Branches)
                 })
        {
            flyout!.Show();
            Pump(() => selector.IsOpen && selector.VisibleItems.Count > 0 && !selector.IsLoadingVisible, 15_000);
            Pump(() => false, 400);
            count += Capture(window, directory, $"header-flyout-{name}-{suffix}");
            flyout.Hide();
            Pump(() => false, 80);
        }

        // The sync menu (main: Push ↑1, so Rewrite is disabled with its reason).
        title.ShowSyncMenu();
        Pump(() => false, 250);
        count += Capture(window, directory, $"header-sync-menu-{suffix}");
        title.SyncMenu?.Hide();
        Pump(() => false, 80);

        // Every verb of the sync button, stacked title bands.
        count += SyncVerbs(window, directory, suffix);

        // Dialogs reached through their commands.
        var commands = shell.Commands;
        var worktree = (string path) => shell.Title.Worktrees.Items.First(item => PathKeys.Same(item.Tree.Path, path));
        var branch = (string name) => shell.Title.Branches.Items.First(item => item.Branch.Name == name);

        count += Dialog(window, directory, $"header-dialog-new-worktree-{suffix}", () => commands[RepositoryCommands.NewWorktree].ExecuteAsync(),
            dialog => ((NewWorktreeDialog)dialog).Branch.Text = "feature/redirect-cleanup");
        count += Dialog(window, directory, $"header-dialog-new-worktree-occupied-{suffix}", () => commands[RepositoryCommands.NewWorktree].ExecuteAsync(),
            dialog => ((NewWorktreeDialog)dialog).Branch.Text = "hotfix/redirects");
        count += Dialog(window, directory, $"header-dialog-move-{suffix}",
            () => commands[RepositoryCommands.MoveWorktree].ExecuteAsync(worktree(fixture.Redirects)));
        count += Dialog(window, directory, $"header-dialog-lock-{suffix}",
            () => commands[RepositoryCommands.LockWorktree].ExecuteAsync(worktree(fixture.Redirects)),
            dialog => ((LockWorktreeDialog)dialog).Reason.Text = "On a removable drive");
        count += Dialog(window, directory, $"header-dialog-delete-worktree-{suffix}",
            () => commands[RepositoryCommands.DeleteWorktree].ExecuteAsync(worktree(fixture.Redirects)));
        count += Dialog(window, directory, $"header-dialog-delete-dirty-{suffix}",
            () => commands[RepositoryCommands.DeleteWorktree].ExecuteAsync(worktree(fixture.Review)));
        count += Dialog(window, directory, $"header-dialog-new-branch-{suffix}", () => commands[RepositoryCommands.NewBranch].ExecuteAsync(),
            dialog => ((NewBranchDialog)dialog).Name.Text = "feature/redirect-cleanup");
        count += Dialog(window, directory, $"header-dialog-delete-branch-{suffix}",
            () => commands[RepositoryCommands.DeleteBranch].ExecuteAsync(branch("spike/old-idea")));
        count += Dialog(window, directory, $"header-dialog-merge-{suffix}",
            () => commands[RepositoryCommands.MergeBranch].ExecuteAsync(branch("docs/cleanup")));
        count += Dialog(window, directory, $"header-dialog-remove-repository-{suffix}",
            () => commands[RepositoryCommands.RemoveRepository].ExecuteAsync(
                shell.Title.Repositories.Items.FirstOrDefault(item => item.Title.StartsWith("atlas", StringComparison.Ordinal))));
        count += Dialog(window, directory, $"header-dialog-publish-{suffix}",
            () => shell.Dialogs.ShowAsync(new PublishDialog("docs/cleanup", ["origin", "upstream"])));
        count += Dialog(window, directory, $"header-dialog-clone-{suffix}", () => commands[RepositoryCommands.Clone].ExecuteAsync(),
            dialog => ((CloneDialog)dialog).Url.Text = "https://github.com/example/orchard.git");
        // A refused destination: the message wraps beside the buttons and stays whole.
        count += Dialog(window, directory, $"header-dialog-clone-error-{suffix}", () => commands[RepositoryCommands.Clone].ExecuteAsync(),
            dialog =>
            {
                var clone = (CloneDialog)dialog;
                clone.Url.Text = "https://github.com/example/orchard.git";
                clone.Destination.Text = Path.Combine(fixture.Root, "no-such-parent", "deeper", "orchard");
                clone.Accept();
                Pump(() => clone.HasError, 5_000);
            });

        // Clone in progress: a real clone through a transport that waits, then cancelled from the dialog.
        count += CloneInProgress(window, fixture, directory, suffix);

        // Rewrite remote branch: on the diverged worktree (1 ahead, 2 behind), through prepare and the typed confirmation.
        window.Controller.Open(fixture.Redirects);
        WaitForCheckout(window, fixture.Redirects);
        count += Dialog(window, directory, $"header-dialog-rewrite-{suffix}", () => commands[RepositoryCommands.RewriteRemote].ExecuteAsync(),
            dialog => ((RewriteRemoteDialog)dialog).Confirmation.Text = "feature/redirect");
        title.ShowSyncMenu();
        Pump(() => false, 250);
        count += Capture(window, directory, $"header-sync-menu-diverged-{suffix}");
        title.SyncMenu?.Hide();
        Pump(() => false, 80);
        window.Controller.Open(fixture.Main);
        WaitForCheckout(window, fixture.Main);
        return count;
    }

    private static int CloneInProgress(MainWindow window, HeaderFixture fixture, string directory, string suffix)
    {
        var shell = window.Shell;
        var run = shell.Commands[RepositoryCommands.Clone].ExecuteAsync();
        Pump(() => shell.Dialogs.Current is CloneDialog, 5_000);
        if (shell.Dialogs.Current is not CloneDialog dialog)
            return 0;
        dialog.Url.Text = "ext::sh -c sleep% 60";
        Directory.CreateDirectory(Path.Combine(fixture.Root, "clones"));
        dialog.Destination.Text = Path.Combine(fixture.Root, "clones", $"slow-{Guid.NewGuid():N}"[..13]);
        dialog.Accept();
        Pump(() => dialog.IsBusy && shell.Operations.IsProgressVisible, 5_000);
        Pump(() => false, 1_200);
        var count = Capture(window, directory, $"header-dialog-clone-progress-{suffix}");
        dialog.Cancel();
        Pump(() => run.IsCompleted && !shell.Operations.IsWriting, 20_000);
        Pump(() => false, 100);
        return count;
    }

    /// <summary>Starts a flow, waits for its dialog, optionally fills it, captures, then cancels the dialog.</summary>
    private static int Dialog(MainWindow window, string directory, string name, Func<Task> start, Action<DialogViewModel>? fill = null)
    {
        var shell = window.Shell;
        var run = start();
        Pump(() => shell.Dialogs.Current != null || run.IsCompleted, 15_000);
        if (shell.Dialogs.Current is not { } dialog)
        {
            Console.Error.WriteLine($"{name}: no dialog appeared");
            return 0;
        }
        // Data read behind the open dialog (branches, the delete check, the rewrite's commits) is in the capture.
        Pump(() => !dialog.IsLoading, 15_000);
        fill?.Invoke(dialog);
        Pump(() => false, 200);
        var count = Capture(window, directory, name);
        dialog.Cancel();
        Pump(() => run.IsCompleted, 10_000);
        Pump(() => false, 60);
        return count;
    }

    /// <summary>The title band for each verb, stacked into one image per scale.</summary>
    private static int SyncVerbs(MainWindow window, string directory, string suffix)
    {
        var sync = window.Shell.Title.Sync;
        RepositoryStatus Status(int ahead, int behind, string? upstream = "origin/main", string? branch = "main", string? operation = null) =>
            new(new string('a', 40), branch, upstream, ahead, behind, [], operation);
        var states = new[]
        {
            SyncRules.Compute(Status(0, 0), true, ["origin"]),
            SyncRules.Compute(Status(0, 2), true, ["origin"]),
            SyncRules.Compute(Status(1, 0), true, ["origin"]),
            SyncRules.Compute(Status(0, 0, upstream: null), true, ["origin"]),
            SyncRules.Compute(Status(1, 2), true, ["origin"]),
            SyncRules.Compute(Status(0, 0, operation: "Merge in progress"), true, ["origin"]),
            SyncRules.Compute(Status(0, 0, upstream: null), true, []),
            SyncRules.Compute(Status(0, 0, upstream: null), true, null),
            SyncRules.Compute(Status(0, 0, upstream: null, branch: null), true, ["origin"])
        };
        var original = sync.State;
        var count = 0;
        foreach (var scale in Scales)
        {
            var bands = new List<Bitmap>();
            foreach (var state in states)
            {
                sync.Apply(state);
                window.SetRenderScaling(scale);
                Pump(() => false, 80);
                var frame = window.CaptureRenderedFrame() ?? throw new InvalidOperationException("No frame was rendered.");
                bands.Add(frame);
            }
            window.SetRenderScaling(1);
            var bandHeight = (int)Math.Round(44 * scale);
            var width = bands[0].PixelSize.Width;
            using var sheet = new RenderTargetBitmap(new PixelSize(width, bandHeight * bands.Count), new Vector(96, 96));
            using (var context = sheet.CreateDrawingContext())
            {
                for (var index = 0; index < bands.Count; index++)
                    context.DrawImage(bands[index], new Rect(0, 0, bands[index].Size.Width, 44), new Rect(0, index * bandHeight, width, bandHeight));
            }
            var file = Path.Combine(directory, $"header-sync-verbs-{suffix}@{scale:0.0}x.png");
            sheet.Save(file);
            Console.WriteLine(file);
            foreach (var band in bands)
                band.Dispose();
            count++;
        }
        sync.Apply(original);
        Pump(() => false, 60);
        return count;
    }

    private static int Capture(MainWindow window, string directory, string name)
    {
        var count = 0;
        foreach (var scale in Scales)
        {
            window.SetRenderScaling(scale);
            Pump(() => false, 80);
            using var bitmap = window.CaptureRenderedFrame() ?? throw new InvalidOperationException("No frame was rendered.");
            var file = Path.Combine(directory, $"{name}@{scale:0.0}x.png");
            bitmap.Save(file);
            Console.WriteLine(file);
            count++;
        }
        window.SetRenderScaling(1);
        return count;
    }

    private static void Close(MainWindow window)
    {
        window.SetRenderScaling(1);
        window.Close();
        Pump(() => false, 30);
    }

    internal static void Pump(Func<bool> done, int timeoutMs)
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
