namespace SimpleGit.Core.Tests;

/// <summary>
/// Where the Git-locations cache is kept: next to the settings file when <c>SIMPLE_GIT_DESKTOP_SETTINGS_PATH</c> moves
/// it, so an isolated run writes nothing under the user's application data. The variable is passed the way Core passes
/// variables to Git (its environment dictionary), never set on the test process.
/// </summary>
public sealed class GitLocationsCacheTests
{
    [Fact]
    public void The_settings_variable_moves_the_cache_next_to_the_settings_file()
    {
        var settings = Path.Combine(Path.GetTempPath(), "simplegit-isolated", "settings.json");
        var standard = GitLocationResolver.CachePath(_ => null);

        Assert.Equal("SIMPLE_GIT_DESKTOP_SETTINGS_PATH", GitLocationResolver.SettingsPathVariable);
        Assert.Equal(Path.Combine(Path.GetTempPath(), "simplegit-isolated", GitLocationResolver.CacheFileName),
            GitLocationResolver.CachePath(name => name == GitLocationResolver.SettingsPathVariable ? settings : null));
        Assert.EndsWith(Path.Combine("SimpleGitDesktop", GitLocationResolver.CacheFileName), standard);
        // As for the settings themselves, a relative or blank path is ignored.
        Assert.Equal(standard, GitLocationResolver.CachePath(_ => "settings.json"));
        Assert.Equal(standard, GitLocationResolver.CachePath(_ => " "));
    }

    [Fact]
    public async Task An_isolated_run_writes_and_reads_the_cache_next_to_its_settings_file()
    {
        using var sandbox = new Sandbox();
        var environment = new Dictionary<string, string>
        {
            [GitLocationResolver.SettingsPathVariable] = sandbox.Path("settings", "settings.json"),
        };
        // Never started: the answers below stand in for `git var -l` and `git version`.
        var git = sandbox.Path("bin", OperatingSystem.IsWindows() ? "git.exe" : "git");
        var etc = sandbox.Path("etc");
        var home = sandbox.Path("home");
        var answer = $"GIT_ATTR_SYSTEM={Path.Combine(etc, "gitattributes")}\nGIT_ATTR_GLOBAL={Path.Combine(home, ".config", "git", "attributes")}\n" +
                     $"GIT_CONFIG_SYSTEM={Path.Combine(etc, "gitconfig")}\nGIT_CONFIG_GLOBAL={Path.Combine(home, ".config", "git", "config")}\n" +
                     $"GIT_CONFIG_GLOBAL={Path.Combine(home, ".gitconfig")}\n";

        var confirmed = await new GitLocationResolver(git, environment,
            (_, args, _) => Task.FromResult<string?>(args[0] == "var" ? answer : "git version 2.50.1")).ConfirmedAsync();

        Assert.NotNull(confirmed);
        Assert.True(File.Exists(sandbox.Path("settings", GitLocationResolver.CacheFileName)));
        // The next run predicts from that file before Git answers.
        var pending = new TaskCompletionSource<string?>();
        var predicted = new GitLocationResolver(git, environment, (_, _, _) => pending.Task).Current;
        pending.SetResult(null);
        Assert.NotNull(predicted);
        Assert.Equal(confirmed.ConfigSystem, predicted.ConfigSystem);
        Assert.Equal(confirmed.ConfigGlobal, predicted.ConfigGlobal);
        Assert.Equal(confirmed.AttributesGlobal, predicted.AttributesGlobal);
        Assert.Equal(new Version(2, 50, 1), predicted.GitVersion);
    }

    [Fact]
    public async Task Core_takes_the_variable_from_its_environment()
    {
        using var sandbox = new Sandbox();
        using var core = new GitRepository(TestEnvironment.Git, new Dictionary<string, string>
        {
            [GitLocationResolver.SettingsPathVariable] = sandbox.Path("settings", "settings.json"),
        });

        if (await core.ConfirmLocationsAsync() == null)
            Assert.Skip("This Git does not report its file locations (git var -l lists them from Git 2.42).");
        Assert.True(File.Exists(sandbox.Path("settings", GitLocationResolver.CacheFileName)));
    }
}
