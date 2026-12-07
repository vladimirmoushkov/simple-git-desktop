using System.Text;
using SimpleGit.Core;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Settings;

namespace SimpleGit.Workspace.Tests;

/// <summary>
/// Simulated authentication (no network, no real credentials): each mode is sent through the same route the app uses
/// (<see cref="TransportRoute"/> → Core) to a fake <c>git</c> that records its arguments and environment, and to real Git
/// with a fake <c>ssh</c>/<c>plink</c> that records how Git invoked it. Git runs with an empty temporary global
/// configuration and no system configuration, so the user's Git configuration and credential store are never read or
/// changed. Real HTTPS, SSH, GCM and security-key sign-ins are out of scope.
/// </summary>
public sealed class AuthenticationSimulationTests : IDisposable
{
    private readonly string _root = Directory.CreateDirectory(
        Path.Combine(Path.GetTempPath(), "simplegit-auth-sim", Guid.NewGuid().ToString("N"))).FullName;
    private readonly string _log;
    private readonly OsFamily _os = OsInfo.Current;

    public AuthenticationSimulationTests()
    {
        _log = Path.Combine(_root, "invocations.log");
        File.WriteAllText(Path.Combine(_root, "global.gitconfig"), "");
    }

    public void Dispose()
    {
        try { Directory.Delete(_root, recursive: true); }
        catch (IOException) { }
        catch (UnauthorizedAccessException) { }
    }

    private Dictionary<string, string> IsolatedEnvironment() => new()
    {
        ["SIMPLE_GIT_DESKTOP_FAKE_LOG"] = _log,
        ["GIT_CONFIG_GLOBAL"] = Path.Combine(_root, "global.gitconfig"),
        ["GIT_CONFIG_NOSYSTEM"] = "1",
        ["SSH_AUTH_SOCK"] = Path.Combine(_root, "agent.sock")
    };

    /// <summary>
    /// The route the app takes for <paramref name="authentication"/>. A route with its own environment (OpenSSH modes
    /// outside Windows) inherits everything else from the app's process; here the test's isolated environment stands in
    /// for that inheritance, under the route's own variables, so nothing is set on the test process while other tests run.
    /// </summary>
    private TransportRoute Route(GitRepository session, string git, GitAuthentication? authentication)
    {
        var route = TransportRoute.For(session, git, authentication, _os);
        if (!route.UsesOwnEnvironment)
            return route;
        var environment = IsolatedEnvironment();
        foreach (var (name, value) in AuthenticationRules.Setup(authentication, _os).Environment)
            environment[name] = value;
        return route with { Git = new GitRepository(git, environment) };
    }

    private string Script(string name, string windowsBatch, string posix)
    {
        var path = Path.Combine(_root, "bin", _os == OsFamily.Windows ? name + ".cmd" : name);
        Directory.CreateDirectory(Path.GetDirectoryName(path)!);
        File.WriteAllText(path, _os == OsFamily.Windows ? windowsBatch.ReplaceLineEndings("\r\n") : posix.ReplaceLineEndings("\n"));
        if (!OperatingSystem.IsWindows())
            File.SetUnixFileMode(path, UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute);
        return path;
    }

    /// <summary>A shell-script SSH client (Git runs GIT_SSH_COMMAND through its POSIX shell, also on Windows).</summary>
    private string FakeSsh(string name)
    {
        var path = Path.Combine(_root, "bin", _os == OsFamily.Windows ? name + ".exe" : name);
        Directory.CreateDirectory(Path.GetDirectoryName(path)!);
        File.WriteAllText(path, """
            #!/bin/sh
            printf 'CLIENT %s\n' "$0" >> "$SIMPLE_GIT_DESKTOP_FAKE_LOG"
            printf 'ARGS %s\n' "$*" >> "$SIMPLE_GIT_DESKTOP_FAKE_LOG"
            printf 'SOCK %s\n' "$SSH_AUTH_SOCK" >> "$SIMPLE_GIT_DESKTOP_FAKE_LOG"
            echo "fake ssh: connection refused" >&2
            exit 255
            """.ReplaceLineEndings("\n"));
        if (!OperatingSystem.IsWindows())
            File.SetUnixFileMode(path, UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute);
        return path;
    }

