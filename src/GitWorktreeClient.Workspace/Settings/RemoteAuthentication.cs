using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Platform;

namespace GitWorktreeClient.Workspace.Settings;

/// <summary>Remote URL shapes: HTTPS, SSH (<c>ssh://</c> or scp-like <c>user@host:path</c>), GitHub.</summary>
public static class RemoteUrls
{
    public static bool IsHttps(string? url) => GitRemote.TryGetHttpsUrl(url?.Trim() ?? "", out _);

    public static bool IsGitHubHttps(string? url) =>
        GitRemote.TryGetHttpsUrl(url?.Trim() ?? "", out var uri) && string.Equals(uri!.Host, "github.com", StringComparison.OrdinalIgnoreCase);

    /// <summary>Same rule as Core: <c>ssh://host/…</c>, or <c>[user@]host:path</c> with no scheme and no drive letter.</summary>
    public static bool IsSsh(string? url)
    {
        url = url?.Trim();
        if (string.IsNullOrEmpty(url))
            return false;
        if (Uri.TryCreate(url, UriKind.Absolute, out var uri) && uri.Scheme == "ssh")
            return uri.Host.Length > 0;
        if (url.Contains("://", StringComparison.Ordinal) || Path.IsPathRooted(url) || url.Length > 1 && url[1] == ':')
            return false;
        var colon = url.IndexOf(':');
        var slash = url.IndexOfAny(['/', '\\']);
        return colon > 0 && colon < url.Length - 1 && (slash < 0 || colon < slash) && !url.AsSpan(0, colon).ContainsAny(' ', '\t');
    }
}

/// <summary>The five modes, their labels (R32's wording), and where each is offered.</summary>
public sealed record AuthenticationMode(GitAuthenticationKind Kind, string Name, string Description)
{
    public override string ToString() => Name;

    public static AuthenticationMode GitDefaults { get; } = new(GitAuthenticationKind.GitDefaults, "Git defaults",
        "Uses your Git configuration and its credential and SSH helpers.");
    public static AuthenticationMode HttpsGcm { get; } = new(GitAuthenticationKind.HttpsGcm, "HTTPS · Git Credential Manager",
        "Git Credential Manager signs in through the browser and keeps the credential in the system store.");
    public static AuthenticationMode OpenSshKey { get; } = new(GitAuthenticationKind.OpenSshKey, "OpenSSH · private key file",
        "Uses this key only. A running agent can supply its passphrase.");
    public static AuthenticationMode OpenSshAgent { get; } = new(GitAuthenticationKind.OpenSshAgent, "OpenSSH · agent or security key",
        "Uses the SSH agent, your SSH configuration and security-key identities.");
    public static AuthenticationMode Pageant { get; } = new(GitAuthenticationKind.Pageant, "Plink · Pageant or YubiKey",
        "Uses PuTTY's Plink with the keys loaded in Pageant, including a PIV-backed YubiKey.");

    /// <summary>The modes offered on an OS: PuTTY Pageant/Plink is Windows-only.</summary>
    public static IReadOnlyList<AuthenticationMode> For(OsFamily os) => os == OsFamily.Windows
        ? [GitDefaults, HttpsGcm, OpenSshKey, OpenSshAgent, Pageant]
        : [GitDefaults, HttpsGcm, OpenSshKey, OpenSshAgent];

    public static AuthenticationMode Of(GitAuthenticationKind kind) => kind switch
    {
        GitAuthenticationKind.HttpsGcm => HttpsGcm,
        GitAuthenticationKind.OpenSshKey => OpenSshKey,
        GitAuthenticationKind.OpenSshAgent => OpenSshAgent,
        GitAuthenticationKind.Pageant => Pageant,
        _ => GitDefaults
    };
}

/// <summary>What Git needs to use a mode: <c>-c</c> arguments before the command and environment variables.</summary>
public sealed record TransportSetup(IReadOnlyList<string> ConfigArguments, IReadOnlyDictionary<string, string> Environment)
{
    public static TransportSetup None { get; } = new([], new Dictionary<string, string>());
}

