using GitWorktreeClient.Core;

namespace GitWorktreeClient.Workspace.Settings;

public enum RepositoryIdentityMode { Automatic, AppDefault, Profile }

/// <summary>A repository's commit identity choice: Automatic (Git), App default (follows Settings), or a profile.</summary>
public sealed record RepositoryIdentityChoice(RepositoryIdentityMode Mode, GitIdentity? Profile = null)
{
    public static RepositoryIdentityChoice Automatic { get; } = new(RepositoryIdentityMode.Automatic);
    public static RepositoryIdentityChoice AppDefault { get; } = new(RepositoryIdentityMode.AppDefault);
    public static RepositoryIdentityChoice For(GitIdentity profile) => new(RepositoryIdentityMode.Profile, profile);
}

/// <summary>The identity a commit will use and where it comes from (for the composer's tooltip).</summary>
public sealed record ResolvedIdentity(GitIdentity? Identity, string Source);

/// <summary>A Git identity found on this machine, offered in the identities manager but never saved without the user.</summary>
public sealed record DetectedIdentity(GitIdentity Identity, string Source)
{
    public string Caption => CommitIdentities.Caption(Identity);
}

/// <summary>
/// Commit identity rules (PARITY §6 "Identity picker and resolution", §10), with inconsistency 16 fixed:
/// <list type="number">
/// <item>A profile saved for the repository wins.</item>
/// <item>"App default" follows the default identity in Settings (stored as membership in
/// <see cref="AppSettings.FollowDefaultIdentity"/>, not as a copy); with no default set it falls back to Automatic.</item>
/// <item>Automatic: values from the worktree, repository or command-line Git configuration win; otherwise the app
/// default; otherwise the global or system Git configuration.</item>
/// </list>
/// </summary>
public static class CommitIdentities
{
    public const string AutomaticCaption = "Automatic (Git)";

    public static string Caption(GitIdentity identity) => $"{identity.Name} <{identity.Email}>";

    public static GitIdentity? Default(AppSettings settings) =>
        new GitIdentity(settings.DefaultAuthorName ?? "", settings.DefaultAuthorEmail ?? "") is { IsComplete: true } identity
            ? identity : null;

    public static void SetDefault(AppSettings settings, GitIdentity? identity)
    {
        settings.DefaultAuthorName = identity?.Name;
        settings.DefaultAuthorEmail = identity?.Email;
    }

    public static RepositoryIdentityChoice ChoiceFor(AppSettings settings, string commonDirectory)
    {
        var key = PathKeys.Normalize(commonDirectory);
        if (settings.FollowDefaultIdentity.Contains(key, PathKeys.Comparer))
            return RepositoryIdentityChoice.AppDefault;
        return settings.AuthorByRepository.GetValueOrDefault(key) is { IsComplete: true } profile
            ? RepositoryIdentityChoice.For(profile)
            : RepositoryIdentityChoice.Automatic;
    }

    public static void SetChoice(AppSettings settings, string commonDirectory, RepositoryIdentityChoice choice)
    {
        var key = PathKeys.Normalize(commonDirectory);
        settings.AuthorByRepository.Remove(key);
        settings.FollowDefaultIdentity.RemoveAll(path => PathKeys.Same(path, key));
        switch (choice.Mode)
        {
            case RepositoryIdentityMode.AppDefault:
                settings.FollowDefaultIdentity.Add(key);
                break;
            case RepositoryIdentityMode.Profile when choice.Profile is { IsComplete: true } profile:
                settings.AuthorByRepository[key] = profile;
                break;
        }
    }

