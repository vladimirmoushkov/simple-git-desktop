using System.Diagnostics;
using Avalonia;
using SimpleGit.Desktop.Platform;
using SimpleGit.Desktop.Shots;
using SimpleGit.Workspace.Settings;
using SimpleGit.Workspace.Diagnostics;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Desktop;

internal sealed record LaunchOptions(string? Repository, string? Bench, string? ShotsDirectory);

internal static class Program
{
    public static LaunchOptions Options { get; private set; } = new(null, null, null);

    /// <summary>The settings store; read on a worker from the start of Main so it overlaps Avalonia setup.</summary>
    public static SettingsStore Settings { get; private set; } = null!;
    public static Task SettingsLoaded { get; private set; } = Task.CompletedTask;

    /// <summary>The first checkout's open and status read, started before Avalonia initializes (StartupRead).</summary>
    public static StartupRead? Startup { get; private set; }

    [STAThread]
    public static int Main(string[] args)
    {
        // The header self-check's slowed Git (Shots/SlowGit.cs): only in Git commands that self-check starts.
        if (SlowGit.TryRun(args, out var slowGitExit))
            return slowGitExit;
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
        var selfCheck = false;
        string? area = null;
        string? large = null;
        for (var index = 0; index < args.Length; index++)
        {
            switch (args[index])
            {
                case "--shots" when index + 1 < args.Length:
                    shots = args[++index];
                    break;
                case "--selfcheck":
                    selfCheck = true;
                    break;
                case "--area" when index + 1 < args.Length:
                    area = args[++index];
                    break;
                case "--repo" when index + 1 < args.Length:
                    repository = args[++index];
                    break;
                case "--large" when index + 1 < args.Length:
                    large = args[++index];
                    break;
                case "--runs" or "--modes" or "--out" when index + 1 < args.Length:
                    index++; // values of --refresh-bench
                    break;
                default:
                    if (!args[index].StartsWith("--", StringComparison.Ordinal))
                        repository ??= args[index];
                    break;
            }
        }
        var bench = PerfTrace.BenchScenario;
        Options = new LaunchOptions(repository, bench, shots);

        // Headless: Git processes and times of the activation refresh and of F5 (Bench/RefreshBench.cs).
        if (args.Contains("--refresh-bench"))
            return Bench.RefreshBench.Run(repository, args);

        // Headless renders and checks, one scheme for every area (Shots/AreaRunner.cs):
        // --shots <dir> --area <shell|header|changes|settings|history>, --selfcheck --area <name|all>, --large <checkout>.
        if (shots != null)
            return AreaRunner.RunShots(area, shots, repository, large);
        if (selfCheck)
            return AreaRunner.RunSelfCheck(area, repository, large);

        Settings = new SettingsStore(SettingsLocation.Resolve());
        SettingsLoaded = Task.Run(Settings.Load);
        // Git discovery, the repository open and the status read overlap Avalonia's setup and the window's construction.
        Startup = StartupRead.Start(new SystemGitDiscovery(), Settings, SettingsLoaded, repository);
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
        // OS-specific options (Linux software rendering, Win32 diagnostics) live in Platform/.
        builder = PlatformBootstrap.Configure(builder);
        return builder;
    }
}
