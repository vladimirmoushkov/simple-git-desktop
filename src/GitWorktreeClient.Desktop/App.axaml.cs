using Avalonia;
using Avalonia.Controls.ApplicationLifetimes;
using Avalonia.Markup.Xaml;
using GitWorktreeClient.Desktop.Bench;
using GitWorktreeClient.Workspace.Diagnostics;
using GitWorktreeClient.Workspace.Syntax;

namespace GitWorktreeClient.Desktop;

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
            window.Shell.Start(options.Repository);
            SyntaxService.Shared.Prewarm();
        }
        base.OnFrameworkInitializationCompleted();
    }
}
