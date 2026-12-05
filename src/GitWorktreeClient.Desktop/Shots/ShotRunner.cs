using System.Diagnostics;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Controls.Documents;
using Avalonia.Headless;
using Avalonia.Layout;
using Avalonia.Markup.Xaml;
using Avalonia.Markup.Xaml.MarkupExtensions;
using Avalonia.Media;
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
            written += WriteIconSheet(directory, theme);
        }
        Console.WriteLine($"{written} screenshots in {clock.Elapsed.TotalSeconds:0.0} s");
        return 0;
    }

    /// <summary>
    /// Contact sheet of every icon in Theme/Icons.axaml at 16 px and 32 px with its key, drawn by the shared
    /// <see cref="Controls.Icon"/> control (stroked, 2 grid units, round caps), at scale 1.0 and 2.0.
    /// </summary>
    private static int WriteIconSheet(string directory, string theme)
    {
        var icons = (ResourceDictionary)AvaloniaXamlLoader.Load(new Uri("avares://GitWorktreeClient.Desktop/Theme/Icons.axaml"));
        var names = icons.Keys.OfType<string>().Where(key => icons[key] is Geometry).OrderBy(key => key, StringComparer.Ordinal).ToArray();
        var panel = new WrapPanel { Margin = new Thickness(16) };
        foreach (var name in names)
        {
            var geometry = (Geometry)icons[name]!;
            var tile = new Border
            {
                Width = 148, Height = 76, Margin = new Thickness(0, 0, 8, 8), CornerRadius = new CornerRadius(6),
                BorderThickness = new Thickness(1), Padding = new Thickness(10, 8),
                [!Border.BorderBrushProperty] = new DynamicResourceExtension("GwcLine"),
                [!Border.BackgroundProperty] = new DynamicResourceExtension("GwcSurfaceBg"),
                Child = new StackPanel
                {
                    Spacing = 6,
                    Children =
                    {
                        new StackPanel
                        {
                            Orientation = Orientation.Horizontal, Spacing = 14,
                            Children =
                            {
                                new Controls.Icon { Data = geometry, Size = 16, VerticalAlignment = VerticalAlignment.Center },
                                new Controls.Icon { Data = geometry, Size = 32, VerticalAlignment = VerticalAlignment.Center }
                            }
                        },
                        new TextBlock { Text = name.StartsWith("Icon", StringComparison.Ordinal) ? name[4..] : name, FontSize = 11 }
                    }
                }
            };
            panel.Children.Add(tile);
        }
        var window = new Window
        {
            Width = 1300, Height = 16 + (names.Length + 7) / 8 * 84 + 24, Content = panel,
            [!Window.BackgroundProperty] = new DynamicResourceExtension("GwcPanelBg"),
            [!TextElement.ForegroundProperty] = new DynamicResourceExtension("GwcText"),
            [!TextElement.FontFamilyProperty] = new DynamicResourceExtension("GwcUiFont")
        };
        window.Show();
        var count = 0;
        foreach (var scale in new[] { 1.0, 2.0 })
        {
            window.SetRenderScaling(scale);
            Pump(() => false, 80);
            using var bitmap = window.CaptureRenderedFrame() ?? throw new InvalidOperationException("No frame was rendered.");
            var file = Path.Combine(directory, $"icons-{theme}@{scale:0.0}x.png");
            bitmap.Save(file);
            Console.WriteLine($"{file} ({names.Length} icons)");
            count++;
        }
        window.Close();
        return count;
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
