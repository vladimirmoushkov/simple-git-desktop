using System.Diagnostics;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Headless;
using Avalonia.Media.Imaging;
using Avalonia.Styling;
using GitWorktreeClient.Workspace.Header;
using GitWorktreeClient.Workspace.Platform;
using GitWorktreeClient.Workspace.Settings;

namespace GitWorktreeClient.Desktop.Shots;

/// <summary>
/// Renders the sync button's commits card and the Commit button's label on <see cref="SyncFixture"/>, light and dark,
/// scale 1.0 and 1.5, for design review: the card with commits to push (two, and nine: "and 3 more"), to pull, both,
/// up to date and for a branch without an upstream, each as the whole window and as a crop of the title's right side;
/// the composer on <c>feature/heat-wave</c>, a long branch and a detached HEAD at sidebar widths 258 and 382 (the long
/// one also at 540) and at the minimum window (1040×608), as the whole window and as a crop of the composer. Part of <c>--shots</c> (ShotRunner); <c>--shots
/// &lt;dir&gt; --area sync</c> renders only these.
/// </summary>
internal static class SyncShots
{
    private static readonly double[] Scales = [1.0, 1.5];

    /// <summary><c>--shots &lt;dir&gt; --area sync</c>.</summary>
    public static int Run(string directory)
    {
        AppBuilder.Configure<App>()
            .UseSkia()
            .UseHarfBuzz()
            .UseHeadless(new AvaloniaHeadlessPlatformOptions { UseHeadlessDrawing = false })
            .WithInterFont()
            .SetupWithoutStarting();
        var clock = Stopwatch.StartNew();
        var written = Render(directory);
        Console.WriteLine($"{written} screenshots in {clock.Elapsed.TotalSeconds:0.0} s");
        return 0;
    }

    /// <summary>Renders every state into <paramref name="directory"/> (Avalonia is set up by the caller).</summary>
    public static int Render(string directory)
    {
        Directory.CreateDirectory(directory);
        using var fixture = SyncFixture.Create();
        var written = 0;
        foreach (var (variant, theme, preference) in new[]
                 {
                     (ThemeVariant.Light, "light", ThemePreference.Light), (ThemeVariant.Dark, "dark", ThemePreference.Dark)
                 })
        {
            Application.Current!.RequestedThemeVariant = variant;
            written += Cards(fixture, directory, theme, preference);
            written += Composer(fixture, directory, theme, preference);
        }
        return written;
    }

    private static int Cards(SyncFixture fixture, string directory, string theme, ThemePreference preference)
    {
        var window = Open(fixture, preference, 1270, 810, fixture.Main, 382);
        var count = 0;
        foreach (var (name, path) in new[]
                 {
                     ("ahead", fixture.Ahead), ("ahead-many", fixture.Many), ("behind", fixture.Behind), ("diverged", fixture.Diverged),
                     ("up-to-date", fixture.Main), ("publish", fixture.Publish)
                 })
        {
            Switch(window, path);
            if (name == "up-to-date")
                fixture.FetchedAgo(TimeSpan.FromMinutes(12));
            var card = window.Shell.Title.SyncCard;
            Rest(window);
            Pump(() => !card.IsOpen, 2_000);
            // Hover until the card is open with its commits, again at each scale: a popup opened before the window's
            // scale changed is not drawn at the new scale in the headless renderer, so it is opened at that scale.
            void Hover(double scale)
            {
                Rest(window);
                Pump(() => !card.IsOpen, 2_000);
                window.MouseMove(Centre(window, window.TitleBar.SyncButton));
                Pump(() => card.IsOpen && !card.IsReading &&
                           card.Content.Sections.All(section => section.Rows.All(row => row.Kind != SyncCardRowKind.Blank)), 30_000);
                Pump(() => false, 250);
            }
            count += Capture(window, directory, $"sync-card-{name}-{theme}-1270x810", CardRegion(window), Hover);
        }
        Rest(window);
        Close(window);
        return count;
    }

    private static int Composer(SyncFixture fixture, string directory, string theme, ThemePreference preference)
    {
        var count = 0;
        foreach (var (name, path) in new[] { ("normal", fixture.HeatWave), ("long", fixture.Long), ("detached", fixture.Detached) })
        {
            foreach (var (width, height, sidebar) in new[] { (1270, 810, 382), (1270, 810, 258), (1270, 810, 540), (1040, 608, 382) })
            {
                // Every branch at the default and the narrowest sidebar and at the minimum window; the long one also at 540.
                if (name != "long" && sidebar == 540)
                    continue;
                var window = Open(fixture, preference, width, height, path, sidebar);
                window.Shell.Composer.Message = "Point the old blog URLs at the archive";
                Pump(() => window.Shell.Composer.CanCommit, 15_000);
                Pump(() => false, 200);
                count += Capture(window, directory, $"composer-{name}-{theme}-{width}x{height}-sidebar{sidebar}", ComposerRegion(window));
                Close(window);
            }
        }
        return count;
    }

