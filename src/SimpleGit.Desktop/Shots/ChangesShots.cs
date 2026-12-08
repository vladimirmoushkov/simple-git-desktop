using System.Diagnostics;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Controls.Primitives;
using Avalonia.Headless;
using Avalonia.Styling;
using Avalonia.Threading;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Comparison;
using SimpleGit.Workspace.Dialogs;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Settings;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// <c>--shots &lt;dir&gt; --area changes [--repo &lt;checkout&gt;]</c>: renders the Changes feature's surfaces through Avalonia.Headless,
/// light and dark, at 1270×810 and the minimum 1040×608, scale 1.0 and 1.5: the lists with staged and unstaged
/// files and the unpushed strip, a multi-selection, the file context menu, the identity picker, the expanded editor
/// in Write and Preview, and the undo confirmation. Use a checkout with staged and unstaged changes and a local commit
/// (<c>Shots/New-ChangesFixture.ps1</c>). Settings go to a throwaway file.
/// </summary>
internal static class ChangesShots
{
    private static readonly (int Width, int Height)[] Sizes = [(1270, 810), (1040, 608)];
    private static readonly double[] Scales = [1.0, 1.5];

    private const string SampleMessage =
        "Add redirect table for the old documentation URLs\n\n" +
        "The site used to be served from `docs\\`, so old links still arrive there. Add a **redirect table** and " +
        "note where the *publish root* is configured. ~~Keep the old pages~~ is no longer needed.\n\n" +
        "## Changes\n\n- `/docs/*` now redirects to `/guide/`\n- README explains the host configuration\n" +
        "  1. nested step one\n  2. nested step two\n\n> Reviewed with the docs team.\n\n```\nGET /docs/setup -> 301\n```\n";

    public static int Run(string directory, string? repository)
    {
        if (repository == null)
        {
            Console.Error.WriteLine("--shots --area changes needs --repo <checkout>");
            return 2;
        }
        Directory.CreateDirectory(directory);
        var clock = Stopwatch.StartNew();
        AppBuilder.Configure<App>()
            .UseSkia()
            .UseHarfBuzz()
            .UseHeadless(new AvaloniaHeadlessPlatformOptions { UseHeadlessDrawing = false })
            .WithInterFont()
            .SetupWithoutStarting();
        var settingsDirectory = Path.Combine(Path.GetTempPath(), $"simplegit-shots-changes-{Environment.ProcessId}");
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
                    var window = Open(settingsDirectory, preference, comparisons, width, height, repository);
                    if (window == null)
                        return 1;
                    written += States(window, directory, $"{theme}-{width}x{height}");
                    window.SetRenderScaling(1);
                    window.Close();
                    Pump(() => false, 30);
                }
                written += ConflictStates(settingsDirectory, preference, comparisons, directory, theme);
                written += SubmoduleStates(settingsDirectory, preference, comparisons, directory, theme);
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

    private static MainWindow? Open(string settingsDirectory, ThemePreference theme, ComparisonService comparisons, int width, int height,
        string repository, bool expectPending = true)
    {
        var settings = new SettingsStore(new SettingsLocation(Path.Combine(settingsDirectory, $"{Guid.NewGuid():N}.json")));
        settings.Load();
        settings.Update(s =>
        {
            s.Theme = theme;
            s.AuthorProfiles = [new Core.GitIdentity("Alex Morgan", "alex@example.invalid"), new Core.GitIdentity("Alex Morgan", "alex@work.example")];
            s.DefaultAuthorName = "Alex Morgan";
            s.DefaultAuthorEmail = "alex@example.invalid";
        });
        var window = new MainWindow(settings, Task.CompletedTask, comparisons, theme) { Width = width, Height = height };
        window.Show();
        window.Shell.Start(repository);
        Pump(() => window.Controller.Session != null || window.Shell.Operations.Error != null, 30_000);
        if (window.Controller.Session == null)
        {
            Console.Error.WriteLine($"Unable to open {repository}: {window.Shell.Operations.Error?.Summary}");
            return null;
        }
        var changes = window.Controller.Changes;
        Pump(() => changes.Comparison.Document is { Status: not ComparisonStatus.Loading } &&
                   (!expectPending || window.Shell.Composer.HasPendingCommit) && window.Shell.Composer.HasIdentity, 20_000);
        Pump(() => false, 200);
        return window;
    }