    /// <summary>The identity a commit in this repository uses, given Git's effective configuration (null while unknown).</summary>
    public static ResolvedIdentity Resolve(AppSettings settings, string commonDirectory, ConfiguredGitAuthor? configured)
    {
        var choice = ChoiceFor(settings, commonDirectory);
        var fallback = Default(settings);
        if (choice is { Mode: RepositoryIdentityMode.Profile, Profile: { } profile })
            return new ResolvedIdentity(profile, "Saved for this repository");
        if (choice.Mode == RepositoryIdentityMode.AppDefault && fallback != null)
            return new ResolvedIdentity(fallback, "App default");

        var inherited = Inherit(configured, fallback);
        if (!inherited.IsComplete)
            return new ResolvedIdentity(null, "No identity is configured");
        var source = fallback != null && (configured == null || !FromRepository(configured.EmailScope, configured.Identity.Email))
            ? "Inherited app default" : GitSource(configured?.EmailScope);
        return new ResolvedIdentity(inherited, source);
    }

    /// <summary>
    /// The identity to pass to <c>GitRepository.CommitAsync</c>: null when Git's own configuration already gives the
    /// result (R32's <c>GetCommitOverrideAsync</c>).
    /// </summary>
    public static GitIdentity? CommitOverride(AppSettings settings, string commonDirectory, ConfiguredGitAuthor configured)
    {
        var resolved = Resolve(settings, commonDirectory, configured).Identity;
        return resolved == null || resolved == configured.Identity ? null : resolved;
    }

    private static GitIdentity Inherit(ConfiguredGitAuthor? configured, GitIdentity? fallback)
    {
        if (fallback == null)
            return configured?.Identity ?? new GitIdentity("", "");
        if (configured == null)
            return fallback;
        return new GitIdentity(
            FromRepository(configured.NameScope, configured.Identity.Name) ? configured.Identity.Name : fallback.Name,
            FromRepository(configured.EmailScope, configured.Identity.Email) ? configured.Identity.Email : fallback.Email);
    }

    private static bool FromRepository(string? scope, string value) =>
        scope is "local" or "worktree" or "command" && !string.IsNullOrWhiteSpace(value);

    public static string GitSource(string? scope) => scope switch
    {
        "worktree" => "Git worktree configuration",
        "local" => "Git repository configuration",
        "global" => "Git global configuration",
        "system" => "Git system configuration",
        _ => "Git configuration"
    };

    /// <summary>
    /// Identities on this machine that are not saved profiles: the Git global identity, the app default and identities
    /// saved for repositories by older versions. Offered with an explicit "Add" (inconsistency 15: R32 copied them silently).
    /// </summary>
    public static IReadOnlyList<DetectedIdentity> Detected(AppSettings settings, IEnumerable<GitIdentity> profiles, GitIdentity? gitGlobal)
    {
        var known = new HashSet<GitIdentity>(profiles);
        var result = new List<DetectedIdentity>();
        void Offer(GitIdentity? identity, string source)
        {
            if (identity is { IsComplete: true } && known.Add(identity))
                result.Add(new DetectedIdentity(identity, source));
        }
        Offer(gitGlobal, "Git global configuration");
        Offer(Default(settings), "Current app default");
        foreach (var (directory, identity) in settings.AuthorByRepository)
        {
            var name = settings.Recent.FirstOrDefault(entry => PathKeys.Same(entry.CommonDirectory, directory))?.Caption
                       ?? RepositoryName(directory);
            Offer(identity, $"Saved for {name}");
        }
        return result;
    }

    /// <summary>"orchard" for <c>…/orchard/.git</c> and for a bare <c>…/orchard.git</c>.</summary>
    private static string RepositoryName(string commonDirectory)
    {
        var trimmed = Path.TrimEndingDirectorySeparator(commonDirectory);
        var name = Path.GetFileName(trimmed);
        if (string.Equals(name, ".git", StringComparison.OrdinalIgnoreCase))
            name = Path.GetFileName(Path.GetDirectoryName(trimmed) ?? trimmed);
        else if (name.EndsWith(".git", StringComparison.OrdinalIgnoreCase))
            name = name[..^4];
        return name.Length > 0 ? name : commonDirectory;
    }

    /// <summary>Forgets a repository's identity choice (it is removed from the list).</summary>
    public static void Forget(AppSettings settings, string commonDirectory) =>
        SetChoice(settings, commonDirectory, RepositoryIdentityChoice.Automatic);
}
