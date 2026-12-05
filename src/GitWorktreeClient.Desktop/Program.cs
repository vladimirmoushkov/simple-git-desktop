using System.Diagnostics;
using Avalonia;
using GitWorktreeClient.Desktop.Shots;
using GitWorktreeClient.Workspace.Diagnostics;

namespace GitWorktreeClient.Desktop;

internal sealed record LaunchOptions(string? Repository, string? Bench, string? ShotsDirectory);

internal static class Program
{
    public static LaunchOptions Options { get; private set; } = new(null, null, null);

    [STAThread]
    public static int Main(string[] args)
    {
        if (PerfTrace.Enabled)
        {
            using var process = Process.GetCurrentProcess();
            var started = (process.StartTime.ToUniversalTime() - DateTime.UnixEpoch).TotalMilliseconds;
            PerfTrace.Write("start", w =>
            {
                w.WriteNumber("processStartUtc", Math.Round(started, 3));
                w.WriteString("os", System.Runtime.InteropServices.RuntimeInformation.OSDescription);
                w.WriteString("runtime", System.Runtime.InteropServices.RuntimeInformation.FrameworkDescription);
            });
        }

        string? repository = null;
        string? shots = null;
        for (var index = 0; index < args.Length; index++)
        {
            switch (args[index])
            {
                case "--shots" when index + 1 < args.Length:
                    shots = args[++index];
                    break;
                case "--repo" when index + 1 < args.Length:
                    repository = args[++index];
                    break;
                default:
                    if (!args[index].StartsWith("--", StringComparison.Ordinal))
                        repository ??= args[index];
                    break;
            }
        }
        var bench = PerfTrace.BenchScenario;
        Options = new LaunchOptions(repository, bench, shots);

        if (shots != null)
            return ShotRunner.Run(shots, repository);

        try
        {
            PerfTrace.Phase("main");
            return BuildAvaloniaApp().StartWithClassicDesktopLifetime(args);
        }
        finally
        {
            PerfTrace.FlushAsync().GetAwaiter().GetResult();
        }
    }

    // Used by the previewer and by the desktop entry point.
    public static AppBuilder BuildAvaloniaApp()
    {
        var builder = AppBuilder.Configure<App>()
            .UsePlatformDetect()
            .WithInterFont()
            // The bundled Inter is the default family on every OS, so metrics match and a minimal Linux
            // install without system fonts still starts.
            .With(new Avalonia.Media.FontManagerOptions { DefaultFamilyName = "fonts:Inter#Inter" })
            .LogToTrace();
        if (OperatingSystem.IsLinux() && Environment.GetEnvironmentVariable("GWC_RENDER") == "software")
            builder = builder.With(new X11PlatformOptions { RenderingMode = [X11RenderingMode.Software] });
        // Diagnostics only: GWC_RENDER=software|angle|wgl|vulkan and GWC_COMPOSITION=winui|dcomp|lowlatency|redirection.
        if (OperatingSystem.IsWindows() && (Environment.GetEnvironmentVariable("GWC_RENDER") is { Length: > 0 } ||
                                           Environment.GetEnvironmentVariable("GWC_COMPOSITION") is { Length: > 0 }))
        {
            var options = new Win32PlatformOptions();
            switch (Environment.GetEnvironmentVariable("GWC_RENDER"))
            {
                case "software": options.RenderingMode = [Win32RenderingMode.Software]; break;
                case "angle": options.RenderingMode = [Win32RenderingMode.AngleEgl]; break;
                case "wgl": options.RenderingMode = [Win32RenderingMode.Wgl]; break;
                case "vulkan": options.RenderingMode = [Win32RenderingMode.Vulkan]; break;
            }
            switch (Environment.GetEnvironmentVariable("GWC_COMPOSITION"))
            {
                case "winui": options.CompositionMode = [Win32CompositionMode.WinUIComposition]; break;
                case "dcomp": options.CompositionMode = [Win32CompositionMode.DirectComposition]; break;
                case "lowlatency": options.CompositionMode = [Win32CompositionMode.LowLatencyDxgiSwapChain]; break;
                case "redirection": options.CompositionMode = [Win32CompositionMode.RedirectionSurface]; break;
            }
            builder = builder.With(options);
        }
        else if (OperatingSystem.IsWindows() && PerfTrace.Enabled)
        {
            // Record which adapter ANGLE/D3D11 is offered (diagnostics for runs on a private desktop).
            builder = builder.With(new Win32PlatformOptions
            {
                GraphicsAdapterSelectionCallback = adapters =>
                {
                    PerfTrace.Write("adapters", w =>
                    {
                        w.WriteStartArray("names");
                        foreach (var adapter in adapters)
                            w.WriteStringValue(adapter.Description);
                        w.WriteEndArray();
                    });
                    return 0;
                }
            });
        }
        return builder;
    }
}