    private static int States(MainWindow window, string directory, string suffix)
    {
        var shell = window.Shell;
        var changes = shell.Changes;
        var composer = shell.Composer;
        var view = window.Sidebar.Changes;
        var count = 0;

        // Lists with staged and unstaged files, the unpushed strip, the composer with a draft.
        composer.Message = "Add redirect table for the old documentation URLs";
        Pump(() => false, 120);
        count += Capture(window, directory, $"changes-lists-{suffix}");

        // A CRLF last line that lost its line ending: the new side's line says "No newline at end of file".
        if (changes.Unstaged.FirstOrDefault(item => item.Path == "eol/crlf-to-nonl.txt") is { } noNewline)
        {
            changes.SetSelection(new ChangeSelection(ChangeSection.Unstaged, [noNewline], noNewline));
            Pump(() => changes.Comparison.Document is { Status: ComparisonStatus.Complete } document &&
                       document.Request.Path == noNewline.Path, 10_000);
            Pump(() => false, 120);
            count += Capture(window, directory, $"changes-no-newline-{suffix}");
        }

        // Multi-selection in Unstaged (the comparison shows the most recently added file).
        var unstaged = changes.Unstaged;
        if (unstaged.Count >= 3)
        {
            changes.SetSelection(new ChangeSelection(ChangeSection.Unstaged, [unstaged[0], unstaged[1], unstaged[2]], unstaged[2]));
            Pump(() => changes.Comparison.Document is { Status: not ComparisonStatus.Loading }, 10_000);
            Pump(() => false, 120);
            count += Capture(window, directory, $"changes-multiselect-{suffix}");

            // The file context menu with exact counts.
            var row = view.UnstagedList.ContainerFromItem(unstaged[1]) as Control ?? view.UnstagedList;
            var menu = (FlyoutBase)view.UnstagedList.ContextFlyout!;
            menu.ShowAt(row);
            Pump(() => false, 200);
            count += Capture(window, directory, $"changes-context-menu-{suffix}");
            menu.Hide();
            Pump(() => false, 80);
        }

        // Identity picker.
        window.Sidebar.Composer.ShowIdentityPicker();
        Pump(() => false, 200);
        count += Capture(window, directory, $"identity-picker-{suffix}");
        window.Sidebar.Composer.IdentityPicker?.Hide();
        Pump(() => false, 80);

        // Expanded editor: Write, then Preview.
        composer.Message = SampleMessage;
        _ = shell.Commands[ChangesCommands.ExpandEditor].ExecuteAsync();
        Pump(() => shell.Dialogs.Current is CommitEditorDialog, 2_000);
        Pump(() => false, 200);
        count += Capture(window, directory, $"editor-write-{suffix}");
        if (shell.Dialogs.Current is CommitEditorDialog editor)
        {
            editor.IsPreview = true;
            Pump(() => !editor.IsRendering && editor.Preview.Count > 0, 5_000);
            Pump(() => false, 200);
            count += Capture(window, directory, $"editor-preview-{suffix}");
            editor.Cancel();
        }
        Pump(() => false, 120);

        // Undo confirmation naming the commit.
        _ = shell.Commands[ChangesCommands.UndoLastCommit].ExecuteAsync();
        Pump(() => shell.Dialogs.Current is UndoCommitDialog, 2_000);
        Pump(() => false, 150);
        count += Capture(window, directory, $"undo-confirm-{suffix}");
        shell.Dialogs.Current?.Cancel();
        Pump(() => false, 80);
        composer.Message = "";
        return count;
    }

    /// <summary>A merge stopped with conflicts (<see cref="ConflictFixture"/>): both modified, and deleted on the other side.</summary>
    private static int ConflictStates(string settingsDirectory, ThemePreference preference, ComparisonService comparisons, string directory,
        string theme)
    {
        using var fixture = ConflictFixture.Create();
        var window = Open(settingsDirectory, preference, comparisons, 1270, 810, fixture.Root, expectPending: false);
        if (window == null)
            return 0;
        var changes = window.Controller.Changes;
        var count = 0;
        foreach (var (path, name) in new[] { ("src/both.txt", "both-modified"), ("deleted-there.txt", "deleted-there") })
        {
            if (changes.Unstaged.FirstOrDefault(item => item.Path == path) is not { } item)
                continue;
            changes.SetSelection(new ChangeSelection(ChangeSection.Unstaged, [item], item));
            Pump(() => changes.Comparison.Document is { IsComplete: true } document && document.Request.Path == path, 10_000);
            Pump(() => false, 150);
            count += Capture(window, directory, $"changes-conflict-{name}-{theme}-1270x810");
        }
        window.Close();
        Pump(() => false, 30);
        return count;
    }

    /// <summary>A submodule with changes inside (<see cref="SubmoduleFixture"/>): its row with the "changed inside" caption.</summary>
    private static int SubmoduleStates(string settingsDirectory, ThemePreference preference, ComparisonService comparisons, string directory,
        string theme)
    {
        using var fixture = SubmoduleFixture.Create();
        var window = Open(settingsDirectory, preference, comparisons, 1270, 810, fixture.Super, expectPending: false);
        if (window == null)
            return 0;
        var changes = window.Controller.Changes;
        Pump(() => changes.Unstaged.Any(item => item.ChangedInside) && !window.Controller.Submodules.IsBusy, 60_000);
        if (changes.Unstaged.FirstOrDefault(item => item.ChangedInside) is { } item)
        {
            changes.SetSelection(new ChangeSelection(ChangeSection.Unstaged, [item], item));
            Pump(() => changes.Comparison.Document is { IsComplete: true } document && document.Request.Path == item.Path, 10_000);
        }
        Pump(() => false, 150);
        var count = Capture(window, directory, $"changes-submodule-changed-inside-{theme}-1270x810");
        window.Close();
        Pump(() => false, 30);
        return count;
    }

    private static int Capture(MainWindow window, string directory, string name)
    {
        var count = 0;
        foreach (var scale in Scales)
        {
            window.SetRenderScaling(scale);
            Pump(() => false, 60);
            using var bitmap = window.CaptureRenderedFrame() ?? throw new InvalidOperationException("No frame was rendered.");
            var file = Path.Combine(directory, $"{name}@{scale:0.0}x.png");
            bitmap.Save(file);
            Console.WriteLine(file);
            count++;
        }
        window.SetRenderScaling(1);
        return count;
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
