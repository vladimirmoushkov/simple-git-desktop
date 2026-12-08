using System.Diagnostics;
using Avalonia;
using Avalonia.Headless;
using Avalonia.Media.Imaging;
using Avalonia.Controls;
using Avalonia.Styling;
using Avalonia.VisualTree;
using SimpleGit.Core;
using SimpleGit.Workspace.Dialogs;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Settings;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// <c>--shots &lt;dir&gt; --area settings</c>: renders every settings-feature dialog and state over the real window, in
/// light and dark, at 1270×810 and the minimum 1040×608, scale 1.0 and 1.5. Uses <see cref="SettingsFixture"/> (a
/// disposable repository, throwaway settings, an empty Git global configuration) and a fake Git Credential Manager,
/// so no personal data appears. Settings' About group and the update notice come from <see cref="UpdatesShots"/>.
/// </summary>
internal static class SettingsShots
{
    private static readonly (int Width, int Height)[] Sizes = [(1270, 810), (1040, 608)];
    private static readonly double[] Scales = [1.0, 1.5];

    internal static readonly ToolCatalog Catalog = OperatingSystem.IsWindows()
        ? new ToolCatalog([@"C:\Program Files\Git\cmd\git.exe", @"D:\tools\PortableGit\cmd\git.exe"],
            [new DetectedTool("Visual Studio Code", @"C:\Program Files\Microsoft VS Code\Code.exe"),
             new DetectedTool("Sublime Text", @"C:\Program Files\Sublime Text\sublime_text.exe")])
        : new ToolCatalog(["/usr/bin/git", "/usr/local/bin/git"], [new DetectedTool("Visual Studio Code", "/usr/bin/code")]);

    public static int Run(string directory)
    {
        Directory.CreateDirectory(directory);
        var clock = Stopwatch.StartNew();
        SettingsFixture.Setup();
        using var fixture = SettingsFixture.Create();
        var written = 0;
        foreach (var (variant, theme, preference) in new[]
                 {
                     (ThemeVariant.Light, "light", ThemePreference.Light), (ThemeVariant.Dark, "dark", ThemePreference.Dark)
                 })
        {
            Application.Current!.RequestedThemeVariant = variant;
            foreach (var (width, height) in Sizes)
            {
                var window = SettingsFixture.OpenWindow(fixture.NewSettings(preference), preference, width, height, fixture.Repository);
                if (window.Controller.Session == null)
                {
                    Console.Error.WriteLine($"Unable to open {fixture.Repository}");
                    return 1;
                }
                var suffix = $"{theme}-{width}x{height}";
                written += Render(window, fixture, directory, suffix);
                SettingsFixture.Close(window);
            }
        }
        Console.WriteLine($"{written} screenshots in {clock.Elapsed.TotalSeconds:0.0} s");
        return 0;
    }