    private string Key()
    {
        var key = Path.Combine(_root, "keys", "id_ed25519");
        Directory.CreateDirectory(Path.GetDirectoryName(key)!);
        File.WriteAllText(key, "not a real key");
        return key;
    }

    private string Log() => File.Exists(_log) ? File.ReadAllText(_log, Encoding.UTF8) : "";

    // ------------------------------------------------------------------ fake git: what reaches Git

    private string FakeGit() => Script("git", """
        @echo off
        echo ARGS %*>>"%SIMPLE_GIT_DESKTOP_FAKE_LOG%"
        echo SSH [%GIT_SSH_COMMAND%]>>"%SIMPLE_GIT_DESKTOP_FAKE_LOG%"
        echo VARIANT [%GIT_SSH_VARIANT%]>>"%SIMPLE_GIT_DESKTOP_FAKE_LOG%"
        echo git version 2.99.0
        """, """
        #!/bin/sh
        printf 'ARGS %s\n' "$*" >> "$SIMPLE_GIT_DESKTOP_FAKE_LOG"
        printf 'SSH [%s]\n' "$GIT_SSH_COMMAND" >> "$SIMPLE_GIT_DESKTOP_FAKE_LOG"
        printf 'VARIANT [%s]\n' "$GIT_SSH_VARIANT" >> "$SIMPLE_GIT_DESKTOP_FAKE_LOG"
        echo git version 2.99.0
        """);

    private async Task<string> CheckThroughRoute(GitAuthentication? authentication)
    {
        File.Delete(_log);
        var fake = FakeGit();
        var session = new GitRepository(fake, IsolatedEnvironment());
        var route = Route(session, fake, authentication);
        var location = new RepositoryLocation(_root, _root, _root, false);
        await route.Git.CheckRemoteAsync(location, "origin", TestContext.Current.CancellationToken, route.Authentication);
        return Log();
    }

    [Fact]
    public async Task Git_defaults_adds_nothing()
    {
        var log = await CheckThroughRoute(new GitAuthentication(GitAuthenticationKind.GitDefaults));
        Assert.Contains("ls-remote -- origin HEAD", log);
        Assert.DoesNotContain("credential.helper", log);
        Assert.Contains("SSH []", log);
    }

    [Fact]
    public async Task Gcm_mode_resets_helpers_and_uses_the_manager_only_for_that_command()
    {
        var log = await CheckThroughRoute(new GitAuthentication(GitAuthenticationKind.HttpsGcm));
        Assert.Contains("-c credential.helper= -c credential.helper=manager ls-remote -- origin HEAD", log);
        Assert.Contains("SSH []", log);
    }

    [Fact]
    public async Task Key_mode_reaches_git_as_ssh_command_with_identities_only()
    {
        var ssh = FakeSsh("ssh");
        var key = Key();
        var log = await CheckThroughRoute(new GitAuthentication(GitAuthenticationKind.OpenSshKey, ssh, key));
        Assert.Contains($"SSH [{AuthenticationRules.Quote(ssh, _os)} -o IdentitiesOnly=yes -i {AuthenticationRules.Quote(key, _os)}]", log);
        Assert.Contains("VARIANT [ssh]", log);
        Assert.DoesNotContain("credential.helper", log);
    }

    [Fact]
    public async Task Agent_mode_passes_only_the_client()
    {
        var ssh = FakeSsh("ssh");
        var log = await CheckThroughRoute(new GitAuthentication(GitAuthenticationKind.OpenSshAgent, ssh));
        Assert.Contains($"SSH [{AuthenticationRules.Quote(ssh, _os)}]", log);
        Assert.Contains("VARIANT [ssh]", log);
    }

    [Fact]
    public async Task Pageant_mode_uses_plink_batch_on_windows()
    {
        if (_os != OsFamily.Windows)
            return;
        var plink = FakeSsh("plink");
        var log = await CheckThroughRoute(new GitAuthentication(GitAuthenticationKind.Pageant, plink));
        Assert.Contains($"SSH [{AuthenticationRules.Quote(plink, _os)} -agent -batch]", log);
        Assert.Contains("VARIANT [plink]", log);
    }

    // ------------------------------------------------------------------ real git: how Git then runs the client

