using System.Text.Json;
using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Platform;
using GitWorktreeClient.Workspace.Settings;

namespace GitWorktreeClient.Workspace.Tests;

public sealed class AuthenticationTests
{
    private const string WinSsh = @"C:\Windows\System32\OpenSSH\ssh.exe";
    private const string WinKey = @"C:\Users\alex\.ssh\id_ed25519";
    private const string Plink = @"C:\Program Files\PuTTY\plink.exe";

    private static FakeProbe Windows() => new(OsFamily.Windows, [WinSsh, WinKey, Plink]);
    private static FakeProbe Linux() => new(OsFamily.Linux, ["/usr/bin/ssh", "/home/alex/.ssh/id_ed25519"]);

    [Fact]
    public void Modes_are_offered_per_os_with_pageant_on_windows_only()
    {
        Assert.Equal(5, AuthenticationMode.For(OsFamily.Windows).Count);
        Assert.DoesNotContain(AuthenticationMode.Pageant, AuthenticationMode.For(OsFamily.MacOS));
        Assert.DoesNotContain(AuthenticationMode.Pageant, AuthenticationMode.For(OsFamily.Linux));
        Assert.Equal(["Git defaults", "HTTPS · Git Credential Manager", "OpenSSH · private key file", "OpenSSH · agent or security key",
            "Plink · Pageant or YubiKey"], AuthenticationMode.For(OsFamily.Windows).Select(mode => mode.Name));
    }

    [Fact]
    public void Each_mode_maps_to_git_arguments_and_environment()
    {
        Assert.Same(TransportSetup.None, AuthenticationRules.Setup(null, OsFamily.Windows));
        Assert.Same(TransportSetup.None, AuthenticationRules.Setup(new GitAuthentication(GitAuthenticationKind.GitDefaults), OsFamily.Linux));

        var gcm = AuthenticationRules.Setup(new GitAuthentication(GitAuthenticationKind.HttpsGcm), OsFamily.MacOS);
        Assert.Equal(["-c", "credential.helper=", "-c", "credential.helper=manager"], gcm.ConfigArguments);
        Assert.Empty(gcm.Environment);

        var key = AuthenticationRules.Setup(new GitAuthentication(GitAuthenticationKind.OpenSshKey, WinSsh, WinKey), OsFamily.Windows);
        Assert.Equal("'C:/Windows/System32/OpenSSH/ssh.exe' -o IdentitiesOnly=yes -i 'C:/Users/alex/.ssh/id_ed25519'", key.Environment["GIT_SSH_COMMAND"]);
        Assert.Equal("ssh", key.Environment["GIT_SSH_VARIANT"]);

        var agent = AuthenticationRules.Setup(new GitAuthentication(GitAuthenticationKind.OpenSshAgent, "/usr/bin/ssh"), OsFamily.Linux);
        Assert.Equal("'/usr/bin/ssh'", agent.Environment["GIT_SSH_COMMAND"]);
        Assert.False(agent.Environment.ContainsKey("SSH_AUTH_SOCK"));      // inherited, never replaced

        var pageant = AuthenticationRules.Setup(new GitAuthentication(GitAuthenticationKind.Pageant, Plink), OsFamily.Windows);
        Assert.Equal("'C:/Program Files/PuTTY/plink.exe' -agent -batch", pageant.Environment["GIT_SSH_COMMAND"]);
        Assert.Equal("plink", pageant.Environment["GIT_SSH_VARIANT"]);
        Assert.Throws<ArgumentException>(() => AuthenticationRules.Setup(new GitAuthentication(GitAuthenticationKind.Pageant, "/usr/bin/plink"), OsFamily.Linux));
    }

    [Fact]
    public void Host_key_verification_is_never_turned_off()
    {
        foreach (var os in Enum.GetValues<OsFamily>())
            foreach (var kind in new[] { GitAuthenticationKind.OpenSshKey, GitAuthenticationKind.OpenSshAgent, GitAuthenticationKind.Pageant })
            {
                if (kind == GitAuthenticationKind.Pageant && os != OsFamily.Windows)
                    continue;
                var setup = AuthenticationRules.Setup(new GitAuthentication(kind, "/c/ssh", "/k/id"), os);
                var text = string.Join(' ', setup.ConfigArguments.Concat(setup.Environment.Values));
                Assert.DoesNotContain("StrictHostKeyChecking", text, StringComparison.OrdinalIgnoreCase);
                Assert.DoesNotContain("UserKnownHostsFile", text, StringComparison.OrdinalIgnoreCase);
                Assert.DoesNotContain("-hostkey", text, StringComparison.OrdinalIgnoreCase);
            }
    }