    private static int Render(MainWindow window, SettingsFixture fixture, string directory, string suffix)
    {
        var shell = window.Shell;
        var feature = shell.SettingsFeature;
        var dialogs = shell.Dialogs;
        var count = 0;
        int Shot(string name)
        {
            SettingsFixture.Pump(() => false, 150);
            var taken = 0;
            foreach (var scale in Scales)
                taken += Capture(window, directory, $"{name}-{suffix}", scale);
            return taken;
        }
        void CloseAll()
        {
            while (dialogs.Current is { } open)
            {
                open.Cancel();
                SettingsFixture.Pump(() => false, 30);
            }
        }

        // Settings: just opened (discovery still running), then filled in.
        var never = new TaskCompletionSource<ToolCatalog>();
        feature.SetTools(never.Task);
        _ = feature.OpenSettingsAsync();
        count += Shot("settings-discovering");
        CloseAll();
        feature.SetTools(Task.FromResult(Catalog));
        _ = feature.OpenSettingsAsync();
        var settings = (SettingsDialog)dialogs.Current!;
        SettingsFixture.Pump(() => !settings.IsDiscovering, 10_000);
        count += Shot("settings");

        // Validation errors.
        settings.GitPath = Path.Combine(fixture.Root, "missing", OperatingSystem.IsWindows() ? "git.exe" : "git");
        settings.EditorPath = "code";
        _ = settings.AcceptAsync();
        SettingsFixture.Pump(() => settings.HasGitError, 10_000);
        count += Shot("settings-errors");
        settings.GitPath = fixture.Git;
        settings.EditorPath = "";

        // Identities over Settings, the Add form, and the remove confirmation.
        _ = settings.EditIdentitiesAsync();
        var identities = (IdentitiesDialog)dialogs.Current!;
        count += Shot("identities");
        _ = identities.AddAsync();
        var form = (IdentityFormDialog)dialogs.Current!;
        form.NameField.Text = "Alex Morgan";
        form.EmailField.Text = "alex.morgan@example.com";
        _ = form.AcceptAsync();
        SettingsFixture.Pump(() => form.HasError, 2_000);
        count += Shot("identity-form-duplicate");
        form.Cancel();
        _ = identities.RemoveAsync(identities.Editor.Entries[1]);
        count += Shot("identity-remove-confirm");
        CloseAll();

        // Identities with no profiles (from the command).
        var profiles = shell.Settings.Current.AuthorProfiles.ToList();
        shell.Settings.Update(s => s.AuthorProfiles.Clear());
        _ = feature.EditIdentitiesAsync();
        count += Shot("identities-empty");
        CloseAll();
        shell.Settings.Update(s => s.AuthorProfiles = profiles);

        // Repository settings: origin (HTTPS, Git defaults) with the account field and GitHub accounts.
        _ = feature.OpenRepositorySettingsAsync();
        SettingsFixture.Pump(() => feature.OpenRepositoryDialog is { IsReady: true, IsWorking: false }, 15_000);
        var repository = feature.OpenRepositoryDialog!;
        repository.Account = "alex-morgan";
        count += Shot("repository-https-defaults");

        Mode(repository, GitAuthenticationKind.HttpsGcm);
        ScrollTo(window, "UrlBox");
        count += Shot("repository-https-gcm");

        // The mirror (SSH): saved agent mode with its client and agent status.
        Select(repository, "mirror");
        ScrollTo(window, "UrlBox");
        count += Shot("repository-ssh-agent");
        Mode(repository, GitAuthenticationKind.OpenSshKey);
        repository.Authentication.KeyPath = fixture.Key;
        SettingsFixture.Pump(() => false, 300);
        ScrollTo(window, "UrlBox");
        count += Shot("repository-ssh-key");
        if (OperatingSystem.IsWindows())
        {
            Mode(repository, GitAuthenticationKind.Pageant);
            ScrollTo(window, "UrlBox");
        count += Shot("repository-pageant");
        }
        Mode(repository, GitAuthenticationKind.HttpsGcm);
        ScrollTo(window, "UrlBox");
        count += Shot("repository-error-mode-url");
        Mode(repository, GitAuthenticationKind.OpenSshAgent);
        repository.Authentication.ClientPath = fixture.SlowSsh;
        SettingsFixture.Pump(() => false, 200);

        // Checking the mirror: the fake client never answers (progress, Cancel; the status row says Waiting for sign-in…).
        _ = repository.CheckConnectionAsync();
        SettingsFixture.Pump(() => shell.Operations.Current?.Text == SignInWatch.Text, 5_000);
        ScrollTo(window, "UrlBox");
        count += Shot("repository-checking");
        repository.CancelWork();
        SettingsFixture.Pump(() => !repository.IsWorking, 10_000);
        ScrollTo(window, "UrlBox");
        count += Shot("repository-check-cancelled");

        // A successful check (the local backup), a failed one (the host does not exist), then a new remote.
        Select(repository, "backup");
        _ = repository.CheckConnectionAsync();
        SettingsFixture.Pump(() => !repository.IsWorking, 30_000);
        ScrollTo(window, "UrlBox");
        count += Shot("repository-check-succeeded");
        Select(repository, "staging");
        _ = repository.CheckConnectionAsync();
        SettingsFixture.Pump(() => !repository.IsWorking, 60_000);
        ScrollTo(window, "UrlBox");
        count += Shot("repository-check-error");
        repository.SelectedRemote = repository.Remotes.Single(remote => remote.IsNew);
        repository.NewRemoteName = "upstream";
        repository.Url = "git@github.com:example/orchard.git";
        SettingsFixture.Pump(() => false, 200);
        ScrollTo(window, "UrlBox");
        count += Shot("repository-new-remote");
        CloseAll();

        // GitHub accounts (fake GCM): saved accounts, waiting for the browser, and GCM missing.
        _ = feature.ShowGitHubAccountsAsync(new ShotAccounts(["alex-morgan", "alex-work"]));
        SettingsFixture.Pump(() => dialogs.Current is GitHubAccountsDialog { IsAvailable: true, IsWorking: false }, 5_000);
        count += Shot("accounts");
        var accounts = (GitHubAccountsDialog)dialogs.Current!;
        _ = accounts.SignInAsync();
        count += Shot("accounts-signing-in");
        accounts.CancelSignIn();
        SettingsFixture.Pump(() => !accounts.IsWorking, 5_000);
        _ = accounts.ForgetAsync();
        count += Shot("accounts-forget-confirm");
        CloseAll();
        _ = feature.ShowGitHubAccountsAsync(new ShotAccounts(null));
        SettingsFixture.Pump(() => dialogs.Current is GitHubAccountsDialog { IsWorking: false }, 5_000);
        count += Shot("accounts-missing");
        CloseAll();
        // The authentication fields embedded in a form dialog (how the clone dialog uses them).
        var embed = new SettingsSelfCheck.EmbedForm(feature);
        _ = dialogs.ShowAsync(embed);
        embed.Url.Text = "git@github.com:example/orchard.git";
        embed.Auth.Fields.Mode = embed.Auth.Fields.Modes.Single(mode => mode.Kind == GitAuthenticationKind.OpenSshAgent);
        SettingsFixture.Pump(() => !embed.Auth.Fields.IsDetecting, 5_000);
        count += Shot("clone-form-authentication");
        CloseAll();
        shell.Operations.DismissError();
        // Settings' About group and the update notice (Shots/UpdatesShots.cs).
        count += UpdatesShots.Render(window, directory, suffix);
        return count;
    }

