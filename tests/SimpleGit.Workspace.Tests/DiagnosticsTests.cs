using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Settings;

namespace SimpleGit.Workspace.Tests;

/// <summary>Copy diagnostics: the text, what it hides, the Settings group it sits in, and "Check for updates" there.</summary>
public sealed class DiagnosticsTests
{
    private static readonly char Separator = Path.DirectorySeparatorChar;

    /// <summary>A home folder with the user's name in it, in this OS's form.</summary>
    private static readonly string Home = OperatingSystem.IsWindows() ? @"C:\Users\Mira Okafor"
        : OperatingSystem.IsMacOS() ? "/Users/Mira Okafor" : "/home/Mira Okafor";

    private static string Under(string root, params string[] parts) => Path.Combine(parts.Prepend(root).ToArray());

    private static DiagnosticsFacts Facts(string? gitPath = null, RepositoryDiagnostics? repository = null, bool open = true) => new(
        "0.34.0", "Windows MSI or zip", "Windows 11 (10.0.26100)", ".NET 10.0.1", "x64", "x64", "git version 2.47.1.windows.1",
        gitPath ?? Under(Home, "scoop", "apps", "git", "current", "cmd", "git.exe"), true, 1.5, ThemePreference.System, true, open,
        repository ?? new RepositoryDiagnostics(false, 3, 2, 1, "on", "on", null));

    [Fact]
    public void The_text_has_one_fact_per_line_and_the_home_folder_as_a_tilde()
    {
        var text = DiagnosticsReport.Format(Facts(), Home, "mira");
        Assert.Equal(string.Join('\n',
            "Simple Git Desktop 0.34.0",
            "Edition: Windows MSI or zip",
            "OS: Windows 11 (10.0.26100)",
            "Runtime: .NET 10.0.1",
            "Architecture: x64",
            "Git: git version 2.47.1.windows.1",
            $"Git path: ~{Separator}scoop{Separator}apps{Separator}git{Separator}current{Separator}cmd{Separator}git.exe (chosen in Settings)",
            "UI scale: 150 %",
            "Theme: dark (follows the system)",
            "Repository: open",
            "  Worktrees: 3",
            "  Submodules (initialized): 2",
            "  Remotes: 1",
            "  core.fsmonitor: on",
            "  core.untrackedCache: on",
            ""), text);
    }

    [Fact]
    public void Unknown_facts_say_so_and_a_bare_repository_has_no_speed_up_lines()
    {
        var text = DiagnosticsReport.Format(Facts(repository: new RepositoryDiagnostics(true, null, null, 2, null, null, "merge")) with
        {
            GitVersion = null, ProcessArchitecture = "arm64", Theme = ThemePreference.Light, IsDark = false, GitChosenInSettings = false
        }, Home, "mira");
        Assert.Contains("\nArchitecture: arm64 (OS x64)\n", text);
        Assert.Contains("\nGit: unknown\n", text);
        Assert.Contains("(found automatically)\n", text);
        Assert.Contains("\nTheme: light (Light chosen)\n", text);
        Assert.Contains("\nRepository: open (bare)\n  Worktrees: unknown\n  Submodules (initialized): unknown\n  Remotes: 2\n  In progress: merge\n", text);
        Assert.DoesNotContain("core.", text);

        var none = DiagnosticsReport.Format(Facts(open: false) with { GitVersion = null, GitPath = null }, Home, "mira");
        Assert.Contains("\nGit: not found\n", none);
        Assert.DoesNotContain("Git path", none);
        Assert.EndsWith("\nRepository: none open\n", none);
    }