/// <summary>
/// Authentication rules for every OS: validation against the URL, and the Git arguments and environment of each mode.
/// The mode applies only to the Git process for that remote (passed per command, never written to Git configuration).
/// Host-key verification stays on: nothing here disables <c>StrictHostKeyChecking</c> or replaces known_hosts, and
/// Plink runs with <c>-batch</c> so an unknown host key fails instead of being accepted. No secret is involved: only
/// the mode, the client path and the key file path are known to the app; passphrases, PINs and tokens stay with
/// OpenSSH, Pageant or Git Credential Manager.
/// </summary>
public static class AuthenticationRules
{
    /// <summary>
    /// The first problem with this mode for this URL, or null. File checks use <paramref name="probe"/> (call off the
    /// UI thread with the real probe). Messages match Core's.
    /// </summary>
    public static string? Problem(GitAuthentication? authentication, string url, ISystemProbe probe)
    {
        if (authentication == null || authentication.Kind == GitAuthenticationKind.GitDefaults)
            return null;
        if (authentication.Kind == GitAuthenticationKind.HttpsGcm)
            return RemoteUrls.IsHttps(url) ? null : "Choose an HTTPS URL for Git Credential Manager.";
        if (authentication.Kind == GitAuthenticationKind.Pageant && probe.Os != OsFamily.Windows)
            return "PuTTY Pageant is available on Windows only.";
        if (!RemoteUrls.IsSsh(url))
            return "Choose an SSH URL for this authentication method.";
        if (!IsClient(authentication.ClientPath, probe))
            return "Choose an installed SSH client executable.";
        if (authentication.Kind == GitAuthenticationKind.OpenSshKey &&
            !(OsPaths.IsAbsolute(probe.Os, authentication.KeyPath) && probe.FileExists(authentication.KeyPath!)))
            return "Choose an existing private key file.";
        return null;
    }

    /// <summary>An existing, fully qualified program (an <c>.exe</c> on Windows).</summary>
    public static bool IsClient(string? path, ISystemProbe probe) =>
        OsPaths.IsAbsolute(probe.Os, path) && probe.FileExists(path!) &&
        (probe.Os != OsFamily.Windows || string.Equals(Path.GetExtension(path), ".exe", StringComparison.OrdinalIgnoreCase));

    /// <summary>
    /// Git arguments and environment for a mode on an OS (the same values Core passes on Windows):
    /// <list type="bullet">
    /// <item>Git defaults: nothing.</item>
    /// <item>HTTPS · GCM: <c>-c credential.helper= -c credential.helper=manager</c> (the account hint is the user name
    /// in the remote URL).</item>
    /// <item>OpenSSH key: <c>GIT_SSH_COMMAND='client' -o IdentitiesOnly=yes -i 'key'</c>, <c>GIT_SSH_VARIANT=ssh</c>.</item>
    /// <item>OpenSSH agent: <c>GIT_SSH_COMMAND='client'</c>, <c>GIT_SSH_VARIANT=ssh</c> (the agent comes from the
    /// Windows service or the inherited <c>SSH_AUTH_SOCK</c>).</item>
    /// <item>Pageant (Windows): <c>GIT_SSH_COMMAND='plink' -agent -batch</c>, <c>GIT_SSH_VARIANT=plink</c>.</item>
    /// </list>
    /// </summary>
    public static TransportSetup Setup(GitAuthentication? authentication, OsFamily os)
    {
        if (authentication == null || authentication.Kind == GitAuthenticationKind.GitDefaults)
            return TransportSetup.None;
        if (authentication.Kind == GitAuthenticationKind.HttpsGcm)
            return new TransportSetup(["-c", "credential.helper=", "-c", "credential.helper=manager"], new Dictionary<string, string>());
        if (string.IsNullOrWhiteSpace(authentication.ClientPath))
            throw new ArgumentException("Choose an installed SSH client executable.");
        var client = Quote(authentication.ClientPath, os);
        var command = authentication.Kind switch
        {
            GitAuthenticationKind.OpenSshKey when !string.IsNullOrWhiteSpace(authentication.KeyPath) =>
                $"{client} -o IdentitiesOnly=yes -i {Quote(authentication.KeyPath, os)}",
            GitAuthenticationKind.OpenSshKey => throw new ArgumentException("Choose an existing private key file."),
            GitAuthenticationKind.OpenSshAgent => client,
            GitAuthenticationKind.Pageant when os == OsFamily.Windows => $"{client} -agent -batch",
            GitAuthenticationKind.Pageant => throw new ArgumentException("PuTTY Pageant is available on Windows only."),
            _ => throw new ArgumentException("Choose a supported authentication method.")
        };
        return new TransportSetup([], new Dictionary<string, string>
        {
            ["GIT_SSH_COMMAND"] = command,
            ["GIT_SSH_VARIANT"] = authentication.Kind == GitAuthenticationKind.Pageant ? "plink" : "ssh"
        });
    }

