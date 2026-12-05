using Avalonia;
using Avalonia.Controls;
using Avalonia.Headless;
using Avalonia.Media.Imaging;
using Avalonia.Styling;
using Avalonia.Threading;

namespace Lab;

internal static class Program
{
    public static int Main(string[] args)
    {
        var outDir = args.Length > 0 ? args[0] : "shots";
        Directory.CreateDirectory(outDir);
        AppBuilder.Configure<App>()
            .UseSkia()
            .UseHeadless(new AvaloniaHeadlessPlatformOptions { UseHeadlessDrawing = false })
            .WithInterFont()
            .SetupWithoutStarting();

        foreach (var (variant, name) in new[] { (ThemeVariant.Light, "light"), (ThemeVariant.Dark, "dark") })
        {
            Application.Current!.RequestedThemeVariant = variant;
            foreach (var view in new[] { "changes", "history", "flyout", "busy", "error", "welcome", "dialog", "editor" })
            {
                foreach (var (w, h, scale) in new[] { (1270, 810, 1.5), (1040, 608, 1.0) })
                {
                    if (view != "changes" && w == 1040)
                        continue;
                    var window = new MainMock(view) { Width = w, Height = h };
                    window.Show();
                    Dispatcher.UIThread.RunJobs();
                    AvaloniaHeadlessPlatform.ForceRenderTimerTick();
                    Dispatcher.UIThread.RunJobs();
                    var pixel = new PixelSize((int)(w * scale), (int)(h * scale));
                    using var bitmap = new RenderTargetBitmap(pixel, new Vector(96 * scale, 96 * scale));
                    bitmap.Render(window);
                    var file = Path.Combine(outDir, $"{view}-{name}-{w}x{h}@{scale:0.0}.png");
                    bitmap.Save(file);
                    Console.WriteLine(file);
                    window.Close();
                }
            }
        }
        return 0;
    }
}
