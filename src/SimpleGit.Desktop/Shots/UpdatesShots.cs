using Avalonia;
using Avalonia.Controls;
using Avalonia.Headless;
using Avalonia.Input;
using Avalonia.Media.Imaging;
using Avalonia.VisualTree;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Settings;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// Part of <c>--shots &lt;dir&gt; --area settings</c>: Settings scrolled to its About group (the version, Copy
/// diagnostics, "Check for updates" and its hint), the same after Copy diagnostics, and the status row's update notice
/// from a fake release answer (<see cref="UpdatesCheck.FakeReleases"/>, no network) at rest, with Download hovered and
/// with keyboard focus on Skip this version, each also as a strip of the title and status rows.
/// </summary>
internal static class UpdatesShots
{
    private static readonly double[] Scales = [1.0, 1.5];

    public static int Render(MainWindow window, string directory, string suffix)
    {
        var shell = window.Shell;
        var feature = shell.SettingsFeature;
        var dialogs = shell.Dialogs;
        var count = 0;

        // Settings, scrolled to the About group; then after Copy diagnostics (the headless clipboard, never the system's).
        feature.SetTools(Task.FromResult(SettingsShots.Catalog));
        _ = feature.OpenSettingsAsync();
        Pump(() => dialogs.Current is SettingsDialog { IsDiscovering: false }, 10_000);
        var settings = dialogs.Current as SettingsDialog;
        ScrollToEnd(window);
        count += Capture(window, directory, $"settings-about-{suffix}", strip: false);
        _ = feature.CopyDiagnosticsAsync();
        Pump(() => settings?.DiagnosticsHint == SettingsDialog.DiagnosticsCopiedText || shell.Operations.HasError, 15_000);
        ScrollToEnd(window);
        count += Capture(window, directory, $"settings-diagnostics-copied-{suffix}", strip: false);
        while (dialogs.Current is { } open)
        {
            open.Cancel();
            Pump(() => false, 30);
        }
        shell.Operations.ShowNotice(null);

        // The update notice through the real check, answered by a fake client.
        if (PackagedApp.IsPackaged)
        {
            Console.WriteLine("The Microsoft Store edition never checks for updates: no notice to render.");
            return count;
        }
        // The next minor release after this build, whatever its version.
        var next = ReleaseVersion.Running is { } version ? $"v{version.Major}.{version.Minor + 1}.0" : "v0.35.0";
        shell.Updates.Enable(new UpdatesCheck.FakeReleases(next));
        shell.Settings.Update(stored => stored.LastUpdateCheck = null);
        var outcome = shell.Updates.CheckIfDueAsync();
        Pump(() => outcome.IsCompleted && !shell.Operations.IsBusy && SpeedUpCheck.NoticeButtons(window) is { Count: 2 } buttons &&
                   buttons.All(button => button.IsArrangeValid && button.Bounds.Width > 0), 15_000);
        Pump(() => false, 100);
        if (shell.Operations.Notice is not { } notice || !notice.EndsWith("is available", StringComparison.Ordinal))
        {
            Console.WriteLine($"no update notice to render in {suffix}: {shell.Operations.Notice ?? "none"}");
            return count;
        }
        count += Capture(window, directory, $"update-notice-{suffix}", strip: true);

        var download = SpeedUpCheck.NoticeButtons(window).FirstOrDefault();
        if (download != null && download.TranslatePoint(new Point(download.Bounds.Width / 2, download.Bounds.Height / 2), window) is { } over)
        {
            window.MouseMove(over);
            Pump(() => false, 100);
            // A scale change drops the hover: the pointer moves onto the button again at each scale.
            count += Capture(window, directory, $"update-notice-hover-{suffix}", strip: true, () =>
            {
                window.MouseMove(new Point(over.X, over.Y + 1));
                window.MouseMove(over);
            });
            window.MouseMove(new Point(window.Bounds.Width / 2, 120));
            Pump(() => false, 60);
        }
        SpeedUpCheck.NoticeButtons(window).LastOrDefault()?.Focus(NavigationMethod.Tab);
        Pump(() => false, 100);
        count += Capture(window, directory, $"update-notice-focus-{suffix}", strip: true);
        window.TitleBar.FocusTarget.Focus(NavigationMethod.Pointer);
        shell.Operations.ShowNotice(null);
        shell.Updates.Dispose();
        return count;
    }

    private static void ScrollToEnd(MainWindow window)
    {
        Pump(() => false, 100);
        if (window.DialogLayer.GetVisualDescendants().OfType<ScrollViewer>().FirstOrDefault(viewer => viewer.Name == "Body") is { } body)
            body.ScrollToEnd();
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
