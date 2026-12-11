using Avalonia;
using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Headless;
using Avalonia.Input;
using Avalonia.Input.Platform;
using Avalonia.Media;
using Avalonia.VisualTree;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Settings;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// "Check for updates" and Copy diagnostics in the real window, headless (settings area): Settings' About group (the
/// version, Copy diagnostics, the checkbox with its hint and access key, saved by Save), Copy diagnostics into the
/// headless clipboard (never the system's) with nothing from the fixture's paths or names in it, and the update notice
/// from a fake HTTP client (<see cref="FakeReleases"/>: no request leaves the process) with Download and Skip this version.
/// Inside the Microsoft Store package the checkbox is absent and no check runs.
/// </summary>
internal static class UpdatesCheck
{
    /// <summary>A release far above any real version, so the running build is always older.</summary>
    public const string NewerTag = "v99.0.0";

    public static void Settings(MainWindow window, SettingsFixture fixture, Action<string, bool> check)
    {
        var shell = window.Shell;
        var dialogs = shell.Dialogs;
        var feature = shell.SettingsFeature;
        var packaged = PackagedApp.IsPackaged;

        // ---------------------------------------------------------------- Settings: the About group
        feature.SetTools(Task.FromResult(ToolCatalog.Empty));
        _ = feature.OpenSettingsAsync();
        Pump(() => dialogs.Current is SettingsDialog, 5_000);
        Pump(() => false, 150);
        var dialog = dialogs.Current as SettingsDialog;
        var layer = window.DialogLayer;
        var box = Find<CheckBox>(layer, "CheckForUpdatesBox");
        var hint = Find<TextBlock>(layer, "CheckForUpdatesHint");
        var copy = Find<Button>(layer, "CopyDiagnosticsButton");
        var about = Find<TextBlock>(layer, "AboutText");
        check($"Settings names the version in its About group (“{about?.Text}”)",
            about?.Text is { } version && version.StartsWith("Simple Git Desktop ", StringComparison.Ordinal) && !version.Contains("unknown", StringComparison.Ordinal));
        // GPL-3.0 section 5(d): the About group shows the copyright, the license and no warranty, and where the license is.
        TextBlock?[] legal = [Find<TextBlock>(layer, "CopyrightText"), Find<TextBlock>(layer, "LicenseText"), Find<TextBlock>(layer, "LicenseWhereText")];
        var aboutGroup = Find<StackPanel>(layer, "AboutGroup");
        check($"the About group shows the legal notices (“{legal[0]?.Text}” / “{legal[1]?.Text}” / “{legal[2]?.Text}”)",
            legal[0]?.Text == SettingsDialog.CopyrightText && legal[1]?.Text == SettingsDialog.LicenseText && legal[2]?.Text == SettingsDialog.LicenseWhereText &&
            legal[0]!.Text!.Contains("Copyright", StringComparison.Ordinal) && legal[1]!.Text!.Contains("General Public License, version 3 or later", StringComparison.Ordinal) &&
            legal[1]!.Text!.Contains("no warranty", StringComparison.Ordinal) && legal[2]!.Text!.Contains("licenses folder", StringComparison.Ordinal) &&
            legal[2]!.Text!.Contains(UpdateCheck.ProjectSlug, StringComparison.Ordinal));
        check("the legal notices are drawn whole: visible, wrapped inside the group, none cut off",
            aboutGroup != null && legal.All(text => text is { IsEffectivelyVisible: true, TextWrapping: TextWrapping.Wrap } && text.TextTrimming == TextTrimming.None &&
                text.Bounds.Height >= 10 && text.Bounds.Width > 40 && text.Bounds.Width <= aboutGroup.Bounds.Width + 0.5));
        check("Copy diagnostics is there, named, with its tooltip and access key Alt+C", copy is { IsEffectivelyEnabled: true, IsEffectivelyVisible: true } &&
            AutomationProperties.GetName(copy) == "Copy diagnostics" && ToolTip.GetTip(copy) is string { Length: > 0 } &&
            AccessibilityProbe.AccessKeyOf(copy) == "Alt+C");
        var edition = Find<TextBlock>(layer, "EditionText");
        var editionRight = edition?.TranslatePoint(new Point(edition.Bounds.Width, 0), window)?.X;
        var copyLeft = copy?.TranslatePoint(default, window)?.X;
        check($"the edition (“{edition?.Text}”) ends before Copy diagnostics ({editionRight:0.#} / {copyLeft:0.#})",
            edition is { IsEffectivelyVisible: true, Text.Length: > 0 } && editionRight != null && copyLeft != null && editionRight <= copyLeft + 0.5);
        if (packaged)
        {
            check("the Microsoft Store edition has no “Check for updates”", box is not { IsEffectivelyVisible: true } && dialog is { ShowCheckForUpdates: false });
        }
        else
        {
            var boxText = box?.GetVisualDescendants().OfType<TextBlock>().FirstOrDefault(text => text.Text?.Replace("_", "") == UpdateCheck.SettingLabel)
                          ?? box?.GetVisualDescendants().OfType<TextBlock>().FirstOrDefault();
            var hintLeft = hint?.TranslatePoint(default, window)?.X;
            var textLeft = boxText?.TranslatePoint(default, window)?.X;
            check("“Check for updates” is ticked by default, named, with what it sends in the help text",
                box is { IsChecked: true, IsEffectivelyVisible: true } && AutomationProperties.GetName(box) == UpdateCheck.SettingLabel &&
                AutomationProperties.GetHelpText(box) == UpdateCheck.SettingHint);
            check($"its hint says what it sends and starts under the box's text ({hintLeft:0.#} / {textLeft:0.#})",
                hint is { IsEffectivelyVisible: true } && hint.Text == UpdateCheck.SettingHint && hintLeft != null && textLeft != null &&
                Math.Abs(hintLeft.Value - textLeft.Value) <= 1.5);
            Press(window, Key.U, RawInputModifiers.Alt);
            check("Alt+U unticks it", dialog is { CheckForUpdates: false } && box is { IsChecked: false });
            check("nothing is stored before Save", shell.Settings.Current.CheckForUpdates);
        }

        // ---------------------------------------------------------------- Copy diagnostics (the headless clipboard)
        if (copy != null)
        {
            copy.BringIntoView();
            Pump(() => false, 100);
            Click(window, copy);
        }
        Pump(() => dialog?.DiagnosticsHint == SettingsDialog.DiagnosticsCopiedText || shell.Operations.HasError, 15_000);
        var read = window.Clipboard?.TryGetTextAsync();
        Pump(() => read is not { IsCompleted: false }, 5_000);
        var text = read is { IsCompletedSuccessfully: true } ? read.Result : null;
        check("Copy diagnostics says so under the button and in the status row",
            dialog?.DiagnosticsHint == SettingsDialog.DiagnosticsCopiedText && shell.Operations.Notice == SettingsFeature.DiagnosticsCopiedNotice &&
            !shell.Operations.HasError);
        check("the copied text has the versions and the repository's counts",
            text != null && text.StartsWith("Simple Git Desktop ", StringComparison.Ordinal) && text.Contains("\nGit: git version ", StringComparison.Ordinal) &&
            text.Contains("\nRepository: open\n  Worktrees: 1\n", StringComparison.Ordinal) && text.Contains("\n  Remotes: 4\n", StringComparison.Ordinal));
        var home = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
        string[] secret = [fixture.Root, fixture.Repository, "orchard", "example", "Alex", "alex.morgan"];
        var leaked = text == null ? [] : secret.Where(value => text.Contains(value, StringComparison.OrdinalIgnoreCase))
            .Concat(home.Length > 3 && text.Contains(home, StringComparison.OrdinalIgnoreCase) ? ["the home folder"] : [])
            .Concat(Environment.UserName.Length >= 3 && text.Contains(Environment.UserName, StringComparison.OrdinalIgnoreCase) ? ["the user name"] : [])
            .ToArray();
        check("it names no path, repository, branch, remote, identity, home folder or user" + (leaked.Length == 0 ? "" : $": {string.Join(", ", leaked)}"),
            text != null && leaked.Length == 0);

        // ---------------------------------------------------------------- the setting is saved by Save
        if (dialog != null)
        {
            _ = dialog.AcceptAsync();
            Pump(() => dialog.IsClosed, 10_000);
        }
        if (!packaged)
        {
            check("Save stores “Check for updates” off", dialog is { IsClosed: true } && !shell.Settings.Current.CheckForUpdates);
            _ = feature.OpenSettingsAsync();
            Pump(() => dialogs.Current is SettingsDialog, 5_000);
            Pump(() => false, 100);
            var again = dialogs.Current as SettingsDialog;
            check("reopened, the box is unticked", again is { CheckForUpdates: false } && Find<CheckBox>(window.DialogLayer, "CheckForUpdatesBox") is { IsChecked: false });
            if (again != null)
            {
                again.CheckForUpdates = true;
                _ = again.AcceptAsync();
                Pump(() => again.IsClosed, 10_000);
            }
            check("ticked again and saved, it is on", shell.Settings.Current.CheckForUpdates);
        }
        shell.Operations.ShowNotice(null);

        // ---------------------------------------------------------------- the update notice (fake client, no network)
        var releases = new FakeReleases(NewerTag);
        shell.Updates.Enable(releases);
        var outcome = shell.Updates.CheckIfDueAsync();
        Pump(() => outcome.IsCompleted, 15_000);
        if (packaged)
        {
            check("the Microsoft Store edition never checks, even with a client", outcome is { IsCompletedSuccessfully: true, Result: UpdateCheckOutcome.Packaged } &&
                releases.Requests.Count == 0 && shell.Operations.Notice == null);
            return;
        }
        var request = releases.Requests.FirstOrDefault();
        check($"one request to GitHub's latest release, with only the product and version (“{request.UserAgent}”)",
            releases.Requests.Count == 1 && request.Uri == UpdateCheck.LatestRelease &&
            request.UserAgent == UpdateCheck.UserAgent(ReleaseVersion.Running) && request.Accept == UpdateCheck.Accept);
        Pump(() => SpeedUpCheck.NoticeButtons(window).Count == 2, 5_000);
        var buttons = SpeedUpCheck.NoticeButtons(window);
        check("the status row says “Simple Git Desktop 99.0.0 is available”", outcome is { IsCompletedSuccessfully: true, Result: UpdateCheckOutcome.Available } &&
            shell.Operations.Notice == "Simple Git Desktop 99.0.0 is available");
        check("with Download and Skip this version, named, with tooltips", buttons.Select(button => AutomationProperties.GetName(button))
            .SequenceEqual(["Download", "Skip this version"]) && buttons.All(button => ToolTip.GetTip(button) is string { Length: > 0 }) &&
            buttons.All(button => button is { Focusable: true, IsEffectivelyEnabled: true }));
        // Download would open the system browser: its target is checked through the view model instead.
        if (buttons.Count == 2)
        {
            buttons[1].Focus(NavigationMethod.Tab);
            Press(window, Key.Enter);
        }
        Pump(() => shell.Operations.Notice == null, 2_000);
        check("Enter on Skip this version remembers the tag and the notice goes",
            shell.Settings.Current.SkippedUpdate == NewerTag && shell.Operations.Notice == null);
        var second = shell.Updates.CheckIfDueAsync();
        Pump(() => second.IsCompleted, 5_000);
        check("a second check within 24 hours asks nothing", second is { IsCompletedSuccessfully: true, Result: UpdateCheckOutcome.NotDue } &&
            releases.Requests.Count == 1);
        shell.Updates.Dispose();
    }

