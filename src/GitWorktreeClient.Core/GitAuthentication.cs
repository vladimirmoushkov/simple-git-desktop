namespace GitWorktreeClient.Core;

public enum GitAuthenticationKind { GitDefaults, HttpsGcm, OpenSshKey, OpenSshAgent, Pageant }

public sealed record GitAuthentication(GitAuthenticationKind Kind, string? ClientPath = null, string? KeyPath = null)
{
    public void Validate(string url)
    {
        if (Kind == GitAuthenticationKind.GitDefaults)
            return;
        if (Kind == GitAuthenticationKind.HttpsGcm)
        {
            if (!GitRemote.TryGetHttpsUrl(url, out _))
                throw new ArgumentException("Choose an HTTPS URL for Git Credential Manager.");
            return;
        }

        if (!IsSshUrl(url))
            throw new ArgumentException("Choose an SSH URL for this authentication method.");
        if (Kind == GitAuthenticationKind.Pageant && !OperatingSystem.IsWindows())
            throw new ArgumentException("Pageant and Plink are available on Windows only. Use the OpenSSH agent instead.");
        if (Kind == GitAuthenticationKind.OpenSshAgent && !OperatingSystem.IsWindows() &&
            string.IsNullOrEmpty(Environment.GetEnvironmentVariable("SSH_AUTH_SOCK")))
            throw new ArgumentException("No SSH agent is running for this session (SSH_AUTH_SOCK is not set). Start ssh-agent and add your key.");
        ExecutablePath(ClientPath);
        if (Kind == GitAuthenticationKind.OpenSshKey && !IsExistingFile(KeyPath))
            throw new ArgumentException("Choose an existing private key file.");
    }

    internal IReadOnlyList<string> CommandArguments(IReadOnlyList<string> args) =>
        Kind == GitAuthenticationKind.HttpsGcm ? ["-c", "credential.helper=", "-c", "credential.helper=manager", .. args] : args;

    internal IReadOnlyDictionary<string, string>? CommandEnvironment()
    {
        if (Kind is GitAuthenticationKind.GitDefaults or GitAuthenticationKind.HttpsGcm)
            return null;

        var client = Quote(ExecutablePath(ClientPath));
        var command = Kind switch
        {
            GitAuthenticationKind.OpenSshKey when IsExistingFile(KeyPath) =>
                $"{client} -o IdentitiesOnly=yes -i {Quote(KeyPath!)}",
            GitAuthenticationKind.OpenSshKey => throw new ArgumentException("Choose an existing private key file."),
            GitAuthenticationKind.OpenSshAgent => client,
            GitAuthenticationKind.Pageant => $"{client} -agent -batch",
            _ => throw new ArgumentException("Choose a supported authentication method.")
        };
        return new Dictionary<string, string>
        {
            ["GIT_SSH_COMMAND"] = command,
            ["GIT_SSH_VARIANT"] = Kind == GitAuthenticationKind.Pageant ? "plink" : "ssh"
        };
    }

    private static bool IsSshUrl(string url)
    {
        if (Uri.TryCreate(url, UriKind.Absolute, out var uri) && uri.Scheme == "ssh")
            return uri.Host.Length > 0;
        if (url.Contains("://", StringComparison.Ordinal) || Path.IsPathRooted(url))
            return false;
        var colon = url.IndexOf(':');
        var slash = url.IndexOfAny(['/', '\\']);
        return colon > 0 && colon < url.Length - 1 && (slash < 0 || colon < slash) &&
            !url.AsSpan(0, colon).ContainsAny(' ', '\t');
    }

    private static bool IsExistingFile(string? path) =>
        !string.IsNullOrWhiteSpace(path) && Path.IsPathFullyQualified(path) && File.Exists(path);

    /// <summary>An existing program: a .exe on Windows; a file with an execute permission elsewhere.</summary>
    private static string ExecutablePath(string? path) => IsExistingFile(path) && (OperatingSystem.IsWindows()
        ? string.Equals(Path.GetExtension(path), ".exe", StringComparison.OrdinalIgnoreCase)
        : (File.GetUnixFileMode(path!) & (UnixFileMode.UserExecute | UnixFileMode.GroupExecute | UnixFileMode.OtherExecute)) != 0)
        ? path! : throw new ArgumentException("Choose an installed SSH client program.");

    private static string Quote(string path) => "'" + path.Replace('\\', '/').Replace("'", "'\"'\"'", StringComparison.Ordinal) + "'";
}
