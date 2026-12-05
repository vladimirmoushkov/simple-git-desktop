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
        var bench = Environment.GetEnvironmentVariable("GWC_BENCH") is { Length: > 0 } scenario ? scenario : null;
        Options = new LaunchOptions(repository, bench, shots);

        if (shots != null)
            return ShotRunner.Run(shots, repository);

        try
        {
            return BuildAvaloniaApp().StartWithClassicDesktopLifetime(args);
        }
        finally
        {
            PerfTrace.FlushAsync().GetAwaiter().GetResult();
        }
    }

    // Used by the previewer and by the desktop entry point.
    public static AppBuilder BuildAvaloniaApp() =>
        AppBuilder.Configure<App>()
            .UsePlatformDetect()
            .WithInterFont()
            .LogToTrace();
}
