using Avalonia;
using Avalonia.Controls.ApplicationLifetimes;
using Avalonia.Markup.Xaml;
using SimpleGit.Desktop.Bench;
using SimpleGit.Desktop.Platform;
using SimpleGit.Workspace.Diagnostics;
using SimpleGit.Workspace.Syntax;

namespace SimpleGit.Desktop;

public sealed class App : Application
{
    public override void Initialize()
    {
        PerfTrace.Phase("app-initialize");
        Input.AccessKeys.Install();
        AvaloniaXamlLoader.Load(this);
        PerfTrace.Phase("app-resources-loaded");
    }

    public override void OnFrameworkInitializationCompleted()
    {
        if (ApplicationLifetime is IClassicDesktopStyleApplicationLifetime desktop)
        {
            var options = Program.Options;
            PerfTrace.Phase("window-create");
            var window = new MainWindow(Program.Settings, Program.SettingsLoaded, null, null, Program.Startup);
            PerfTrace.Phase("window-created");
            desktop.MainWindow = window;
            if (PerfTrace.Enabled)
                TraceProbes.Attach(window);
            if (options.Bench is { } scenario)
                BenchDriver.Start(window, scenario, desktop);
            else
            {
                // The update check's only HTTP client: handed over here, by the real start alone, so the self-checks,
                // renders, benchmarks and tests (which never come through here) never reach the network. The check
                // itself stays off in the Microsoft Store edition and when Settings turns it off.
                window.Shell.Updates.Enable(new HttpFetcher());
            }
            window.Shell.Start(options.Repository);
            SyntaxService.Shared.Prewarm();
        }
        base.OnFrameworkInitializationCompleted();
    }
}