    [Fact]
    public void Paths_lose_the_home_folder_and_any_folder_named_like_the_user()
    {
        var other = OperatingSystem.IsWindows() ? @"D:\" : "/opt";
        Assert.Equal($"~{Separator}bin{Separator}git", DiagnosticsReport.HidePersonal(Under(Home, "bin", "git"), Home, "mira"));
        Assert.Equal("~", DiagnosticsReport.HidePersonal(Home, Home, "mira"));
        Assert.Equal(Under(other, "tools", "<user>", "git"), DiagnosticsReport.HidePersonal(Under(other, "tools", "mira", "git"), Home, "mira"));
        // The home folder's own name counts too: it can differ from the user name.
        Assert.Equal(Under(other, "backup", "<user>", "git"), DiagnosticsReport.HidePersonal(Under(other, "backup", "Mira Okafor", "git"), Home, "mira"));
        Assert.Equal(Under(other, "users", "<user>"), DiagnosticsReport.HidePersonal(Under(other, "users", "mira"), Home, "mira"));
        // Only whole folder names.
        Assert.Equal(Under(other, "miranda", "git"), DiagnosticsReport.HidePersonal(Under(other, "miranda", "git"), Home, "mira"));
        if (OperatingSystem.IsWindows())
        {
            Assert.Equal(@"~\cmd\git.exe", DiagnosticsReport.HidePersonal(@"c:\users\mira okafor\cmd\git.exe", Home, "mira"));
            Assert.Equal("~/cmd/git.exe", DiagnosticsReport.HidePersonal("C:/Users/Mira Okafor/cmd/git.exe", Home, "mira"));
        }
    }

    [Theory]
    [InlineData(OsFamily.Windows, true, "SimpleGitDesktop", "Microsoft Store package")]
    [InlineData(OsFamily.Windows, false, "SimpleGitDesktop", "Windows MSI or zip")]
    [InlineData(OsFamily.MacOS, false, "SimpleGitDesktop", "macOS")]
    [InlineData(OsFamily.Linux, false, "simplegitdesktop", "Linux")]
    [InlineData(OsFamily.Windows, false, "SimpleGit.Desktop", "Windows MSI or zip, development build")]
    [InlineData(OsFamily.Linux, false, null, "Linux")]
    public void The_edition_follows_the_package(OsFamily os, bool packaged, string? process, string expected) =>
        Assert.Equal(expected, DiagnosticsReport.Edition(os, packaged, process));

    // ------------------------------------------------------------------ Settings

    [Fact]
    public async Task Settings_has_Check_for_updates_on_by_default_and_Save_keeps_the_choice()
    {
        using var test = new TestShell();
        test.Feature.SetTools(Task.FromResult(ToolCatalog.Empty));
        _ = test.Feature.OpenSettingsAsync();
        var dialog = Assert.IsType<SettingsDialog>(test.Dialogs.Current);
        Assert.True(dialog.ShowCheckForUpdates);
        Assert.True(dialog.CheckForUpdates);
        Assert.Equal(("Check for updates", UpdateCheck.SettingHint), (dialog.CheckForUpdatesLabel, dialog.CheckForUpdatesHint));
        Assert.Contains("api.github.com", dialog.CheckForUpdatesHint, StringComparison.Ordinal);
        Assert.StartsWith("Simple Git Desktop ", dialog.AboutText, StringComparison.Ordinal);
        Assert.False(string.IsNullOrEmpty(dialog.EditionText));

        dialog.CheckForUpdates = false;
        Assert.True(test.Store.Current.CheckForUpdates);   // only Save stores it
        await dialog.AcceptAsync();
        Assert.True(await dialog.Completion);
        Assert.False(test.Store.Current.CheckForUpdates);
    }

    [Fact]
    public async Task The_store_edition_has_no_update_setting_and_Save_leaves_it_alone()
    {
        using var test = new TestShell();
        test.Feature.Updates.Packaged = true;
        test.Feature.SetTools(Task.FromResult(ToolCatalog.Empty));
        _ = test.Feature.OpenSettingsAsync();
        var dialog = Assert.IsType<SettingsDialog>(test.Dialogs.Current);
        Assert.False(dialog.ShowCheckForUpdates);
        Assert.Equal("Microsoft Store package", DiagnosticsReport.Edition(OsFamily.Windows, true, "SimpleGitDesktop"));
        dialog.CheckForUpdates = false;
        await dialog.AcceptAsync();
        Assert.True(await dialog.Completion);
        Assert.True(test.Store.Current.CheckForUpdates);
    }