    /// <summary>
    /// A path for <c>GIT_SSH_COMMAND</c>, which Git runs through a POSIX shell: single-quoted, with forward slashes on
    /// Windows (Git for Windows' shell reads backslashes as escapes).
    /// </summary>
    public static string Quote(string path, OsFamily os) =>
        "'" + (os == OsFamily.Windows ? path.Replace('\\', '/') : path).Replace("'", "'\"'\"'", StringComparison.Ordinal) + "'";

    /// <summary>
    /// Whether Core can run this mode itself. Core accepts an SSH client only when it ends in <c>.exe</c>, so on macOS
    /// and Linux the OpenSSH modes run through <see cref="TransportRoute"/> with this layer's environment instead
    /// (Core change requested: accept any existing executable outside Windows).
    /// </summary>
    public static bool CoreSupports(GitAuthentication? authentication, OsFamily os) =>
        authentication == null || authentication.Kind is GitAuthenticationKind.GitDefaults or GitAuthenticationKind.HttpsGcm ||
        os == OsFamily.Windows;

    /// <summary>A transport that can open a sign-in prompt or wait for a security-key touch.</summary>
    public static bool MayPrompt(GitAuthentication? authentication, string? url) =>
        authentication?.Kind switch
        {
            GitAuthenticationKind.HttpsGcm or GitAuthenticationKind.Pageant or GitAuthenticationKind.OpenSshAgent
                or GitAuthenticationKind.OpenSshKey => true,
            _ => RemoteUrls.IsHttps(url) || RemoteUrls.IsSsh(url) || url == null
        };
}

/// <summary>
/// The Git instance and the Core authentication to use for one remote command. Where Core handles the mode (always on
/// Windows; Git defaults and GCM everywhere) it is the session's Git with the saved mode. Otherwise (OpenSSH modes on
/// macOS and Linux) it is a Git instance whose environment carries <see cref="AuthenticationRules.Setup"/>, used only
/// for that command.
/// </summary>
public sealed record TransportRoute(GitRepository Git, GitAuthentication? Authentication, bool UsesOwnEnvironment)
{
    public static TransportRoute For(GitRepository session, string? gitPath, GitAuthentication? authentication, OsFamily os)
    {
        if (authentication is { Kind: GitAuthenticationKind.GitDefaults })
            authentication = null;
        if (AuthenticationRules.CoreSupports(authentication, os))
            return new TransportRoute(session, authentication, false);
        if (string.IsNullOrWhiteSpace(gitPath))
            throw new InvalidOperationException("Choose Git in Settings.");
        var setup = AuthenticationRules.Setup(authentication, os);
        return new TransportRoute(new GitRepository(gitPath, setup.Environment), null, true);
    }
}