    [Fact]
    public void Paths_with_quotes_are_shell_safe()
    {
        Assert.Equal(@"'/home/o'""'""'neil/ssh'", AuthenticationRules.Quote("/home/o'neil/ssh", OsFamily.Linux));
        Assert.Equal(@"'C:/Users/o'""'""'neil/ssh.exe'", AuthenticationRules.Quote(@"C:\Users\o'neil\ssh.exe", OsFamily.Windows));
        Assert.Equal(@"'/a\b'", AuthenticationRules.Quote(@"/a\b", OsFamily.MacOS));   // backslashes kept outside Windows
    }

    [Fact]
    public void Validation_matches_core_and_the_url()
    {
        var probe = Windows();
        Assert.Null(AuthenticationRules.Problem(null, "anything", probe));
        Assert.Equal("Choose an HTTPS URL for Git Credential Manager.",
            AuthenticationRules.Problem(new GitAuthentication(GitAuthenticationKind.HttpsGcm), "git@github.com:a/b.git", probe));
        Assert.Null(AuthenticationRules.Problem(new GitAuthentication(GitAuthenticationKind.HttpsGcm), "https://github.com/a/b.git", probe));
        Assert.Equal("Choose an SSH URL for this authentication method.",
            AuthenticationRules.Problem(new GitAuthentication(GitAuthenticationKind.OpenSshAgent, WinSsh), "https://github.com/a/b.git", probe));
        Assert.Equal("Choose an installed SSH client executable.",
            AuthenticationRules.Problem(new GitAuthentication(GitAuthenticationKind.OpenSshAgent, @"C:\nope\ssh.exe"), "git@github.com:a/b.git", probe));
        Assert.Equal("Choose an existing private key file.",
            AuthenticationRules.Problem(new GitAuthentication(GitAuthenticationKind.OpenSshKey, WinSsh, @"C:\nope"), "ssh://git@h/a.git", probe));
        Assert.Null(AuthenticationRules.Problem(new GitAuthentication(GitAuthenticationKind.OpenSshKey, WinSsh, WinKey), "ssh://git@h/a.git", probe));

        // Outside Windows a client needs no .exe (Core requires one; this layer does not).
        var linux = Linux();
        Assert.Null(AuthenticationRules.Problem(new GitAuthentication(GitAuthenticationKind.OpenSshKey, "/usr/bin/ssh", "/home/alex/.ssh/id_ed25519"),
            "git@host:a.git", linux));
        Assert.Equal("PuTTY Pageant is available on Windows only.",
            AuthenticationRules.Problem(new GitAuthentication(GitAuthenticationKind.Pageant, "/usr/bin/ssh"), "git@host:a.git", linux));
    }

    [Theory]
    [InlineData("git@github.com:owner/repo.git", true)]
    [InlineData("ssh://git@github.com/owner/repo.git", true)]
    [InlineData("github.com:owner/repo.git", true)]
    [InlineData("https://github.com/owner/repo.git", false)]
    [InlineData(@"C:\repos\a.git", false)]
    [InlineData("/srv/a.git", false)]
    [InlineData("a b:c", false)]
    public void Ssh_urls(string url, bool ssh) => Assert.Equal(ssh, RemoteUrls.IsSsh(url));

    [Fact]
    public void Core_runs_every_mode_itself_except_Pageant_outside_Windows()
    {
        // Integration: Core on main accepts SSH clients without .exe outside Windows, so the OpenSSH modes no longer need
        // this layer's own environment there (they did when the settings area was written).
        Assert.True(AuthenticationRules.CoreSupports(new GitAuthentication(GitAuthenticationKind.Pageant, Plink), OsFamily.Windows));
        Assert.True(AuthenticationRules.CoreSupports(new GitAuthentication(GitAuthenticationKind.HttpsGcm), OsFamily.Linux));
        Assert.True(AuthenticationRules.CoreSupports(new GitAuthentication(GitAuthenticationKind.OpenSshKey, "/usr/bin/ssh", "/k"), OsFamily.Linux));
        Assert.True(AuthenticationRules.CoreSupports(new GitAuthentication(GitAuthenticationKind.OpenSshAgent, "/usr/bin/ssh"), OsFamily.MacOS));
        Assert.False(AuthenticationRules.CoreSupports(new GitAuthentication(GitAuthenticationKind.Pageant, "/usr/bin/plink"), OsFamily.Linux));
    }

    // ------------------------------------------------------------------ persistence