    [Fact]
    public async Task Copy_diagnostics_says_so_in_Settings_and_in_the_status_row()
    {
        using var test = new TestShell();
        test.Feature.SetTools(Task.FromResult(ToolCatalog.Empty));
        _ = test.Feature.OpenSettingsAsync();
        var dialog = Assert.IsType<SettingsDialog>(test.Dialogs.Current);
        Assert.Equal(SettingsDialog.DiagnosticsAbout, dialog.DiagnosticsHint);
        var command = test.Shell.Commands[SettingsCommands.CopyDiagnostics];
        Assert.Equal("Copy diagnostics", command.Label);
        Assert.True(command.CanExecute(null));

        await command.ExecuteAsync();
        Assert.Equal(SettingsDialog.DiagnosticsCopiedText, dialog.DiagnosticsHint);
        Assert.Equal(SettingsFeature.DiagnosticsCopiedNotice, test.Shell.Operations.Notice);
        Assert.False(test.Shell.Operations.HasError);
        dialog.Cancel();
    }

    [Fact]
    public async Task Without_a_repository_the_text_says_none_is_open()
    {
        using var test = new TestShell();
        var text = await test.Feature.CollectDiagnosticsAsync();
        Assert.StartsWith("Simple Git Desktop ", text, StringComparison.Ordinal);
        Assert.Contains("\nGit: not found\n", text);
        Assert.EndsWith("\nRepository: none open\n", text);
    }
}

/// <summary>Copy diagnostics over a real repository: counts and switches only, nothing that names the user or the repository.</summary>
[Collection("HeaderGit")]
public sealed class DiagnosticsGitTests
{
    private static string Cli(string directory, params string[] args) => GitSandbox.Run(directory, args);

    [Fact]
    public void Copy_diagnostics_reports_counts_and_never_names_the_user_or_the_repository()
    {
        var checkout = GitSandbox.Init("orchard-secret");
        Cli(checkout, "remote", "add", "origin", "https://git.example.com/mira-okafor/orchard-secret.git");
        Cli(checkout, "config", "user.name", "Mira Okafor");
        Cli(checkout, "config", "user.email", "mira.okafor@example.com");
        Cli(checkout, "switch", "--quiet", "-c", "feature/hidden-branch-name");
        var linked = Path.Combine(Path.GetDirectoryName(checkout)!, "orchard-secret-linked");
        Cli(checkout, "worktree", "add", "--quiet", "-b", "other-secret-branch", linked);

        using var harness = new HeaderHarness();
        harness.Open(checkout);
        _ = harness.Execute(SettingsCommands.CopyDiagnostics);
        Assert.True(harness.Ui.RunUntil(() => harness.Platform.Copied != null), "nothing was copied");
        var text = harness.Platform.Copied!;

        Assert.StartsWith("Simple Git Desktop ", text, StringComparison.Ordinal);
        Assert.Matches(@"\nGit: git version \d+\.\d+", text);
        Assert.Contains("\nRepository: open\n  Worktrees: 2\n  Submodules (initialized): 0\n  Remotes: 1\n", text);
        Assert.Contains("\n  core.untrackedCache: off\n", text);
        Assert.Equal(SettingsFeature.DiagnosticsCopiedNotice, harness.Shell.Operations.Notice);

        string[] secret =
        [
            "orchard-secret", "hidden-branch-name", "other-secret-branch", "example.com", "Mira", "Okafor", "mira.okafor",
            checkout, linked, GitSandbox.Root
        ];
        foreach (var value in secret)
            Assert.DoesNotContain(value, text, StringComparison.OrdinalIgnoreCase);
        var home = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
        if (home.Length > 3)
            Assert.DoesNotContain(home, text, StringComparison.OrdinalIgnoreCase);
        if (Environment.UserName is { Length: >= 3 } user)
            Assert.DoesNotContain(user, text, StringComparison.OrdinalIgnoreCase);
    }
}