    /// <summary>Scrolls the dialog body so the named field (and its label) is at the top.</summary>
    private static void ScrollTo(MainWindow window, string name)
    {
        SettingsFixture.Pump(() => false, 60);
        var body = window.DialogLayer.GetVisualDescendants().OfType<ScrollViewer>().First(viewer => viewer.Name == "Body");
        var target = body.GetVisualDescendants().OfType<Control>().FirstOrDefault(control => control.Name == name);
        if (target != null && body.Content is Visual content && target.TranslatePoint(new Point(0, 0), content) is { } point)
            body.Offset = new Vector(0, Math.Max(0, point.Y - 26));
        SettingsFixture.Pump(() => false, 60);
    }

    private static void Mode(RepositorySettingsDialog dialog, GitAuthenticationKind kind)
    {
        dialog.Authentication.Mode = dialog.Authentication.Modes.Single(mode => mode.Kind == kind);
        SettingsFixture.Pump(() => !dialog.Authentication.IsDetecting, 5_000);
    }

    private static void Select(RepositorySettingsDialog dialog, string remote)
    {
        dialog.SelectedRemote = dialog.Remotes.Single(item => item.Name == remote);
        SettingsFixture.Pump(() => dialog.IsReady && !dialog.IsWorking && !dialog.Authentication.IsDetecting, 15_000);
    }

    private static int Capture(MainWindow window, string directory, string name, double scale)
    {
        window.SetRenderScaling(scale);
        SettingsFixture.Pump(() => false, 60);
        using var bitmap = window.CaptureRenderedFrame() ?? throw new InvalidOperationException("No frame was rendered.");
        var file = Path.Combine(directory, $"{name}@{scale:0.0}x.png");
#pragma warning disable CS0618 // the shell's ShotRunner uses the same overload
        bitmap.Save(file);
#pragma warning restore CS0618
        Console.WriteLine(file);
        window.SetRenderScaling(1);
        return 1;
    }

    /// <summary>Git Credential Manager stand-in: saved accounts, a sign-in that waits until cancelled, or GCM missing.</summary>
    internal sealed class ShotAccounts(IReadOnlyList<string>? accounts) : IGitHubAccounts
    {
        private readonly List<string> _accounts = [.. accounts ?? []];

        public Task<string> VersionAsync(CancellationToken token) => accounts == null
            ? throw new GitException("git: 'credential-manager' is not a git command.", 1)
            : Task.FromResult("2.6.1+fake");

        public Task<IReadOnlyList<string>> ListAsync(CancellationToken token) => Task.FromResult<IReadOnlyList<string>>(_accounts.ToArray());

        public async Task SignInAsync(CancellationToken token) => await Task.Delay(Timeout.Infinite, token);

        public Task ForgetAsync(string account)
        {
            _accounts.Remove(account);
            return Task.CompletedTask;
        }
    }
}
