using System.Diagnostics;
using Avalonia;
using Avalonia.Headless;
using Avalonia.Media.Imaging;
using Avalonia.Styling;
using Avalonia.Threading;
using GitWorktreeClient.Workspace.Comparison;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Desktop.Shots;

/// <summary>
/// <c>--shots &lt;dir&gt; [--repo &lt;path&gt;]</c>: renders the real main window with real repository data through
/// Avalonia.Headless (Skia) for design review: light and dark, 1040×608 and 1270×810, scale 1.0/1.5/2.0,
/// Changes and History. Each window is rendered at each scale with <see cref="RenderTargetBitmap"/> at
/// 96 × scale DPI, so layout is in device-independent pixels exactly as on a scaled display.
/// </summary>
internal static class ShotRunner
{
    private static readonly (int Width, int Height)[] Sizes = [(1040, 608), (1270, 810)];
    private static readonly double[] Scales = [1.0, 1.5, 2.0];

    public static int Run(string directory, string? repository)
    {
        repository ??= Environment.CurrentDirectory;
        Directory.CreateDirectory(directory);
        var clock = Stopwatch.StartNew();
        AppBuilder.Configure<App>()
            .UseSkia()
            .UseHarfBuzz()
            .UseHeadless(new AvaloniaHeadlessPlatformOptions { UseHeadlessDrawing = false })
            .WithInterFont()
            .SetupWithoutStarting();

        // One comparison cache for every window: the second and later windows reuse completed comparisons.
        var comparisons = new ComparisonService();
        var written = 0;
        foreach (var (variant, theme) in new[] { (ThemeVariant.Light, "light"), (ThemeVariant.Dark, "dark") })
        {
            Application.Current!.RequestedThemeVariant = variant;
            foreach (var (width, height) in Sizes)
            {
                var window = new MainWindow(comparisons) { Width = width, Height = height };
                window.Show();
                window.Controller.Open(repository);
                Pump(() => window.Controller.Session != null || window.Controller.Error != null, 30_000);
                if (window.Controller.Error is { } error)
                {
                    Console.Error.WriteLine($"Unable to open {repository}: {error}");
                    return 1;
                }
                foreach (var view in new[] { WorkspaceView.Changes, WorkspaceView.History })
                {
                    if (view == WorkspaceView.History)
                        window.SelectView(WorkspaceView.History);
                    var pane = view == WorkspaceView.History ? window.HistoryComparison : window.ChangesComparison;
                    var workflow = view == WorkspaceView.History ? window.Controller.History.Comparison : window.Controller.Changes.Comparison;
                    Pump(() => workflow.Document is { Status: not ComparisonStatus.Loading } || workflow.Request == null && !workflow.IsLoading
                        && (view == WorkspaceView.Changes || !window.Controller.History.IsLoadingCommits && !window.Controller.History.IsLoadingFiles), 60_000);
                    // Let syntax colors for the visible range land.
                    WaitForTokens(pane.Diff.Document);
                    Pump(() => false, 120);
                    foreach (var scale in Scales)
                    {
                        // The compositor path a live window uses: scale the headless window and capture its frame.
                        window.SetRenderScaling(scale);
                        Pump(() => false, 60);
                        using var bitmap = window.CaptureRenderedFrame() ?? throw new InvalidOperationException("No frame was rendered.");
                        var file = Path.Combine(directory, $"{view.ToString().ToLowerInvariant()}-{theme}-{width}x{height}@{scale:0.0}x.png");
                        bitmap.Save(file);
                        written++;
                        Console.WriteLine(file);
                    }
                }
                window.SetRenderScaling(1);
                window.Close();
                Pump(() => false, 20);
            }
        }
        Console.WriteLine($"{written} screenshots in {clock.Elapsed.TotalSeconds:0.0} s");
        return 0;
    }

    private static void WaitForTokens(ComparisonDocument? document)
    {
        if (document == null)
            return;
        var stable = 0;
        var version = document.Tokens.Version;
        Pump(() =>
        {
            if (document.Tokens.Supported == false)
                return true;
            var now = document.Tokens.Version;
            stable = now == version && now > 0 ? stable + 1 : 0;
            version = now;
            return stable > 20;
        }, 5_000);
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
