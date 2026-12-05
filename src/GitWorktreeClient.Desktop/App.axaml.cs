using Avalonia;
using Avalonia.Controls.ApplicationLifetimes;
using Avalonia.Markup.Xaml;
using GitWorktreeClient.Desktop.Bench;
using GitWorktreeClient.Workspace.Diagnostics;
using GitWorktreeClient.Workspace.Syntax;

namespace GitWorktreeClient.Desktop;

public sealed class App : Application
{
    public override void Initialize() => AvaloniaXamlLoader.Load(this);

    public override void OnFrameworkInitializationCompleted()
    {
        if (ApplicationLifetime is IClassicDesktopStyleApplicationLifetime desktop)
        {
            var options = Program.Options;
            var window = new MainWindow();
            desktop.MainWindow = window;
            if (PerfTrace.Enabled)
                TraceProbes.Attach(window);
            if (options.Bench is { } scenario)
                BenchDriver.Start(window, scenario, desktop);
            if (options.Repository is { } path)
                window.Controller.Open(path);
            SyntaxService.Shared.Prewarm();
        }
        base.OnFrameworkInitializationCompleted();
    }
}
