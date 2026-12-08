using System.Diagnostics;
using Avalonia;
using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Headless;
using Avalonia.Input;
using Avalonia.VisualTree;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Header;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Settings;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// "Speed up Git" in the real window, headless: the Clone checkbox and its hint, the one-time offer in the status row
/// (its buttons, their names, keyboard use, asked once), a notice whose text trims while its button stays whole at the
/// minimum width (header area); and Repository settings' checkbox read behind the dialog, applied after Save and checked
/// with the Git CLI, then turned off again (settings area). Every file monitor daemon a step starts is stopped.
/// </summary>
internal static class SpeedUpCheck
{
    /// <summary>Header area steps; <paramref name="window"/> is open on the fixture's main checkout.</summary>
    public static void Header(MainWindow window, HeaderFixture fixture, Action<string, bool> check)
    {
        var shell = window.Shell;
        var os = OsInfo.Current;

        // Clone: "Speed up Git for this repository", ticked by default, with its hint under the box's text.
        var run = shell.Commands[RepositoryCommands.Clone].ExecuteAsync();
        Pump(() => shell.Dialogs.Current is CloneDialog, 5_000);
        Pump(() => false, 150);
        var clone = shell.Dialogs.Current as CloneDialog;
        var box = window.DialogLayer.GetVisualDescendants().OfType<CheckBox>()
            .FirstOrDefault(item => item.Content as string == SpeedUpFeature.CheckLabel);
        check("Clone offers “Speed up Git for this repository”, ticked", clone is { SpeedUp.IsChecked: true } && box is { IsChecked: true } &&
            AutomationProperties.GetName(box) == SpeedUpFeature.CheckLabel);
        var hint = window.DialogLayer.GetVisualDescendants().OfType<TextBlock>().FirstOrDefault(text => text.Text == SpeedUpFeature.Hint(os));
        var boxText = box?.GetVisualDescendants().OfType<TextBlock>().FirstOrDefault(text => text.Text == SpeedUpFeature.CheckLabel);
        var hintLeft = hint?.TranslatePoint(default, window)?.X;
        var textLeft = boxText?.TranslatePoint(default, window)?.X;
        check($"its hint names what it turns on and starts under the box's text ({hintLeft:0.#} / {textLeft:0.#})",
            hint is { IsEffectivelyVisible: true } && hintLeft != null && textLeft != null && Math.Abs(hintLeft.Value - textLeft.Value) <= 1.5);
        Press(window, Key.Escape);
        Pump(() => run.IsCompleted, 5_000);

        // A notice whose text is longer than the row: the text trims, its button stays whole and right after it.
        window.Width = 1040;
        window.Height = 608;
        Pump(() => window.Bounds.Width == 1040, 2_000);
        var undoRuns = 0;
        shell.Operations.ShowNotice("Git speed-ups turned on for " + new string('x', 40) + "-orchard-with-a-very-long-repository-name-" +
            new string('y', 60), [new Workspace.Operations.NoticeAction("Undo", () => undoRuns++, "Turn Git's speed-ups off again")]);
        Pump(() => NoticeButtons(window).Count == 1, 2_000);
        Pump(() => false, 120);
        var undo = NoticeButtons(window).FirstOrDefault();
        var idle = window.GetVisualDescendants().OfType<TextBlock>().FirstOrDefault(text => text.Name == "IdleText");
        var folder = window.GetVisualDescendants().OfType<Button>().FirstOrDefault(button => button.Name == "OpenFolderButton");
        var undoBox = undo == null ? (Rect?)null : new Rect(undo.TranslatePoint(default, window)!.Value, undo.Bounds.Size);
        var folderLeft = folder?.TranslatePoint(default, window)?.X;
        var idleRight = idle == null ? (double?)null : idle.TranslatePoint(new Point(idle.Bounds.Width, 0), window)?.X;
        check("at 1040 a long notice trims and its Undo stays whole beside it, before the folder button",
            undoBox is { } bounds && folderLeft != null && idleRight != null && bounds.Right <= folderLeft + 0.5 &&
            bounds.Left >= idleRight - 0.5 && bounds.Left - idleRight <= 10 && idle!.TextLayout.TextLines.Any(line => line.HasCollapsed));
        check("the notice button has its name and tooltip", undo != null && AutomationProperties.GetName(undo) == "Undo" &&
            ToolTip.GetTip(undo) as string == "Turn Git's speed-ups off again");
        if (undo != null)
            Click(window, undo);
        check("clicking it runs it once and the notice goes", undoRuns == 1 && shell.Operations.Notice == null && NoticeButtons(window).Count == 0);
        window.Width = 1270;
        window.Height = 810;
        Pump(() => window.Bounds.Width == 1270, 2_000);

        // The one-time offer on a list whose offer was not made yet (orchard and atlas exist, legacy-site is gone).
        var offered = new MainWindow(fixture.Settings(ThemePreference.Light, offerSpeedUp: true), Task.CompletedTask, null,
            ThemePreference.Light) { Width = 1270, Height = 810 };
        offered.Show();
        offered.Shell.Start(fixture.Main);
        Pump(() => offered.Shell.Operations.Notice != null && offered.Controller.Session != null && !offered.Controller.IsOpening, 30_000);
        Pump(() => NoticeButtons(offered).Count == 2, 2_000);
        var buttons = NoticeButtons(offered);
        check("after the startup open the status row asks “Speed up Git for 2 repositories in your list?”",
            offered.Shell.Operations.Notice == "Speed up Git for 2 repositories in your list?");
        check("with Speed up and Not now, named and with tooltips", buttons.Select(button => AutomationProperties.GetName(button))
            .SequenceEqual(["Speed up", "Not now"]) && buttons.All(button => ToolTip.GetTip(button) is string { Length: > 0 }) &&
            buttons.All(button => button.Focusable && button.IsEffectivelyEnabled));
        check("the offer is recorded as made", offered.Shell.Settings.Current.SpeedUpGitOffered);
        if (buttons.Count == 2)
        {
            buttons[1].Focus(NavigationMethod.Tab);
            Press(offered, Key.Enter);
        }
        Pump(() => offered.Shell.Operations.Notice == null, 2_000);
        // A background read may run meanwhile; what counts is that no speed-up started and nothing was written.
        var speedingUp = offered.Shell.Operations.Running.Any(operation => operation.Text.StartsWith("Speeding up", StringComparison.Ordinal));
        var config = fixture.Git(fixture.Main, "config", "--local", "--list");
        var closed = offered.Shell.Operations.Notice == null && !speedingUp && !config.Contains("untrackedcache", StringComparison.OrdinalIgnoreCase);
        if (!closed)
            Console.WriteLine($"      notice: {offered.Shell.Operations.Notice ?? "none"}; focused: {offered.FocusManager?.GetFocusedElement()?.GetType().Name ?? "none"}; " +
                              $"running: {string.Join(" | ", offered.Shell.Operations.Running.Select(operation => operation.Text))}");
        check("Enter on Not now closes the question and changes nothing", closed);
        offered.Close();
        Pump(() => false, 50);
    }

