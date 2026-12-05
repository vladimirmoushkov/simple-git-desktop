using System.Diagnostics;
using Avalonia;
using GitWorktreeClient.Desktop.Platform;
using GitWorktreeClient.Desktop.Shots;
using GitWorktreeClient.Workspace.Settings;
using GitWorktreeClient.Workspace.Diagnostics;

namespace GitWorktreeClient.Desktop;

internal sealed record LaunchOptions(string? Repository, string? Bench, string? ShotsDirectory);

internal static class Program
{
    public static LaunchOptions Options { get; private set; } = new(null, null, null);

    /// <summary>The settings store; read on a worker from the start of Main so it overlaps Avalonia setup.</summary>
    public static SettingsStore Settings { get; private set; } = null!;
    public static Task SettingsLoaded { get; private set; } = Task.CompletedTask;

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
        string? changesShots = null;
        var selfCheck = false;
        string? area = null;
        var changesCheck = false;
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
                // Changes feature: its own renders and interaction checks (Shots/ChangesShots.cs, ChangesSelfCheck.cs).
                case "--shots-changes" when index + 1 < args.Length:
                    changesShots = args[++index];
                    break;
                case "--selfcheck-changes":
                    changesCheck = true;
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

        // --area header: the title bar's renders and checks (repositories, worktrees, branches, sync) on a disposable fixture.
        if (shots != null && area == "settings")
            return SettingsShots.Run(shots);
        if (selfCheck && area == "settings")
            return SettingsSelfCheck.Run();
        if (shots != null)
            return area == "header" ? HeaderShots.Run(shots) : ShotRunner.Run(shots, repository);
        if (selfCheck)
            return area == "header" ? HeaderSelfCheck.Run() : SelfCheck.Run(repository);
        if (changesShots != null)
            return ChangesShots.Run(changesShots, repository);
        if (changesCheck)
            return ChangesSelfCheck.Run(repository);

        Settings = new SettingsStore(SettingsLocation.Resolve());
        SettingsLoaded = Task.Run(Settings.Load);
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
