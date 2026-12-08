using System.Diagnostics;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Headless;
using Avalonia.Input;
using Avalonia.Media.Imaging;
using Avalonia.Styling;
using Avalonia.VisualTree;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Header;
using SimpleGit.Workspace.Operations;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Settings;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// <c>--shots &lt;dir&gt; --area speedup</c>: "Speed up Git" on the header fixture, light and dark, at 1040×608 and
/// 1270×810, scale 1.0 and 1.5: the status row's notice with Undo (at rest, hovered, and a long one that trims), the
/// one-time offer with keyboard focus on Speed up, a write waiting behind a speed-up, the offer's progress, the Clone
/// dialog with its checkbox, and Repository settings with the checkbox (and for a bare repository, which has none to
/// change). Each status-row state is also written as a strip of the title and status rows.
/// </summary>
internal static class SpeedUpShots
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
                var window = new MainWindow(fixture.Settings(preference), Task.CompletedTask, null, preference) { Width = width, Height = height };
                window.Show();
                window.Shell.Start(fixture.Main);
                Pump(() => window.Controller.Session != null && window.Shell.Title.Remotes != null && !window.Shell.Operations.IsBusy, 30_000);
                Pump(() => false, 200);
                written += States(window, directory, suffix);
                window.Close();
                Pump(() => false, 30);
            }

            // A bare repository: Repository settings says why there is nothing to speed up.
            var bare = new MainWindow(fixture.Settings(preference), Task.CompletedTask, null, preference) { Width = 1270, Height = 810 };
            bare.Show();
            bare.Shell.Start(fixture.Origin);
            Pump(() => bare.Controller.Session is { Location.IsBare: true } && !bare.Shell.Operations.IsBusy, 30_000);
            written += RepositorySettings(bare, directory, $"speedup-repository-settings-bare-{theme}-1270x810", tick: false);
            bare.Close();
            Pump(() => false, 30);
        }
        SpeedUpCheck.StopDaemons(fixture.GitExecutable, fixture.Main);
        Console.WriteLine($"{written} screenshots in {clock.Elapsed.TotalSeconds:0.0} s");
        return 0;
    }

    private static int States(MainWindow window, string directory, string suffix)
    {
        var shell = window.Shell;
        var operations = shell.Operations;
        var count = 0;

        // After Add existing or Initialize: the notice with Undo, at rest and hovered.
        void ShowUndo() => operations.ShowNotice("Git speed-ups turned on for orchard",
            [new NoticeAction("Undo", () => { }, "Turn Git's speed-ups off again for orchard")]);
        ShowUndo();
        WaitForNotice(window, 1);
        count += Capture(window, directory, $"speedup-notice-undo-{suffix}", strip: true);
        // Shown again if anything replaced it meanwhile, and laid out again after the scale change.
        if (operations.Notice == null)
            ShowUndo();
        // A background read that shows in the row hides the notice until it ends.
        Pump(() => !operations.IsBusy && SpeedUpCheck.NoticeButtons(window) is [{ IsArrangeValid: true, Bounds.Width: > 0 }], 10_000);
        var undo = SpeedUpCheck.NoticeButtons(window).FirstOrDefault();
        if (undo == null)
            Console.WriteLine($"no Undo button to hover in {suffix}: notice {operations.Notice ?? "none"}");
        if (undo != null && undo.TranslatePoint(new Point(undo.Bounds.Width / 2, undo.Bounds.Height / 2), window) is { } over)
        {
            window.MouseMove(over);
            Pump(() => false, 100);
            // A scale change drops the hover: the pointer moves onto the button again at each scale.
            count += Capture(window, directory, $"speedup-notice-undo-hover-{suffix}", strip: true, () =>
            {
                window.MouseMove(new Point(over.X, over.Y + 1));
                window.MouseMove(over);
            });
            window.MouseMove(new Point(window.Bounds.Width / 2, 120));
            Pump(() => false, 60);
        }

        // A long repository name: the text trims, Undo stays whole beside it.
        operations.ShowNotice("Git speed-ups turned on for orchard-platform-services-monorepo-with-a-long-folder-name-for-the-2026-migration-of-the-payments-ledger-settlement-and-reconciliation-services-in-every-region",
            [new NoticeAction("Undo", () => { }, "Turn Git's speed-ups off again")]);
        WaitForNotice(window, 1);
        count += Capture(window, directory, $"speedup-notice-long-{suffix}", strip: true);

        // The one-time offer, keyboard focus on Speed up.
        operations.ShowNotice("Speed up Git for 3 repositories in your list?",
        [
            new NoticeAction("Speed up", () => { }, "Turn on Git's file monitor and untracked-files cache in each repository"),
            new NoticeAction("Not now", () => { }, "Keep Git as it is. Repository settings can turn it on later.")
        ]);
        WaitForNotice(window, 2);
        count += Capture(window, directory, $"speedup-offer-{suffix}", strip: true);
        SpeedUpCheck.NoticeButtons(window).FirstOrDefault()?.Focus(NavigationMethod.Tab);
        Pump(() => false, 100);
        count += Capture(window, directory, $"speedup-offer-focus-{suffix}", strip: true);
        window.TitleBar.FocusTarget.Focus(NavigationMethod.Pointer);
        operations.ShowNotice(null);

        // The offer's progress, then a commit waiting behind a speed-up.
        var batch = operations.Start("Speeding up Git for 3 repositories…", new OperationOptions());
        batch.Report("Speeding up Git · 2 of 3 · atlas (docs site)…", 1.0 / 3);
        Pump(() => operations.IsProgressVisible, 2_000);
        Pump(() => false, 120);
        count += Capture(window, directory, $"speedup-progress-{suffix}", strip: true);
        var commit = operations.Start("Committing…", OperationOptions.UncancellableWrite);
        commit.Report("Waiting for Git speed-ups on orchard…");
        Pump(() => operations.IsProgressVisible && ReferenceEquals(operations.Current, commit), 2_000);
        Pump(() => false, 120);
        count += Capture(window, directory, $"speedup-waiting-{suffix}", strip: true);
        commit.Complete();
        batch.Complete();
        Pump(() => !operations.IsBusy, 2_000);
        operations.ShowNotice(null);

        // Clone: the checkbox at the end of the form, ticked, with its hint.
        _ = shell.Commands[RepositoryCommands.Clone].ExecuteAsync();
        Pump(() => shell.Dialogs.Current is CloneDialog, 5_000);
        if (shell.Dialogs.Current is CloneDialog clone)
        {
            clone.Url.Text = "https://github.com/example/orchard.git";
            Pump(() => false, 200);
            count += Capture(window, directory, $"speedup-clone-{suffix}", strip: false);
            clone.Cancel();
            Pump(() => !shell.Dialogs.IsOpen, 2_000);
        }

        count += RepositorySettings(window, directory, $"speedup-repository-settings-{suffix}", tick: true);
        return count;
    }

    /// <summary>Repository settings once the speed-ups were read (ticked when <paramref name="tick"/>), then cancelled.</summary>
    private static int RepositorySettings(MainWindow window, string directory, string name, bool tick)
    {
        var feature = window.Shell.SettingsFeature;
        _ = feature.OpenRepositorySettingsAsync();
        Pump(() => feature.OpenRepositoryDialog is { } dialog && (dialog.CanChangeSpeedUp || dialog.SpeedUpHint != SpeedUpFeature.Hint(feature.SpeedUp.Os))
                   && !dialog.IsWorking, 30_000);
        var count = 0;
        if (feature.OpenRepositoryDialog is { } open)
        {
            if (tick && open.CanChangeSpeedUp)
                open.SpeedUp = true;
            Pump(() => false, 200);
            count += Capture(window, directory, name, strip: false);
            open.Cancel();
            Pump(() => !window.Shell.Dialogs.IsOpen, 2_000);
        }
        return count;
    }

    /// <summary>Waits until the row is idle (a background read shown in it hides the notice) with its buttons laid out.</summary>
    private static void WaitForNotice(MainWindow window, int buttons)
    {
        Pump(() => !window.Shell.Operations.IsBusy && SpeedUpCheck.NoticeButtons(window) is { } shown && shown.Count == buttons &&
                   shown.All(button => button.IsArrangeValid && button.Bounds.Width > 0), 10_000);
        Pump(() => false, 100);
    }

    private static int Capture(MainWindow window, string directory, string name, bool strip, Action? afterScale = null)
    {
        var count = 0;
        foreach (var scale in Scales)
        {
            window.SetRenderScaling(scale);
            Pump(() => false, 80);
            if (afterScale != null)
            {
                afterScale();
                Pump(() => false, 80);
            }
            using var bitmap = window.CaptureRenderedFrame() ?? throw new InvalidOperationException("No frame was rendered.");
            var file = Path.Combine(directory, $"{name}@{scale:0.0}x.png");
            bitmap.Save(file, PngBitmapEncoderOptions.Default);
            Console.WriteLine(file);
            count++;
            if (!strip)
                continue;
            // The title and the status row under it (the top 72 px), easier to review. The source is in pixels.
            var height = (int)Math.Round(72 * scale);
            var width = bitmap.PixelSize.Width;
            using var band = new RenderTargetBitmap(new PixelSize(width, height), new Vector(96, 96));
            using (var context = band.CreateDrawingContext())
                context.DrawImage(bitmap, new Rect(0, 0, width, height), new Rect(0, 0, width, height));
            var stripFile = Path.Combine(directory, $"{name}-strip@{scale:0.0}x.png");
            band.Save(stripFile, PngBitmapEncoderOptions.Default);
            Console.WriteLine(stripFile);
            count++;
        }
        window.SetRenderScaling(1);
        return count;
    }

    private static void Pump(Func<bool> done, int timeoutMs) => HeaderShots.Pump(done, timeoutMs);
}