/// <summary>
/// Saved authentication per (repository common directory, remote), R32's list and rules: the last matching entry wins,
/// and Git defaults is stored as no entry. Only the mode and local paths are stored, never a secret.
/// </summary>
public static class RemoteAuthenticationStore
{
    public static GitAuthentication? Get(AppSettings settings, string commonDirectory, string remote) =>
        settings.RemoteAuthentications.LastOrDefault(item => PathKeys.Same(item.CommonDirectory, commonDirectory) &&
                                                              item.Remote == remote)?.Authentication;

    /// <summary>Every saved mode of a repository by remote name: pass it to Core's fetch, pull and push.</summary>
    public static IReadOnlyDictionary<string, GitAuthentication> ForRepository(AppSettings settings, string commonDirectory) =>
        settings.RemoteAuthentications.Where(item => PathKeys.Same(item.CommonDirectory, commonDirectory))
            .GroupBy(item => item.Remote, StringComparer.Ordinal)
            .ToDictionary(group => group.Key, group => group.Last().Authentication, StringComparer.Ordinal);

    public static void Set(AppSettings settings, string commonDirectory, string remote, GitAuthentication? authentication)
    {
        settings.RemoteAuthentications.RemoveAll(item => PathKeys.Same(item.CommonDirectory, commonDirectory) && item.Remote == remote);
        if (authentication is { Kind: not GitAuthenticationKind.GitDefaults })
            settings.RemoteAuthentications.Add(new SavedRemoteAuthentication(PathKeys.Normalize(commonDirectory), remote,
                Normalize(authentication)));
    }

    /// <summary>Stores a mode (for example after a clone) and schedules the save. UI thread.</summary>
    public static void Save(SettingsStore store, string commonDirectory, string remote, GitAuthentication? authentication) =>
        store.Update(settings => Set(settings, commonDirectory, remote, authentication));

    public static void Forget(AppSettings settings, string commonDirectory) =>
        settings.RemoteAuthentications.RemoveAll(item => PathKeys.Same(item.CommonDirectory, commonDirectory));

    /// <summary>Keeps only the fields the mode uses (no stale key path after switching to the agent).</summary>
    public static GitAuthentication Normalize(GitAuthentication authentication) => authentication.Kind switch
    {
        GitAuthenticationKind.HttpsGcm => new GitAuthentication(GitAuthenticationKind.HttpsGcm),
        GitAuthenticationKind.OpenSshKey => authentication,
        GitAuthenticationKind.OpenSshAgent or GitAuthenticationKind.Pageant => authentication with { KeyPath = null },
        _ => new GitAuthentication(GitAuthenticationKind.GitDefaults)
    };
}

/// <summary>Per-repository data kept in settings besides the registry entry.</summary>
public static class RepositoryPreferences
{
    /// <summary>
    /// Clears a repository's saved commit identity choice and every saved remote authentication (call when it is removed
    /// from the list; inconsistency 10). Schedules the save. UI thread.
    /// </summary>
    public static void Forget(SettingsStore store, string commonDirectory) => store.Update(settings => Forget(settings, commonDirectory));

    /// <summary>As <see cref="Forget(SettingsStore, string)"/> on a settings object (inside <see cref="SettingsStore.Update"/>).</summary>
    public static void Forget(AppSettings settings, string commonDirectory)
    {
        CommitIdentities.Forget(settings, commonDirectory);
        RemoteAuthenticationStore.Forget(settings, commonDirectory);
    }

    /// <summary>Sets the alias of a registered repository (empty clears it). Returns false when it is not registered.</summary>
    public static bool SetAlias(AppSettings settings, string commonDirectory, string? alias)
    {
        var index = settings.Recent.FindIndex(entry => PathKeys.Same(entry.CommonDirectory, commonDirectory));
        if (index < 0)
            return false;
        settings.Recent[index] = settings.Recent[index] with { Alias = string.IsNullOrWhiteSpace(alias) ? null : alias.Trim() };
        return true;
    }
}