    /// <summary>A stand-in for GitHub's releases API: answers with one release and records each request. No network.</summary>
    internal sealed class FakeReleases(string tag) : IHttpFetcher
    {
        private readonly List<(Uri Uri, string UserAgent, string Accept)> _requests = [];

        public IReadOnlyList<(Uri Uri, string UserAgent, string Accept)> Requests
        {
            get { lock (_requests) return _requests.ToArray(); }
        }

        public Task<HttpTextResponse> GetTextAsync(Uri uri, string userAgent, string accept, CancellationToken token)
        {
            lock (_requests)
                _requests.Add((uri, userAgent, accept));
            return Task.FromResult(new HttpTextResponse(200,
                $$"""{"tag_name":"{{tag}}","html_url":"https://github.com/{{UpdateCheck.ProjectSlug}}/releases/tag/{{tag}}","draft":false,"prerelease":false}"""));
        }
    }

    private static T? Find<T>(Visual root, string name) where T : Control =>
        root.GetVisualDescendants().OfType<T>().FirstOrDefault(control => control.Name == name);

    private static void Click(Window window, Control control)
    {
        var centre = control.TranslatePoint(new Point(control.Bounds.Width / 2, control.Bounds.Height / 2), window);
        if (centre is not { } point)
            return;
        window.MouseMove(point);
        window.MouseDown(point, MouseButton.Left);
        window.MouseUp(point, MouseButton.Left);
        window.MouseMove(new Point(4, window.Bounds.Height - 4));
        Pump(() => false, 60);
    }

    private static void Press(Window window, Key key, RawInputModifiers modifiers = RawInputModifiers.None)
    {
        var symbol = key is >= Key.A and <= Key.Z ? key.ToString().ToLowerInvariant() : null;
        window.KeyPress(key, modifiers, PhysicalKey.None, symbol);
        window.KeyRelease(key, modifiers, PhysicalKey.None, symbol);
        Pump(() => false, 60);
    }

    private static void Pump(Func<bool> done, int timeoutMs) => HeaderShots.Pump(done, timeoutMs);
}