    private static string? RealGit() => ToolDiscovery.Current.GitCandidates().FirstOrDefault();

    private async Task<(GitRepository Git, RepositoryLocation Location)> RepositoryWithRemote(string git, string url, string account = "")
    {
        var setup = new GitRepository(git, IsolatedEnvironment());
        var location = await setup.InitializeAsync(Path.Combine(_root, "repo"), TestContext.Current.CancellationToken);
        await setup.SaveRemoteAsync(location, new GitRemote("origin", url, account), add: true);
        return (setup, location);
    }

    private async Task<string> RealCheck(GitAuthentication authentication, string url = "git@example.invalid:owner/orchard.git")
    {
        var git = RealGit();
        Assert.NotNull(git);
        File.Delete(_log);
        var (session, location) = await RepositoryWithRemote(git!, url);
        var route = Route(session, git!, authentication);
        var error = await Assert.ThrowsAsync<GitException>(() =>
            route.Git.CheckRemoteAsync(location, "origin", TestContext.Current.CancellationToken, route.Authentication));
        Assert.Contains("fake ssh: connection refused", error.Message);
        return Log();
    }

    [Fact]
    public async Task Real_git_runs_the_chosen_client_with_the_key_and_keeps_host_key_checks()
    {
        var ssh = FakeSsh("ssh");
        var key = Key();
        var log = await RealCheck(new GitAuthentication(GitAuthenticationKind.OpenSshKey, ssh, key));
        Assert.Contains("CLIENT ", log);
        var args = log.Split('\n').Single(line => line.StartsWith("ARGS ", StringComparison.Ordinal));
        Assert.Contains("-o IdentitiesOnly=yes -i ", args);
        Assert.Contains(_os == OsFamily.Windows ? key.Replace('\\', '/') : key, args);
        Assert.Contains("git@example.invalid", args);
        Assert.Contains("git-upload-pack 'owner/orchard.git'", args);
        Assert.DoesNotContain("StrictHostKeyChecking", args);
    }

    [Fact]
    public async Task Real_git_agent_mode_keeps_the_inherited_agent_socket()
    {
        var ssh = FakeSsh("ssh");
        var log = await RealCheck(new GitAuthentication(GitAuthenticationKind.OpenSshAgent, ssh), "ssh://git@example.invalid:2222/owner/orchard.git");
        var args = log.Split('\n').Single(line => line.StartsWith("ARGS ", StringComparison.Ordinal));
        Assert.Contains("-p 2222", args);
        Assert.DoesNotContain("IdentitiesOnly", args);
        Assert.Contains($"SOCK {Path.Combine(_root, "agent.sock")}".Replace('\\', '/'), log.Replace('\\', '/'));
    }

    [Fact]
    public async Task Real_git_runs_plink_with_pageant_flags_and_the_plink_port_option()
    {
        if (_os != OsFamily.Windows)
            return;
        var plink = FakeSsh("plink");
        var log = await RealCheck(new GitAuthentication(GitAuthenticationKind.Pageant, plink), "ssh://git@example.invalid:2222/owner/orchard.git");
        var args = log.Split('\n').Single(line => line.StartsWith("ARGS ", StringComparison.Ordinal));
        Assert.StartsWith("ARGS -agent -batch", args);
        Assert.Contains("-P 2222", args);          // plink spells the port option -P
    }

    [Fact]
    public async Task The_https_account_is_the_url_user_name_and_no_password_is_stored()
    {
        var git = RealGit();
        Assert.NotNull(git);
        var (session, location) = await RepositoryWithRemote(git!, "https://github.com/owner/orchard.git", "alex-work");
        var remote = await session.GetRemoteAsync(location, "origin", TestContext.Current.CancellationToken);
        Assert.Equal("alex-work", remote.Account);
        Assert.Equal("https://github.com/owner/orchard.git", remote.Url);
        var config = File.ReadAllText(Path.Combine(location.GitDirectory, "config"));
        Assert.Contains("url = https://alex-work@github.com/owner/orchard.git", config);
        await Assert.ThrowsAsync<ArgumentException>(() =>
            session.SaveRemoteAsync(location, new GitRemote("origin", "https://alex:secret@github.com/owner/orchard.git", ""), add: false));
    }
}