    /// <summary>Settings area steps: Repository settings of the open fixture repository, with real Git.</summary>
    public static void Settings(MainWindow window, SettingsFixture fixture, Action<string, bool> check)
    {
        var shell = window.Shell;
        var feature = shell.SettingsFeature;
        var os = OsInfo.Current;
        var daemon = os is OsFamily.Windows or OsFamily.MacOS;
        try
        {
            var clock = Stopwatch.StartNew();
            _ = feature.OpenRepositorySettingsAsync();
            Pump(() => feature.OpenRepositoryDialog != null, 5_000);
            var dialog = feature.OpenRepositoryDialog;
            var shownAt = clock.ElapsedMilliseconds;
            Pump(() => false, 100);
            var box = window.DialogLayer.GetVisualDescendants().OfType<CheckBox>().FirstOrDefault(item => item.Name == "SpeedUpBox");
            check($"Repository settings opens at once with the speed-up box ({shownAt} ms)", dialog != null && box != null &&
                box.Content as string == SpeedUpFeature.SettingLabel(os) && AutomationProperties.GetName(box) == SpeedUpFeature.SettingLabel(os));
            Pump(() => dialog is { CanChangeSpeedUp: true, IsReady: true, IsWorking: false }, 30_000);
            check("the speed-ups are read behind it: off, and the box becomes usable", dialog is { CanChangeSpeedUp: true, SpeedUp: false } &&
                box is { IsEnabled: true, IsChecked: false } && dialog.SpeedUpHint == SpeedUpFeature.Hint(os));
            dialog!.SpeedUp = true;
            Pump(() => false, 50);
            _ = dialog.AcceptAsync();
            Pump(() => dialog.IsClosed, 10_000);
            Pump(() => shell.Operations.Notice is { } notice && notice.StartsWith("Git speed-ups turned on", StringComparison.Ordinal) ||
                       shell.Operations.HasError, 180_000);
            check($"Save turns them on as a tracked operation (“{shell.Operations.Notice ?? shell.Operations.Error?.Summary}”)",
                shell.Operations.Notice == "Git speed-ups turned on for orchard-renamed" && !shell.Operations.HasError);
            check("git config --local has core.untrackedCache=true" + (daemon ? " and core.fsmonitor=true" : ""),
                Local(fixture, "core.untrackedCache") == "true" && Local(fixture, "core.fsmonitor") == (daemon ? "true" : null));
            check("the global configuration is untouched", GlobalValue(fixture, "core.untrackedCache") == null &&
                GlobalValue(fixture, "core.fsmonitor") == null);

            _ = feature.OpenRepositorySettingsAsync();
            Pump(() => feature.OpenRepositoryDialog is { CanChangeSpeedUp: true, IsReady: true, IsWorking: false }, 30_000);
            dialog = feature.OpenRepositoryDialog;
            check("reopened, the box shows them on", dialog is { SpeedUp: true });
            dialog!.SpeedUp = false;
            _ = dialog.AcceptAsync();
            Pump(() => dialog.IsClosed, 10_000);
            Pump(() => shell.Operations.Notice is { } notice && notice.StartsWith("Git speed-ups turned off", StringComparison.Ordinal) ||
                       shell.Operations.HasError, 180_000);
            check($"unticked and saved, they are turned off (“{shell.Operations.Notice ?? shell.Operations.Error?.Summary}”)",
                shell.Operations.Notice == "Git speed-ups turned off for orchard-renamed" &&
                Local(fixture, "core.untrackedCache") == null && Local(fixture, "core.fsmonitor") == null);
            check("and the repository's file monitor daemon is stopped", !daemon || !DaemonRunning(fixture.Git, fixture.Repository));
        }
        finally
        {
            StopDaemons(fixture.Git, fixture.Repository);
        }
    }