    [Fact]
    public void Saved_modes_follow_r32_rules()
    {
        var settings = new AppSettings();
        var common = Path.Combine(Path.GetTempPath(), "orchard", ".git");
        RemoteAuthenticationStore.Set(settings, common, "origin", new GitAuthentication(GitAuthenticationKind.OpenSshKey, WinSsh, WinKey));
        RemoteAuthenticationStore.Set(settings, common, "mirror", new GitAuthentication(GitAuthenticationKind.HttpsGcm, "stale", "stale"));
        RemoteAuthenticationStore.Set(settings, common + Path.DirectorySeparatorChar, "origin",
            new GitAuthentication(GitAuthenticationKind.OpenSshAgent, WinSsh, "stale key"));

        Assert.Equal(2, settings.RemoteAuthentications.Count);                       // replaced, not appended
        Assert.Equal(new GitAuthentication(GitAuthenticationKind.OpenSshAgent, WinSsh), RemoteAuthenticationStore.Get(settings, common, "origin"));
        Assert.Equal(new GitAuthentication(GitAuthenticationKind.HttpsGcm), RemoteAuthenticationStore.Get(settings, common, "mirror"));
        Assert.Equal(["mirror", "origin"], RemoteAuthenticationStore.ForRepository(settings, common).Keys.Order());

        // Git defaults is stored as nothing; the last matching entry wins when R32 left duplicates.
        RemoteAuthenticationStore.Set(settings, common, "mirror", new GitAuthentication(GitAuthenticationKind.GitDefaults));
        Assert.Null(RemoteAuthenticationStore.Get(settings, common, "mirror"));
        settings.RemoteAuthentications.Add(new SavedRemoteAuthentication(common, "origin", new GitAuthentication(GitAuthenticationKind.HttpsGcm)));
        Assert.Equal(GitAuthenticationKind.HttpsGcm, RemoteAuthenticationStore.Get(settings, common, "origin")!.Kind);

        RemoteAuthenticationStore.Forget(settings, common);
        Assert.Empty(settings.RemoteAuthentications);
    }

    [Fact]
    public void No_secret_reaches_settings()
    {
        // The model has no field a secret could go into: only the mode and two local paths.
        Assert.Equal(["ClientPath", "KeyPath", "Kind"], typeof(GitAuthentication).GetProperties().Select(property => property.Name).Order());
        var settings = new AppSettings();
        RemoteAuthenticationStore.Set(settings, "/r/.git", "origin", new GitAuthentication(GitAuthenticationKind.OpenSshKey, "/usr/bin/ssh", "/k/id"));
        RemoteAuthenticationStore.Set(settings, "/r/.git", "gh", new GitAuthentication(GitAuthenticationKind.HttpsGcm));
        var json = settings.Serialize();
        foreach (var word in new[] { "password", "token", "passphrase", "pin", "secret" })
            Assert.DoesNotContain($"\"{word}", json, StringComparison.OrdinalIgnoreCase);
        using var document = JsonDocument.Parse(json);
        var names = document.RootElement.GetProperty("RemoteAuthentications").EnumerateArray()
            .SelectMany(item => item.GetProperty("Authentication").EnumerateObject().Select(property => property.Name)).Distinct().Order();
        Assert.Equal(["ClientPath", "KeyPath", "Kind"], names);
    }

    [Fact]
    public void Repository_data_is_forgotten_with_the_registration()
    {
        var file = Path.Combine(Path.GetTempPath(), "gwc-settings-tests", Guid.NewGuid().ToString("N"), "settings.json");
        var store = new SettingsStore(new SettingsLocation(file));
        store.Load();
        var common = Path.Combine(Path.GetTempPath(), "orchard", ".git");
        var other = Path.Combine(Path.GetTempPath(), "other", ".git");
        store.Update(settings =>
        {
            CommitIdentities.SetChoice(settings, common, RepositoryIdentityChoice.For(new GitIdentity("A", "a@x")));
            CommitIdentities.SetChoice(settings, other, RepositoryIdentityChoice.AppDefault);
            RemoteAuthenticationStore.Set(settings, common, "origin", new GitAuthentication(GitAuthenticationKind.HttpsGcm));
            RemoteAuthenticationStore.Set(settings, other, "origin", new GitAuthentication(GitAuthenticationKind.HttpsGcm));
        });
        RepositoryPreferences.Forget(store, common.ToUpperInvariant() is var upper && OsInfo.Current != OsFamily.Linux ? upper : common);
        Assert.Equal(RepositoryIdentityChoice.Automatic, CommitIdentities.ChoiceFor(store.Current, common));
        Assert.Null(RemoteAuthenticationStore.Get(store.Current, common, "origin"));
        Assert.Equal(RepositoryIdentityChoice.AppDefault, CommitIdentities.ChoiceFor(store.Current, other));
        Assert.NotNull(RemoteAuthenticationStore.Get(store.Current, other, "origin"));
    }
}