    private static MainWindow Open(SyncFixture fixture, ThemePreference theme, int width, int height, string path, double sidebar)
    {
        var window = new MainWindow(fixture.Settings(theme), Task.CompletedTask, null, theme) { Width = width, Height = height };
        window.Show();
        window.Root.ColumnDefinitions[0].Width = new GridLength(sidebar);
        window.Shell.Start(path);
        Wait(window, path);
        return window;
    }

    private static void Switch(MainWindow window, string path)
    {
        Rest(window);
        window.Controller.Open(path);
        Wait(window, path);
    }

    private static void Wait(MainWindow window, string path)
    {
        Pump(() => window.Controller.Session is { } session && PathKeys.Same(session.CheckoutPath, path) &&
                   window.Shell.Title.Remotes != null && !window.Shell.Operations.IsBusy &&
                   window.Shell.Title.Sync.Verb is not (SyncVerb.Pending or SyncVerb.None), 30_000);
        Pump(() => window.Shell.Composer.HasIdentity, 10_000);
        Pump(() => false, 300);
    }

    /// <summary>The title's right side and the card under it, in window coordinates.</summary>
    private static Rect CardRegion(MainWindow window)
    {
        const double width = 640;
        return new Rect(Math.Max(0, window.Bounds.Width - width), 0, width, Math.Min(window.Bounds.Height, 400));
    }

    /// <summary>The composer with some of the lists above it.</summary>
    private static Rect ComposerRegion(MainWindow window)
    {
        var composer = window.Sidebar.Composer;
        var origin = composer.TranslatePoint(default, window) ?? default;
        var top = Math.Max(0, origin.Y - 60);
        return new Rect(0, top, Math.Min(window.Bounds.Width, origin.X + composer.Bounds.Width + 120), Math.Min(window.Bounds.Height - top, composer.Bounds.Height + 84));
    }

    private static void Rest(MainWindow window)
    {
        var chips = window.TitleBar.FindControl<Controls.ShrinkPanel>("Chips")!;
        window.MouseMove(chips.TranslatePoint(new Point(chips.Bounds.Width + 16, 22), window) ?? new Point(700, 22));
        Pump(() => false, 30);
    }

    private static Point Centre(Window window, Control control) =>
        control.TranslatePoint(new Point(control.Bounds.Width / 2, control.Bounds.Height / 2), window) ?? default;

    /// <summary>The whole window, then <paramref name="crop"/> of it, at each scale.</summary>
    private static int Capture(MainWindow window, string directory, string name, Rect crop, Action<double>? ready = null)
    {
        var count = 0;
        foreach (var scale in Scales)
        {
            window.SetRenderScaling(scale);
            Pump(() => false, 120);
            if (ready != null)
            {
                ready(scale);
                Pump(() => false, 60);
            }
            using var frame = window.CaptureRenderedFrame() ?? throw new InvalidOperationException("No frame was rendered.");
            var file = Path.Combine(directory, $"{name}@{scale:0.0}x.png");
            frame.Save(file);
            Console.WriteLine(file);
            var pixels = new PixelRect((int)Math.Round(crop.X * scale), (int)Math.Round(crop.Y * scale),
                (int)Math.Round(crop.Width * scale), (int)Math.Round(crop.Height * scale));
            pixels = pixels.Intersect(new PixelRect(frame.PixelSize));
            using var part = new RenderTargetBitmap(pixels.Size, new Vector(96, 96));
            // The frame is at 96 DPI, so its size is in pixels: the crop is copied 1:1.
            using (var context = part.CreateDrawingContext())
                context.DrawImage(frame, new Rect(pixels.X, pixels.Y, pixels.Width, pixels.Height), new Rect(0, 0, pixels.Width, pixels.Height));
            var cropFile = Path.Combine(directory, $"{name}-crop@{scale:0.0}x.png");
            part.Save(cropFile);
            Console.WriteLine(cropFile);
            count += 2;
        }
        window.SetRenderScaling(1);
        Pump(() => false, 60);
        return count;
    }

    private static void Close(MainWindow window)
    {
        window.SetRenderScaling(1);
        window.Close();
        Pump(() => false, 30);
    }

    private static void Pump(Func<bool> done, int timeoutMs) => HeaderShots.Pump(done, timeoutMs);
}