    /// <summary>Stops the file monitor daemons of these checkouts, if any run (fixture cleanup; errors ignored).</summary>
    public static void StopDaemons(string git, params string[] checkouts)
    {
        if (!(OperatingSystem.IsWindows() || OperatingSystem.IsMacOS()))
            return;
        foreach (var checkout in checkouts.Where(Directory.Exists))
            TryGit(git, checkout, "fsmonitor--daemon", "stop");
    }

    private static bool DaemonRunning(string git, string checkout) => TryGit(git, checkout, "fsmonitor--daemon", "status").Code == 0;

    private static string? Local(SettingsFixture fixture, string key) =>
        TryGit(fixture.Git, fixture.Repository, "config", "--local", "--get", key) is { Code: 0 } result ? result.Output : null;

    private static string? GlobalValue(SettingsFixture fixture, string key) =>
        TryGit(fixture.Git, fixture.Repository, "config", "--global", "--get", key) is { Code: 0 } result ? result.Output : null;

    private static (int Code, string Output) TryGit(string git, string directory, params string[] args)
    {
        var info = new ProcessStartInfo(git)
        {
            WorkingDirectory = directory, RedirectStandardOutput = true, RedirectStandardError = true, UseShellExecute = false, CreateNoWindow = true
        };
        info.Environment["GIT_OPTIONAL_LOCKS"] = "0";
        foreach (var argument in args)
            info.ArgumentList.Add(argument);
        using var process = Process.Start(info)!;
        var output = process.StandardOutput.ReadToEndAsync();
        process.StandardError.ReadToEnd();
        if (!process.WaitForExit(30_000))
        {
            try { process.Kill(entireProcessTree: true); }
            catch (InvalidOperationException) { }
            return (-1, "");
        }
        return (process.ExitCode, output.Result.Trim());
    }

    internal static IReadOnlyList<Button> NoticeButtons(Window window) => window.GetVisualDescendants().OfType<ItemsControl>()
        .Where(items => items.Name == "NoticeButtons" && items.IsEffectivelyVisible)
        .SelectMany(items => items.GetVisualDescendants().OfType<Button>()).ToArray();

    private static void Click(Window window, Control control)
    {
        var centre = control.TranslatePoint(new Point(control.Bounds.Width / 2, control.Bounds.Height / 2), window);
        if (centre is not { } point)
            return;
        window.MouseMove(point);
        window.MouseDown(point, MouseButton.Left);
        window.MouseUp(point, MouseButton.Left);
        Pump(() => false, 60);
    }

    private static void Press(Window window, Key key)
    {
        window.KeyPress(key, RawInputModifiers.None, PhysicalKey.None, null);
        window.KeyRelease(key, RawInputModifiers.None, PhysicalKey.None, null);
        Pump(() => false, 60);
    }

    private static void Pump(Func<bool> done, int timeoutMs) => HeaderShots.Pump(done, timeoutMs);
}
